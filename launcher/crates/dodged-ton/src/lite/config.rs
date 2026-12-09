//! Liteserver list and trust root from the official `global.config.json`.
//!
//! The launcher carries a snapshot of the official configs (`config/`, taken
//! 04.11.2026 from ton.org). The trust root (`zero_state`, `init_block`)
//! comes **only** from that snapshot; a downloaded config yields servers and
//! nothing else (`docs/ton-liteserver-proofs.md`, §5.4). A hardfork is told
//! by the `vert_seqno` of a block, not by a list: it needs a new build.

use std::net::{Ipv4Addr, SocketAddr};

use anyhow::{bail, ensure, Context, Result};
use base64::Engine;
use serde::Deserialize;

use super::tl::BlockIdExt;
use super::transport::LiteServer;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Network {
    Mainnet,
    Testnet,
}

impl Network {
    /// `mainnet` / `testnet`: file names under `state/` and the UI label.
    pub fn name(self) -> &'static str {
        match self {
            Network::Mainnet => "mainnet",
            Network::Testnet => "testnet",
        }
    }

    /// The global id of the network, `network: int32` of the family (§2):
    /// [`dodged_sdk_proto::ids`].
    pub fn id(self) -> i32 {
        match self {
            Network::Mainnet => dodged_sdk_proto::ids::MAINNET,
            Network::Testnet => dodged_sdk_proto::ids::TESTNET,
        }
    }

    fn snapshot(self) -> &'static str {
        match self {
            Network::Mainnet => include_str!("../../config/mainnet.global.config.json"),
            Network::Testnet => include_str!("../../config/testnet.global.config.json"),
        }
    }
}

/// The embedded root of trust of one network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustRoot {
    pub zero_state: BlockIdExt,
    pub init_block: BlockIdExt,
    /// A later key block our tool proved from `init_block` before the build
    /// (`config/accelerator.json`): the first sync starts here.
    pub accelerator: BlockIdExt,
}

impl TrustRoot {
    pub fn embedded(network: Network) -> Self {
        let v = serde_json::from_str::<Snapshot>(network.snapshot())
            .expect("embedded TON config")
            .validator;
        let acc: Accelerators = serde_json::from_str(include_str!("../../config/accelerator.json"))
            .expect("embedded accelerator");
        let block = |b: &JsonBlock| b.to_block().expect("embedded TON config block");
        TrustRoot {
            zero_state: block(&v.zero_state),
            init_block: block(&v.init_block),
            accelerator: block(match network {
                Network::Mainnet => &acc.mainnet,
                Network::Testnet => &acc.testnet,
            }),
        }
    }
}

#[derive(Deserialize)]
struct Accelerators {
    mainnet: JsonBlock,
    testnet: JsonBlock,
}

/// Servers of the embedded snapshot.
pub fn embedded_liteservers(network: Network) -> Vec<LiteServer> {
    liteservers(network.snapshot()).expect("embedded TON config servers")
}

/// Servers of any `global.config.json` (embedded or the user's local file:
/// localhost and LAN addresses are allowed for a local node). Its validator
/// section is deliberately ignored.
pub fn liteservers(config_json: &str) -> Result<Vec<LiteServer>> {
    let cfg: Servers = serde_json::from_str(config_json).context("parse global.config.json")?;
    cfg.liteservers
        .iter()
        .map(|s| {
            if s.id.kind != "pub.ed25519" {
                bail!("liteserver key type {}", s.id.kind);
            }
            if s.port == 0 {
                bail!("liteserver port 0");
            }
            ensure!(
                (i64::from(i32::MIN)..=i64::from(u32::MAX)).contains(&s.ip),
                "liteserver ip out of IPv4 range: {}",
                s.ip
            );
            Ok(LiteServer {
                addr: SocketAddr::from((Ipv4Addr::from(s.ip as u32), s.port)),
                key: b64_32(&s.id.key)?,
            })
        })
        .collect()
}

/// Servers of a `global.config.json` downloaded from the internet: keeps only
/// globally routable unicast IPv4 addresses (SSRF protection from main), and
/// fails when none remain. Its validator section is deliberately ignored.
pub fn public_liteservers(config_json: &str) -> Result<Vec<LiteServer>> {
    let servers: Vec<LiteServer> = liteservers(config_json)?
        .into_iter()
        .filter(|s| {
            matches!(s.addr.ip(), std::net::IpAddr::V4(_))
                && dodged_sdk_proto::whoami::is_global_unicast(s.addr.ip())
        })
        .collect();
    if servers.is_empty() {
        bail!("no public liteservers in global.config.json");
    }
    Ok(servers)
}

fn b64_32(s: &str) -> Result<[u8; 32]> {
    base64::engine::general_purpose::STANDARD
        .decode(s)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("expected 32 bytes"))
}

#[derive(Deserialize)]
struct Servers {
    liteservers: Vec<JsonServer>,
}

#[derive(Deserialize)]
struct Snapshot {
    validator: JsonValidator,
}

#[derive(Deserialize)]
struct JsonServer {
    ip: i64,
    port: u16,
    id: JsonKey,
}

#[derive(Deserialize)]
struct JsonKey {
    #[serde(rename = "@type")]
    kind: String,
    key: String,
}

#[derive(Deserialize)]
struct JsonValidator {
    zero_state: JsonBlock,
    init_block: JsonBlock,
}

#[derive(Deserialize)]
struct JsonBlock {
    workchain: i32,
    #[serde(default = "master_shard")]
    shard: i64,
    seqno: u32,
    root_hash: String,
    file_hash: String,
}

fn master_shard() -> i64 {
    i64::MIN
}

impl JsonBlock {
    fn to_block(&self) -> Result<BlockIdExt> {
        Ok(BlockIdExt {
            workchain: self.workchain,
            shard: self.shard as u64,
            seqno: self.seqno,
            root_hash: b64_32(&self.root_hash)?,
            file_hash: b64_32(&self.file_hash)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_snapshot_matches_the_documented_roots() {
        let main = TrustRoot::embedded(Network::Mainnet);
        assert_eq!(main.init_block.seqno, 46894135);
        assert_eq!(main.init_block.shard, 0x8000_0000_0000_0000);
        assert_eq!(embedded_liteservers(Network::Mainnet).len(), 18);
        let test = TrustRoot::embedded(Network::Testnet);
        assert_eq!(test.init_block.seqno, 58834988);
        assert_eq!(embedded_liteservers(Network::Testnet).len(), 8);
        for root in [main, test] {
            assert!(root.accelerator.seqno > root.init_block.seqno);
            assert_eq!(root.accelerator.shard, root.init_block.shard);
        }
    }

    #[test]
    fn downloaded_config_gives_servers_only() {
        // A hostile config may carry any validator section: it is not parsed
        // into a root, and a bad server entry fails the whole list.
        let cfg = r#"{"liteservers":[{"ip":-1062731775,"port":4924,
            "id":{"@type":"pub.ed25519","key":"n4VDnSCUuSpjnCyUk9e3QOOd6o0ItSWYbTnW3Wnn8wk="}}],
            "validator":{"init_block":"forged"}}"#;
        let servers = liteservers(cfg).unwrap();
        assert_eq!(servers[0].addr.to_string(), "192.168.0.1:4924");
        assert!(liteservers(&cfg.replace("pub.ed25519", "pub.aes")).is_err());
        assert!(liteservers(&cfg.replace("4924", "0")).is_err());
        assert!(public_liteservers(cfg).is_err());
    }

    #[test]
    fn public_liteservers_filters_non_global_ips() {
        let key = "n4VDnSCUuSpjnCyUk9e3QOOd6o0ItSWYbTnW3Wnn8wk=";
        let entry = |ip: Ipv4Addr, port: u16| {
            let signed = u32::from(ip) as i32 as i64;
            format!(r#"{{"ip":{signed},"port":{port},"id":{{"@type":"pub.ed25519","key":"{key}"}}}}"#)
        };
        let list = [
            entry(Ipv4Addr::new(127, 0, 0, 1), 4000),
            entry(Ipv4Addr::new(10, 0, 0, 1), 4000),
            entry(Ipv4Addr::new(192, 168, 1, 1), 4000),
            entry(Ipv4Addr::new(172, 16, 0, 1), 4000),
            entry(Ipv4Addr::new(100, 64, 0, 1), 4000),
            entry(Ipv4Addr::new(169, 254, 1, 1), 4000),
            entry(Ipv4Addr::new(0, 0, 0, 1), 4000),
            entry(Ipv4Addr::new(192, 0, 0, 1), 4000),
            entry(Ipv4Addr::new(192, 0, 2, 1), 4000),
            entry(Ipv4Addr::new(198, 18, 0, 1), 4000),
            entry(Ipv4Addr::new(224, 0, 0, 1), 4000),
            entry(Ipv4Addr::new(240, 0, 0, 1), 4000),
            entry(Ipv4Addr::new(255, 255, 255, 255), 4000),
            entry(Ipv4Addr::new(65, 21, 141, 197), 30131),
        ]
        .join(",");
        let cfg = format!(r#"{{"liteservers":[{list}]}}"#);
        assert_eq!(liteservers(&cfg).unwrap().len(), 14);
        let public = public_liteservers(&cfg).unwrap();
        assert_eq!(public.len(), 1);
        assert_eq!(public[0].addr.to_string(), "65.21.141.197:30131");

        // Out-of-range integer IP must fail rather than truncate silently.
        let overflow = format!(
            r#"{{"liteservers":[{{"ip":{},"port":4000,"id":{{"@type":"pub.ed25519","key":"{key}"}}}}]}}"#,
            1i64 << 32
        );
        assert!(liteservers(&overflow).is_err());
    }
}
