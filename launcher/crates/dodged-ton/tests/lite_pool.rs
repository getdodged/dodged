//! The server pool and the providers on recorded answers, with a
//! fake transport and no network (`docs/ton-liteserver-proofs.md`, §8 test 4).
//! The recorded testnet accounts are the `dodged-open-1` family deployed in
//! step C3 (`contracts/.deploy/open-1-testnet.json`).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use dodged_ton::lite::config::{liteservers, Network, TrustRoot};
use dodged_ton::lite::pool::{Freshness, LiteTransport, ReadError, TonReader};
use dodged_ton::lite::tl::{BlockIdExt, LiteResponse, PartialBlockProof, SignatureSet};
use dodged_ton::lite::transport::{LiteServer, TransportError};
use dodged_ton::providers::{self, Cursor, Store};
use dodged_ton::{Family, ACCESS_KEY};
use num_bigint::BigUint;
use serde_json::Value;
use tonlib_core::wallet::wallet_version::WalletVersion;
use tonlib_core::TonAddress;

/// What a fake server sends for `getBlockProof`; other requests are answered
/// from the recorded vectors.
#[derive(Clone, Copy, PartialEq)]
enum Server {
    Honest,
    /// An honest chain that ends a link before the recorded head.
    Old,
    /// The recorded head with one signature bit flipped.
    Forged,
    /// A chain from another root (the recorded first step from `init_block`).
    OtherRoot,
    /// `liteServer.error` for account reads.
    Erroring,
    /// Honest answers under an unknown TL constructor (a newer format).
    NewFormat,
    Down,
    /// Takes the request and never answers.
    Silent,
    /// Proves its head, then never answers a read.
    Mute,
    /// Answers `getMasterchainInfo` with an absurd `seqno = u32::MAX`, then hangs on `getBlockProof`.
    OutlierSilent,
    /// Answers `getMasterchainInfo` normally, then hangs on `getBlockProof`.
    SlowProof,
    /// Accepts `sendMessage` with `liteServer.sendMsgStatus(1)`.
    SendOk,
    /// Returns an incomplete first key-block link on `getBlockProof`, then errors on the next step.
    PartialKeyThenFail,
}

/// A server that holds a request and never answers it.
async fn silence() -> Result<Vec<u8>, TransportError> {
    tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    Err(TransportError::Timeout)
}

struct Fake {
    net: &'static str,
    servers: HashMap<SocketAddr, Server>,
    calls: Arc<Mutex<Vec<SocketAddr>>>,
}

fn dir(net: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/vectors")
        .join(net)
}

fn index(net: &str) -> Value {
    serde_json::from_slice(&std::fs::read(dir(net).join("index.json")).unwrap()).unwrap()
}

fn file(net: &str, name: &str) -> Vec<u8> {
    std::fs::read(dir(net).join(name)).unwrap()
}

fn put_block(w: &mut Vec<u8>, b: &BlockIdExt) {
    w.extend_from_slice(&b.workchain.to_le_bytes());
    w.extend_from_slice(&b.shard.to_le_bytes());
    w.extend_from_slice(&b.seqno.to_le_bytes());
    w.extend_from_slice(&b.root_hash);
    w.extend_from_slice(&b.file_hash);
}

/// Links `[start, end)` of a recorded chain, framed as one honest answer:
/// a server answers from the key block it is asked from.
fn links(raw: &[u8], start: usize, end: usize) -> Vec<u8> {
    let p = PartialBlockProof::from_bytes(raw).unwrap();
    let offset = |i: usize| {
        if i == p.steps.len() {
            return raw.len();
        }
        let mut pattern = 0x520fce1cu32.to_le_bytes().to_vec(); // blockLinkForward
        pattern.extend_from_slice(&[0; 4]); // to_key_block, not compared
        put_block(&mut pattern, p.steps[i].ends().0);
        raw.windows(pattern.len())
            .position(|w| w[..4] == pattern[..4] && w[8..] == pattern[8..])
            .unwrap()
    };
    let mut out = raw[..8].to_vec(); // constructor, complete
    put_block(&mut out, p.steps[start].ends().0);
    put_block(&mut out, p.steps[end - 1].ends().1);
    out.extend_from_slice(&((end - start) as u32).to_le_bytes());
    out.extend_from_slice(&raw[offset(start)..offset(end)]);
    out
}

/// One signature bit of the last link flipped.
fn forged(raw: &[u8]) -> Vec<u8> {
    let p = PartialBlockProof::from_bytes(raw).unwrap();
    let dodged_ton::lite::tl::BlockLink::Forward { signatures, .. } = p.steps.last().unwrap()
    else {
        panic!("forward link");
    };
    let sig = match signatures {
        SignatureSet::Ordinary { signatures, .. } | SignatureSet::Simplex { signatures, .. } => {
            &signatures[0].signature
        }
    };
    let at = raw.windows(64).position(|w| w == &sig[..]).unwrap();
    let mut out = raw.to_vec();
    out[at + 10] ^= 1;
    out
}

impl Fake {
    fn masterchain_info(&self, kind: Server) -> Result<Vec<u8>, TransportError> {
        let mut info = file(self.net, "masterchain-info.bin");
        let p = PartialBlockProof::from_bytes(&file(self.net, "block-proof-head.bin")).unwrap();
        let mut tip = if kind == Server::Old {
            *p.steps[p.steps.len() - 2].ends().1
        } else {
            p.to
        };
        if kind == Server::OutlierSilent {
            tip.seqno = u32::MAX;
        } else if matches!(
            kind,
            Server::Forged | Server::OtherRoot | Server::PartialKeyThenFail
        ) {
            // Claim 1 block ahead (within OUTLIER_GAP) so the leader always tries
            // this server for `getBlockProof` first and deterministically catches it.
            tip.seqno = tip.seqno.saturating_add(1);
        }
        let mut encoded = Vec::with_capacity(80);
        put_block(&mut encoded, &tip);
        info[4..84].copy_from_slice(&encoded);
        Ok(info)
    }

    fn block_proof(&self, kind: Server, request: &[u8]) -> Result<Vec<u8>, TransportError> {
        if kind == Server::OtherRoot {
            return Ok(file(self.net, "block-proof-init-0.bin"));
        }
        let mode = u32::from_le_bytes(request[4..8].try_into().unwrap());
        let known = &request[8..88];
        let raw = file(self.net, "block-proof-head.bin");
        let p = PartialBlockProof::from_bytes(&raw).unwrap();
        let start = p.steps.iter().position(|l| {
            let mut b = Vec::new();
            put_block(&mut b, l.ends().0);
            b == known
        });
        // Real TON public liteservers cache untargeted `getBlockProof` (mode 0)
        // per `known` key block and keep serving an older proof; only targeted
        // requests (mode 1, `target = Some(mc.last)`) advance to the live head.
        let end = if kind == Server::Old || mode == 0 {
            p.steps.len() - 1
        } else {
            p.steps.len()
        };
        if kind == Server::PartialKeyThenFail {
            // Return only the first link (complete = false) from the start key
            // block so `proof_chain` records a newer key block, then fail step 2.
            if start == Some(0) && p.steps.len() >= 2 {
                let mut answer = links(&raw, 0, 1);
                answer[4..8].copy_from_slice(&0xbc799737u32.to_le_bytes()); // boolFalse
                return Ok(answer);
            }
            return Ok(file("mainnet", "server-error.bin"));
        }
        match start {
            Some(start) if start < end => {
                let answer = links(&raw, start, end);
                Ok(if kind == Server::Forged {
                    forged(&answer)
                } else {
                    answer
                })
            }
            _ => Ok(file("mainnet", "server-error.bin")),
        }
    }

    fn answer(&self, kind: Server, request: &[u8]) -> Result<Vec<u8>, TransportError> {
        let request = match request {
            [0x92, 0xb8, 0xea, 0xba, rest @ ..] => &rest[8..], // waitMasterchainSeqno
            r => r,
        };
        if request[..4] == 0x89b5e62eu32.to_le_bytes() {
            return self.masterchain_info(kind);
        }
        if request[..4] == 0x8aea9c44u32.to_le_bytes() {
            return self.block_proof(kind, request);
        }
        if request[..4] == 0x690ad482u32.to_le_bytes() {
            // `liteServer.sendMessage`
            if kind == Server::SendOk || kind == Server::Honest {
                let mut out = 0x3950e597u32.to_le_bytes().to_vec(); // sendMsgStatus
                out.extend_from_slice(&1i32.to_le_bytes());
                return Ok(out);
            }
            return Ok(file("mainnet", "server-error.bin"));
        }
        if kind == Server::Erroring {
            return Ok(file("mainnet", "server-error.bin"));
        }
        if request[..4] == 0x2a111c19u32.to_le_bytes() {
            // `liteServer.getConfigParams`: recorded in `config-prices.bin` (not in index.json).
            return Ok(file(self.net, "config-prices.bin"));
        }
        let index = index(self.net);
        let entry = index["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["request_hex"] == hex::encode(request) && e["file"] != "server-error.bin")
            .ok_or(TransportError::Protocol("not recorded"))?;
        Ok(file(self.net, entry["file"].as_str().unwrap()))
    }
}

impl LiteTransport for Fake {
    async fn query(
        &self,
        server: &LiteServer,
        request: Vec<u8>,
    ) -> Result<Vec<u8>, TransportError> {
        self.calls.lock().unwrap().push(server.addr);
        let mc_info = request[..4] == 0x89b5e62eu32.to_le_bytes();
        let block_proof = request[..4] == 0x8aea9c44u32.to_le_bytes();
        let head_step = mc_info || block_proof;
        match self.servers[&server.addr] {
            Server::Down => Err(TransportError::Timeout),
            Server::Silent => silence().await,
            Server::Mute if !head_step => silence().await,
            Server::Mute => self.answer(Server::Honest, &request),
            Server::OutlierSilent if block_proof => silence().await,
            Server::SlowProof if block_proof => silence().await,
            Server::SlowProof => self.answer(Server::Honest, &request),
            Server::NewFormat => {
                let mut answer = self.answer(Server::Honest, &request)?;
                answer[..4].copy_from_slice(&0xdeadbeefu32.to_le_bytes());
                Ok(answer)
            }
            kind => self.answer(kind, &request),
        }
    }
}

fn addr(i: usize) -> SocketAddr {
    format!("10.0.{i}.1:4000").parse().unwrap()
}

fn net_of(net: &str) -> Network {
    if net == "mainnet" {
        Network::Mainnet
    } else {
        Network::Testnet
    }
}

/// Unix time of the recorded head.
fn head_time(net: &str) -> u64 {
    let raw = file(net, "block-proof-head.bin");
    let p = PartialBlockProof::from_bytes(&raw).unwrap();
    let root = TrustRoot::embedded(net_of(net)).accelerator;
    let start = dodged_ton::lite::chain::TrustStore::open(net_of(net), temp("probe"));
    assert_eq!(start.key_block().id(), &root);
    u64::from(
        dodged_ton::lite::chain::verify_proof(start.key_block(), &p)
            .unwrap()
            .last
            .gen_utime(),
    )
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dodged-lite-pool-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.json"));
    let _ = std::fs::remove_file(&path);
    path
}

type Calls = Arc<Mutex<Vec<SocketAddr>>>;

/// A reader over fake servers with the local clock at `head + offset` seconds.
fn reader(
    net: &'static str,
    name: &str,
    kinds: &[Server],
    offset: i64,
) -> (TonReader<Fake>, Calls) {
    reader_at(net, temp(name), kinds, offset)
}

/// [`reader`] with its trust cache at `trust`.
fn reader_at(
    net: &'static str,
    trust: PathBuf,
    kinds: &[Server],
    offset: i64,
) -> (TonReader<Fake>, Calls) {
    let servers: Vec<LiteServer> = (0..kinds.len())
        .map(|i| LiteServer {
            addr: addr(i),
            key: [0; 32],
        })
        .collect();
    let calls = Calls::default();
    let fake = Fake {
        net,
        servers: (0..kinds.len()).map(|i| (addr(i), kinds[i])).collect(),
        calls: calls.clone(),
    };
    let now = (head_time(net) as i64 + offset) as u64;
    let r = TonReader::new(net_of(net), trust, servers, fake).with_clock(move || now);
    (r, calls)
}

fn recorded_head(net: &str) -> u32 {
    index(net)["head_seqno"].as_u64().unwrap() as u32
}

/// A recorded testnet account, named by its recorded request (the account
/// id ends it): the proofs of L1 do not depend on the family's layout.
fn recorded_account() -> TonAddress {
    let index = index("testnet");
    let entry = index["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["file"] == "account-store-root.bin")
        .unwrap();
    let request = hex::decode(entry["request_hex"].as_str().unwrap()).unwrap();
    let id: [u8; 32] = request[request.len() - 32..].try_into().unwrap();
    TonAddress::new(0, tonlib_core::TonHash::from(id))
}

#[tokio::test]
async fn the_newest_proven_head_is_taken() {
    use Server::*;
    // Two of three servers lag: the maximum still wins.
    let (mut r, _) = reader("testnet", "newest", &[Old, Honest, Old], 10);
    let head = r.head(Freshness::Action).await.unwrap();
    assert_eq!(head.id().seqno, recorded_head("testnet"));
    assert_eq!(r.trust().head().unwrap().id().seqno, head.id().seqno);
    // Only old servers: proven, but too old for an action (§5.3).
    let (mut r, _) = reader("testnet", "all-old", &[Old, Old, Old], 10);
    assert!(matches!(
        r.head(Freshness::Action).await,
        Err(ReadError::Stale)
    ));
    assert!(r.trust().head().unwrap().id().seqno < recorded_head("testnet"));
    // More stale servers than HEAD_SERVERS must not hide a fresh server behind them.
    let (mut r, _) = reader(
        "testnet",
        "stale-failover",
        &[Old, Old, Old, Old, Old, Honest],
        10,
    );
    let head = r.head(Freshness::Action).await.unwrap();
    assert_eq!(head.id().seqno, recorded_head("testnet"));
}

#[tokio::test]
async fn stale_heads_block_actions_only() {
    use Server::*;
    let (mut r, _) = reader("testnet", "stale", &[Honest, Honest, Honest], 120);
    assert!(matches!(
        r.head(Freshness::Action).await,
        Err(ReadError::Stale)
    ));
    r.head(Freshness::Display).await.unwrap();
    // One live server is enough: its head is signed by the validators.
    let (mut r, _) = reader("testnet", "one", &[Honest, Down, Down], 10);
    r.head(Freshness::Action).await.unwrap();
    let (mut r, _) = reader("testnet", "offline", &[Down, Down, Down], 10);
    assert!(matches!(
        r.head(Freshness::Display).await,
        Err(ReadError::Offline)
    ));
}

#[tokio::test]
async fn a_forged_proof_bans_its_server() {
    use Server::*;
    let (mut r, calls) = reader("testnet", "forged", &[Honest, Forged, Honest], 10);
    r.head(Freshness::Action).await.unwrap();
    assert!(r.is_banned(&addr(1)) && !r.is_banned(&addr(0)));
    calls.lock().unwrap().clear();
    let root = recorded_account();
    r.account(&root, Freshness::Action).await.unwrap();
    assert!(
        !calls.lock().unwrap().contains(&addr(1)),
        "banned server asked"
    );
    // Without an honest server the read fails as forged.
    let (mut r, _) = reader("testnet", "forged-only", &[Forged, Down], 10);
    let err = r.head(Freshness::Display).await.unwrap_err();
    assert!(matches!(err, ReadError::Forged), "{err}");
    assert!(r.is_banned(&addr(0)));
    // The window is told what to do; which server is the log's business.
    assert_eq!(err.to_string(), "TON сейчас не отвечает: повторите позже");
    // A server error is not a forgery: the next server answers.
    let (mut r, _) = reader("testnet", "erroring", &[Erroring, Honest, Honest], 10);
    r.account(&root, Freshness::Action).await.unwrap();
    assert!(!r.is_banned(&addr(0)));
}

#[tokio::test]
async fn a_head_from_the_future_is_the_clock_an_old_one_is_stale() {
    use Server::*;
    // All servers 6 min behind (or the clock 6 min ahead): stale, not the clock.
    let (mut r, _) = reader("testnet", "behind", &[Honest, Honest, Honest], 360);
    let err = r.head(Freshness::Action).await.unwrap_err();
    assert!(matches!(err, ReadError::Stale), "{err}");
    r.head(Freshness::Display).await.unwrap();
    for offset in [610, -610] {
        let (mut r, _) = reader("testnet", "clock", &[Honest, Honest, Honest], offset);
        for need in [Freshness::Action, Freshness::Display] {
            let err = r.head(need).await.unwrap_err();
            if offset < 0 {
                assert!(
                    matches!(err, ReadError::Clock { skew } if skew == offset),
                    "{err}"
                );
            } else {
                assert!(matches!(err, ReadError::Stale), "{err}");
            }
        }
    }
}

#[tokio::test]
async fn a_format_we_cannot_check_is_not_a_forgery() {
    use Server::*;
    // A newer format: nobody is banned, the error asks for a launcher update.
    let (mut r, _) = reader("testnet", "new-format", &[NewFormat, NewFormat, Down], 10);
    let err = r.head(Freshness::Display).await.unwrap_err();
    assert!(matches!(err, ReadError::Unsupported), "{err}");
    assert!(err.to_string().contains("обновите лаунчер"));
    assert!(!r.is_banned(&addr(0)) && !r.is_banned(&addr(1)));
    // Mixed with an honest server: its head is taken, still no ban.
    let (mut r, _) = reader("testnet", "new-format-mixed", &[NewFormat, Honest], 10);
    r.head(Freshness::Action).await.unwrap();
    let root = recorded_account();
    r.account(&root, Freshness::Action).await.unwrap();
    assert!(!r.is_banned(&addr(0)));
}

/// A poll proves a new head only when the session head is old enough: a
/// page asking every few seconds does not prove one for each question.
#[tokio::test]
async fn a_young_head_is_kept_for_a_poll() {
    let (mut r, calls) = reader("testnet", "young-head", &[Server::Honest; 3], 10);
    r.head(Freshness::Action).await.unwrap();
    let asked = calls.lock().unwrap().len();
    r.forget_head_older_than(std::time::Duration::from_secs(60));
    r.head(Freshness::Action).await.unwrap();
    assert_eq!(
        calls.lock().unwrap().len(),
        asked,
        "a young head was proven again"
    );
    r.forget_head_older_than(std::time::Duration::ZERO);
    r.head(Freshness::Action).await.unwrap();
    assert!(calls.lock().unwrap().len() > asked);
}

/// An address of another chain is the caller's error: refused before any
/// server is asked, and no honest server is taken for a forger.
#[tokio::test]
async fn an_address_of_another_chain_bans_nobody() {
    let (mut r, calls) = reader("testnet", "masterchain", &[Server::Honest; 3], 10);
    let master = TonAddress::new(-1, recorded_account().hash_part);
    let err = r.account(&master, Freshness::Action).await.unwrap_err();
    assert!(matches!(err, ReadError::Failed(_)), "{err}");
    let err = r.transactions(&master, (1, [0; 32]), 1).await.unwrap_err();
    assert!(matches!(err, ReadError::Failed(_)), "{err}");
    assert!(calls.lock().unwrap().is_empty(), "a server was asked");
    assert!((0..3).all(|i| !r.is_banned(&addr(i))));
    r.account(&recorded_account(), Freshness::Action)
        .await
        .unwrap();
}

/// A server that takes a request and never answers costs a read one
/// deadline, not one per server or per retry; it is not banned.
#[tokio::test(start_paused = true)]
async fn a_silent_server_costs_a_read_one_deadline() {
    use dodged_ton::lite::pool::READ_DEADLINE;
    use tokio::time::Instant;
    use Server::*;
    let (mut r, _) = reader("testnet", "silent", &[Honest, Silent, Honest], 10);
    let started = Instant::now();
    r.head(Freshness::Action).await.unwrap();
    assert!(started.elapsed() <= READ_DEADLINE);
    let (mut r, _) = reader("testnet", "mute", &[Mute; 6], 10);
    r.head(Freshness::Action).await.unwrap();
    let started = Instant::now();
    let err = r
        .account(&recorded_account(), Freshness::Action)
        .await
        .unwrap_err();
    assert!(matches!(err, ReadError::Offline), "{err}");
    assert!(started.elapsed() <= READ_DEADLINE);
    assert!((0..6).all(|i| !r.is_banned(&addr(i))));
    // A cold head with a silent server, then a silent read: a step each.
    let (mut r, _) = reader("testnet", "mute-cold", &[Mute, Silent, Mute], 10);
    let started = Instant::now();
    let err = r
        .account(&recorded_account(), Freshness::Action)
        .await
        .unwrap_err();
    assert!(matches!(err, ReadError::Offline), "{err}");
    assert!(started.elapsed() <= 2 * READ_DEADLINE);
}

#[tokio::test]
async fn a_downloaded_config_cannot_move_the_root() {
    use Server::*;
    // A "downloaded" config: its validator section names another root; only
    // the server list is taken, and the reader still starts at the build's.
    let cfg = r#"{"liteservers":[
        {"ip":167772417,"port":4000,"id":{"@type":"pub.ed25519","key":"n4VDnSCUuSpjnCyUk9e3QOOd6o0ItSWYbTnW3Wnn8wk="}}],
        "validator":{"init_block":{"workchain":-1,"seqno":1,"root_hash":"","file_hash":""}}}"#;
    assert_eq!(liteservers(cfg).unwrap()[0].addr, addr(1));
    let (mut r, _) = reader("testnet", "other-root", &[Honest, OtherRoot, Honest], 10);
    let accelerator = TrustRoot::embedded(Network::Testnet).accelerator;
    assert_eq!(r.trust().key_block().id(), &accelerator);
    let head = r.head(Freshness::Action).await.unwrap();
    assert_eq!(head.id().seqno, recorded_head("testnet"));
    assert!(
        r.is_banned(&addr(1)),
        "a chain from another root is a forgery"
    );
}

/// The deployer of the family: publisher of the two test records, it owns a
/// license of `gameId` 1 and none of `gameId` 2 (both recorded).
const DEPLOYER: &str = "EQCnN83Tg5-r-2oxrQlUR7bnmNy8rekwQGOTS2WA2MGkJfLS";
/// A wallet of no recorded receipt.
const BUYER: &str = "kQCzr_kIv2ZKlOU_DHjAAknlOmInGUfCNr7JtYlZQI0gy-gR";

fn recorded_family() -> &'static Family {
    Family::embedded(Network::Testnet)
}

fn store(name: &str) -> (Store<Fake>, Calls) {
    let (r, calls) = reader("testnet", name, &[Server::Honest; 3], 10);
    let family = recorded_family();
    (Store::new(r, family, temp(&format!("{name}-reads"))), calls)
}

fn sales() -> (TonAddress, TonAddress) {
    let family = recorded_family();
    (family.game_sale(1).unwrap(), family.game_sale(2).unwrap())
}

#[tokio::test]
#[ignore = "recorded 17.11 testnet snapshot predates 29.11 4-contract layout; re-record with examples/record_lite_vectors.rs after testnet deploy"]
async fn providers_read_the_testnet_deployment() {
    let (mut s, calls) = store("providers");
    let root = s.root(Freshness::Display).await.unwrap();
    assert_eq!(root.seqno, recorded_head("testnet"));
    assert_eq!(root.value.game_count, 11, "records 1–10 are registered");

    let (a, b) = sales();
    let game = s.game(&a, Freshness::Action).await.unwrap().value;
    let m = game.mutable.unwrap();
    assert_eq!(game.game_id, 1);
    assert!(m.listed && !m.frozen && m.current.unwrap().release_id == 3);
    let game = s.game(&b, Freshness::Action).await.unwrap().value;
    assert_eq!(game.game_id, 2);
    assert_eq!(game.mutable.unwrap().price, BigUint::from(500_000_000u64));
    // A record is named by its address: another one is not a game.
    assert!(s
        .game(&recorded_account(), Freshness::Display)
        .await
        .is_err());

    let owner = TonAddress::from_base64_url(DEPLOYER).unwrap();
    let key = BigUint::from(ACCESS_KEY);
    let license = s
        .receipt(&a, &owner, &key, Freshness::Action)
        .await
        .unwrap();
    assert!(license.value.paid);
    // On the same proven head, the account state is immutable and hits cache;
    // forgetting the head proves it again over the network (no disk cache here).
    let asked = calls.lock().unwrap().len();
    let cached = s
        .receipt(&a, &owner, &key, Freshness::Action)
        .await
        .unwrap();
    assert!(cached.value.paid && calls.lock().unwrap().len() == asked);
    s.reader.forget_head();
    let again = s
        .receipt(&a, &owner, &key, Freshness::Action)
        .await
        .unwrap();
    assert!(again.value.paid && calls.lock().unwrap().len() > asked);
    // A license never bought: the proven absence of the account.
    assert!(
        !s.receipt(&b, &owner, &key, Freshness::Action)
            .await
            .unwrap()
            .value
            .paid
    );

    let r = &mut s.reader;
    for (address, version) in [
        (DEPLOYER, WalletVersion::V4R2),
        (
            "EQA0xZAOkssePxRNpE8iJ_s-pMclB1SyxcCO22k8RQu3qOsD",
            WalletVersion::V5R1,
        ),
    ] {
        let address = TonAddress::from_base64_url(address).unwrap();
        let w = providers::wallet(r, &address, Freshness::Display)
            .await
            .unwrap();
        assert_eq!(w.seqno, recorded_head("testnet"));
        assert_eq!(w.value.version, Some(version));
        assert!(w.value.public_key != [0; 32]);
    }
}

#[tokio::test]
async fn a_saved_paid_mark_cannot_authorize_an_action_without_a_proof() {
    let family = recorded_family();
    let buyer = TonAddress::from_base64_url(BUYER).unwrap();
    let sale = family.game_sale(2).unwrap();
    let receipt = family.receipt(&sale, &buyer, &BigUint::ZERO).unwrap();
    let path = temp("untrusted-paid-mark-reads");
    std::fs::write(
        &path,
        serde_json::to_vec(&serde_json::json!({
            "root":family.store_root.to_hex(), "paid":{receipt.to_hex():{"seqno":1,"gen_utime":1}},
            "unpaid":{},"release_ids":{}
        }))
        .unwrap(),
    )
    .unwrap();
    // A PAID mark an earlier version saved in the file is not read at all.
    let (reader, calls) = reader("testnet", "untrusted-paid-mark", &[Server::Down; 3], 10);
    let mut s = Store::new(reader, family, path);
    assert!(s
        .receipt(&sale, &buyer, &BigUint::ZERO, Freshness::Action)
        .await
        .is_err());
    assert!(
        !calls.lock().unwrap().is_empty(),
        "authorization must ask for a proof"
    );
}

#[tokio::test]
#[ignore = "recorded 17.11 testnet snapshot predates 29.11 4-contract layout; re-record with examples/record_lite_vectors.rs after testnet deploy"]
async fn paid_game_access_needs_the_current_wallets_access_receipt() {
    let (mut s, _) = store("play-access");
    let (a, b) = sales();
    use dodged_ton::providers::Access;
    // The effective price of both records is above 0: no wallet, no access.
    assert_eq!(s.access(&a, None).await.unwrap(), Access::Closed);
    assert_eq!(s.access(&b, None).await.unwrap(), Access::Closed);
    // The license of the current wallet, of this record only (§3.10).
    let owner = TonAddress::from_base64_url(DEPLOYER).unwrap();
    let licensed = s.access(&a, Some(&owner)).await.unwrap();
    assert!(matches!(licensed, Access::Licensed { .. }));
    assert_eq!(s.access(&b, Some(&owner)).await.unwrap(), Access::Closed);
    // Another wallet never falls back to the owner: its receipt is unproven.
    let other = TonAddress::from_base64_url(BUYER).unwrap();
    assert!(!matches!(
        s.access(&a, Some(&other)).await,
        Ok(Access::Free { .. } | Access::Licensed { .. })
    ));
}

#[tokio::test]
#[ignore = "recorded 17.11 testnet snapshot predates 29.11 4-contract layout; re-record with examples/record_lite_vectors.rs after testnet deploy"]
async fn a_release_older_than_seen_is_refused() {
    let (mut s, _) = store("release");
    let (a, _) = sales();
    let current = s.game(&a, Freshness::Display).await.unwrap().value.mutable;
    let id = current.unwrap().current.unwrap().release_id;
    let path = temp("release-newer-reads");
    let family = recorded_family();
    let cache = format!(
        r#"{{"root":"{}","paid":{{}},"unpaid":{{}},"release_ids":{{"{}":{}}}}}"#,
        family.store_root.to_hex(),
        a.to_hex(),
        id + 1
    );
    std::fs::write(&path, cache).unwrap();
    let (r, _) = reader("testnet", "release-newer", &[Server::Honest; 3], 10);
    let mut newer = Store::new(r, family, path);
    let err = newer.game(&a, Freshness::Display).await.unwrap_err();
    assert!(err.to_string().contains("старше"), "{err}");
}

/// The marks cannot be written (a full disk, here a file where the folder
/// should be): the proven record is still the answer.
#[tokio::test]
#[ignore = "recorded 17.11 testnet snapshot predates 29.11 4-contract layout; re-record with examples/record_lite_vectors.rs after testnet deploy"]
async fn a_failed_write_of_the_marks_stops_no_proven_read() {
    let (r, _) = reader("testnet", "unwritable", &[Server::Honest; 3], 10);
    let blocker = temp("unwritable-folder");
    std::fs::write(&blocker, b"a file, not a folder").unwrap();
    let mut s = Store::new(r, recorded_family(), blocker.join("reads.json"));
    let (a, _) = sales();
    let game = s.game(&a, Freshness::Action).await.unwrap();
    assert_eq!(game.value.game_id, 1);
}

/// The trust cache cannot be written (a full disk, a file held by another
/// program, here a file where the folder should be): the proven head holds
/// in memory and every read goes on.
#[tokio::test]
async fn a_failed_write_of_the_trust_cache_stops_no_proven_read() {
    let blocker = temp("unwritable-trust-folder");
    std::fs::write(&blocker, b"a file, not a folder").unwrap();
    let trust = blocker.join("trust.json");
    let (mut r, _) = reader_at("testnet", trust, &[Server::Honest; 3], 10);
    assert!(r.trust().head().is_none());
    let head = r.head(Freshness::Action).await.unwrap();
    assert_eq!(head.id().seqno, recorded_head("testnet"));
    assert_eq!(r.trust().head().unwrap().id().seqno, head.id().seqno);
    r.account(&recorded_account(), Freshness::Action)
        .await
        .unwrap();
}

#[tokio::test]
async fn wallet_history_is_proven_and_parsed() {
    use Server::*;
    let (mut r, _) = reader("mainnet", "history", &[Honest, Honest, Honest], 10);
    let wallet =
        TonAddress::from_base64_url("EQA99CkCUht-RIQVVC1g2gZlmQFMszDhb1-R4Dl5MNbVJYwJ").unwrap();
    let acc = r.account(&wallet, Freshness::Display).await.unwrap();
    let (txs, cursor) = providers::history(&mut r, &acc, Cursor::default(), 8)
        .await
        .unwrap();
    assert_eq!(txs.len(), 8);
    // Stopped at its limit, the read keeps where: `after` does not move past
    // the older transactions it has not read yet.
    let rest = cursor
        .rest
        .expect("the wallet has more than 8 transactions");
    assert_eq!((cursor.after, rest.lt), (0, txs[7].prev.0));
    assert_eq!((cursor.newest(), rest.at), (txs[0].lt, txs[7].now));
    // The next read goes on below the first page (not recorded here), not
    // from the newest transaction again.
    let at = |at| Cursor {
        rest: Some(providers::Rest { at, ..rest }),
        ..cursor
    };
    let next = providers::history(&mut r, &acc, at(acc.shard_gen_utime), 8).await;
    assert!(next.is_err());
    // A rest read through: every transaction from it down to `after`, then
    // the cursor goes on after the newest read (only the first page is
    // recorded, so the rest starts at it).
    let newest = txs[0].lt + 100;
    let from_top = Cursor {
        after: txs[4].lt,
        rest: Some(providers::Rest {
            lt: txs[0].lt,
            hash: txs[0].hash,
            at: acc.shard_gen_utime,
            newest,
        }),
    };
    let (read, done) = providers::history(&mut r, &acc, from_top, 8).await.unwrap();
    let lts: Vec<u64> = read.iter().map(|tx| tx.lt).collect();
    assert_eq!(lts, txs[..4].iter().map(|tx| tx.lt).collect::<Vec<_>>());
    assert_eq!(done, Cursor::after(newest));
    // A rest older than servers keep history is skipped.
    let (none, skipped) = providers::history(&mut r, &acc, at(0), 8).await.unwrap();
    assert!(none.is_empty() && skipped == Cursor::after(txs[0].lt));
    // Only the transactions after a logical time; a wallet is driven by externals.
    let (after, cursor) = providers::history(&mut r, &acc, Cursor::after(txs[3].lt), 8)
        .await
        .unwrap();
    assert_eq!(
        after.iter().map(|tx| tx.lt).collect::<Vec<_>>(),
        txs[..3].iter().map(|tx| tx.lt).collect::<Vec<_>>()
    );
    assert_eq!(cursor, Cursor::after(txs[0].lt));
    assert!(txs.iter().any(|tx| tx.inbound().unwrap().is_none()));
}

/// Real testnet through public liteservers. Run with
/// `cargo test -p dodged-ton --test lite_pool -- --ignored --nocapture`.
#[tokio::test]
#[ignore = "real testnet liteservers; run explicitly"]
async fn live_testnet_reads_are_proven() {
    use dodged_ton::lite::config::embedded_liteservers;
    use dodged_ton::lite::pool::Adnl;
    let servers = embedded_liteservers(Network::Testnet);
    let r = TonReader::new(
        Network::Testnet,
        temp("live-trust"),
        servers,
        Adnl::default(),
    );
    let family = Family::embedded(Network::Testnet);
    let mut s = Store::new(r, family, temp("live-reads"));
    let root = s.root(Freshness::Action).await.unwrap();
    println!("block {} gameCount {}", root.seqno, root.value.game_count);
    let sale = family.game_sale(1).unwrap();
    let game = s.game(&sale, Freshness::Action).await.unwrap().value;
    println!("gameId 1 {game:?}");
    assert!(game.mutable.is_some_and(|m| m.current.is_some()));
    let owner = TonAddress::from_base64_url(DEPLOYER).unwrap();
    let (a, b) = (family.game_sale(1).unwrap(), family.game_sale(2).unwrap());
    for (sale, paid) in [(a, true), (b, false)] {
        let license = s
            .receipt(&sale, &owner, &BigUint::ZERO, Freshness::Action)
            .await
            .unwrap();
        println!(
            "license {} paid {}",
            license.value.address, license.value.paid
        );
        assert_eq!(license.value.paid, paid);
    }
}

/// A transport that must not be asked.
struct Unreachable;

impl LiteTransport for Unreachable {
    async fn query(&self, _: &LiteServer, _: Vec<u8>) -> Result<Vec<u8>, TransportError> {
        panic!("a singleton of the family is refused without a read");
    }
}

/// Every single contract of the family — StoreRoot, the Treasury, the Board
/// and the UsdRate — is refused as a payout by its address, without the network
/// (§3.5: deployed or not).
#[tokio::test]
async fn singletons_are_never_paid_without_a_read() {
    for network in [Network::Testnet, Network::Mainnet] {
        let family = Family::embedded(network);
        let r = TonReader::new(network, temp("singletons-trust"), Vec::new(), Unreachable);
        let mut s = Store::new(r, family, temp("singletons-reads"));
        for address in family.singletons() {
            assert!(
                !s.payout_allowed(address, Freshness::Action).await.unwrap(),
                "{address}"
            );
        }
    }
}

/// The purchase budget priced by the proven config of real testnet, and the
/// buyer profile and payout checks of the payment window. Run with
/// `cargo test -p dodged-ton --test lite_pool live_testnet_prices -- --ignored --nocapture`.
#[tokio::test]
#[ignore = "real testnet liteservers; run explicitly"]
async fn live_testnet_prices_and_payout_checks() {
    use dodged_ton::fees::PurchaseValue;
    use dodged_ton::lite::config::embedded_liteservers;
    use dodged_ton::lite::pool::Adnl;
    let r = TonReader::new(
        Network::Testnet,
        temp("live-prices-trust"),
        embedded_liteservers(Network::Testnet),
        Adnl::default(),
    );
    let family = Family::embedded(Network::Testnet);
    let mut s = Store::new(r, family, temp("live-prices-reads"));
    let prices = s.prices(Freshness::Action).await.unwrap();
    let value = PurchaseValue::new(family, &prices.value, &100_000_000u32.into(), &0u32.into());
    println!("block {}: {:?} → {value:?}", prices.seqno, prices.value);
    assert!(value.total() < 200_000_000u32.into());
    // Payout checks: StoreRoot and a GameSale are contracts of the family; a
    // wallet and an unused address are not.
    let a = family.game_sale(1).unwrap();
    let deployer = TonAddress::from_base64_url(DEPLOYER).unwrap();
    let unused = TonAddress::new(0, tonlib_core::TonHash::from([0x5a; 32]));
    for (address, allowed) in [
        (family.store_root.clone(), false),
        (family.usd_rate.address.clone(), false),
        (a, false),
        (deployer.clone(), true),
        (unused, true),
    ] {
        assert_eq!(
            s.payout_allowed(&address, Freshness::Display)
                .await
                .unwrap(),
            allowed,
            "{address}"
        );
    }
    let pass = s.vip_pass(&deployer, Freshness::Display).await.unwrap();
    println!("deployer vip pass: {:?}", pass.value);
}

/// Two-stage `refresh_head`: among 3 honest servers, only 1 `getBlockProof` is
/// fetched (3× `getMasterchainInfo` + 1× `getBlockProof` = 4 calls total), and
/// a lying server claiming `u32::MAX` yields to honest peers via outlier guard.
#[tokio::test(start_paused = true)]
async fn refresh_head_fetches_one_block_proof_and_guards_seqno_outlier() {
    use Server::*;
    let (mut r, calls) = reader("testnet", "one-proof", &[Honest, Honest, Honest], 10);
    let head = r.head(Freshness::Action).await.unwrap();
    assert_eq!(head.id().seqno, recorded_head("testnet"));
    assert_eq!(
        calls.lock().unwrap().len(),
        4,
        "3 getMasterchainInfo + 1 getBlockProof"
    );

    // OutlierSilent claims seqno = u32::MAX and hangs on getBlockProof:
    // with 2 honest servers it yields immediately, finishing with 0 stall.
    let (mut r, _) = reader(
        "testnet",
        "outlier-guard",
        &[OutlierSilent, Honest, Honest],
        10,
    );
    let started = tokio::time::Instant::now();
    let head = r.head(Freshness::Action).await.unwrap();
    assert_eq!(head.id().seqno, recorded_head("testnet"));
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
}

/// When the chosen `getBlockProof` leader hangs, hedging launches the next
/// server after `HEAD_GRACE` (3 s), completes well before `READ_DEADLINE`, and
/// puts the stalled leader into cooldown so it is excluded from `head.1`.
#[tokio::test(start_paused = true)]
async fn hedged_block_proof_switches_after_grace_when_leader_hangs() {
    use Server::*;
    let slow = LiteServer {
        addr: addr(0),
        key: [0; 32],
    };
    let honest = LiteServer {
        addr: addr(1),
        key: [0; 32],
    };
    let mut map = HashMap::new();
    map.insert(slow.addr, SlowProof);
    map.insert(honest.addr, Honest);
    let calls = Calls::default();
    let fake = Fake {
        net: "testnet",
        servers: map,
        calls,
    };
    let now = (head_time("testnet") as i64 + 10) as u64;
    // Putting SlowProof in priority_servers guarantees it leads Stage B at equal seqno.
    let mut r = TonReader::new(Network::Testnet, temp("hedge-proof"), vec![honest], fake)
        .with_priority_servers(vec![slow.clone()])
        .with_clock(move || now);
    let started = tokio::time::Instant::now();
    let head = r.head(Freshness::Action).await.unwrap();
    assert_eq!(head.id().seqno, recorded_head("testnet"));
    assert!(
        started.elapsed() >= std::time::Duration::from_secs(3)
            && started.elapsed() <= std::time::Duration::from_secs(5),
        "hedged proof took {:?}",
        started.elapsed()
    );
    assert!(
        r.is_cooling(&slow.addr),
        "stalled proof leader enters cooldown"
    );
}

/// In-memory caches: `account` hits cache on the same `head.seqno` and resets
/// on `forget_head()`; `config` hits cache by `head.config_key_seqno()` even
/// across `forget_head()`, and always returns the current `head`.
#[tokio::test]
async fn account_and_config_caches_reuse_proven_state_and_reset_on_forget() {
    use Server::*;
    let (mut r, calls) = reader("testnet", "caches", &[Honest; 3], 10);
    let root = recorded_account();
    r.account(&root, Freshness::Action).await.unwrap();
    let after_first = calls.lock().unwrap().len();
    r.account(&root, Freshness::Display).await.unwrap();
    assert_eq!(calls.lock().unwrap().len(), after_first, "account cache hit");

    // Config params on the same key block survive `forget_head()`.
    let params = &dodged_ton::fees::CONFIG_PARAMS;
    let cfg1 = r.config(params, Freshness::Action).await.unwrap();
    assert!(cfg1.block.config_key_seqno() > 0);
    let after_cfg = calls.lock().unwrap().len();
    let cfg2 = r.config(params, Freshness::Action).await.unwrap();
    assert_eq!(calls.lock().unwrap().len(), after_cfg, "config cache hit");
    assert_eq!(cfg2.block, cfg1.block);

    r.forget_head();
    let head2 = r.head(Freshness::Action).await.unwrap();
    let after_rehead = calls.lock().unwrap().len();
    let cfg3 = r.config(params, Freshness::Action).await.unwrap();
    assert_eq!(
        calls.lock().unwrap().len(),
        after_rehead,
        "config stays cached on unchanged config_key_seqno"
    );
    assert_eq!(cfg3.block, head2);
    r.account(&root, Freshness::Action).await.unwrap();
    assert_eq!(
        calls.lock().unwrap().len(),
        after_rehead + 1,
        "account cache cleared by forget_head"
    );
}

/// An unavailable server enters in-memory cooldown (escalating 30 -> 120 -> 300 s
/// and clearing on success), subsequent reads rotate across healthy head peers,
/// and if all servers are cooling the pool still tries them instead of falsely
/// failing offline.
#[tokio::test(start_paused = true)]
async fn unavailable_server_cools_down_and_rotates_healthy_peers() {
    use Server::*;
    let (mut r, calls) = reader("testnet", "cooldown", &[Erroring, Honest, Honest], 10);
    let root = recorded_account();
    r.head(Freshness::Action).await.unwrap();
    calls.lock().unwrap().clear();
    // Read three distinct accounts to verify round-robin across both honest peers
    // (only account reads are counted after clearing `calls`).
    let a = TonAddress::from_base64_url(DEPLOYER).unwrap();
    let b = TonAddress::from_base64_url("EQA0xZAOkssePxRNpE8iJ_s-pMclB1SyxcCO22k8RQu3qOsD").unwrap();
    r.account(&root, Freshness::Action).await.unwrap();
    r.account(&a, Freshness::Action).await.unwrap();
    r.account(&b, Freshness::Action).await.unwrap();
    let asked = calls.lock().unwrap().clone();
    let used_honest_1 = asked.iter().filter(|&&x| x == addr(1)).count();
    let used_honest_2 = asked.iter().filter(|&&x| x == addr(2)).count();
    assert!(
        used_honest_1 > 0 && used_honest_2 > 0,
        "account reads rotated across healthy peers: {asked:?}"
    );
    assert!(!r.is_banned(&addr(0)));

    // Dedicated cooldown escalation check: 30s -> 120s -> 300s, and all-cooling fallback.
    let (mut r2, _) = reader("testnet", "cooldown-escalate", &[Down, Honest, Honest], 10);
    r2.head(Freshness::Action).await.unwrap();
    assert!(r2.is_cooling(&addr(0)));
    assert!(!r2.is_banned(&addr(0)));
    tokio::time::advance(std::time::Duration::from_secs(29)).await;
    assert!(r2.is_cooling(&addr(0)));
    tokio::time::advance(std::time::Duration::from_secs(2)).await;
    assert!(!r2.is_cooling(&addr(0)));

    // Strike 2 escalates to 120s.
    r2.forget_head();
    r2.head(Freshness::Action).await.unwrap();
    assert!(r2.is_cooling(&addr(0)));
    tokio::time::advance(std::time::Duration::from_secs(35)).await;
    assert!(r2.is_cooling(&addr(0)), "second strike cools for 120s");
    tokio::time::advance(std::time::Duration::from_secs(90)).await;
    assert!(!r2.is_cooling(&addr(0)));

    // All-cooling fallback: even when every server is currently cooling,
    // `candidates()` still returns them ordered by earliest recovery so reads proceed.
    let (mut r3, _) = reader("testnet", "all-cooling", &[Erroring], 10);
    r3.head(Freshness::Action).await.unwrap();
    assert!(r3.account(&root, Freshness::Action).await.is_err());
    assert!(r3.is_cooling(&addr(0)));
    r3.forget_head();
    // Erroring still answers getMasterchainInfo + getBlockProof, proving the
    // cooling server is still retried when no non-cooling server exists.
    assert!(r3.head(Freshness::Action).await.is_ok());
    assert!(!r3.is_cooling(&addr(0)), "success clears cooldown");
}

/// Priority user servers strictly lead reads (even alongside live public
/// servers), `broadcast` runs a second wave across the next 3 servers when the
/// first 3 reject, and `liteServer.error` rejections on `broadcast` do not
/// cool down healthy servers.
#[tokio::test]
async fn priority_servers_lead_the_pool_and_broadcast_runs_two_waves() {
    use Server::*;
    let priority = LiteServer {
        addr: "127.0.0.1:4999".parse().unwrap(),
        key: [7; 32],
    };
    let pub_servers: Vec<LiteServer> = (0..2)
        .map(|i| LiteServer {
            addr: addr(i),
            key: [0; 32],
        })
        .collect();
    let calls = Calls::default();
    let mut map = HashMap::new();
    map.insert(priority.addr, Honest);
    map.insert(addr(0), Honest);
    map.insert(addr(1), Honest);
    let fake = Fake {
        net: "testnet",
        servers: map,
        calls: calls.clone(),
    };
    let now = (head_time("testnet") as i64 + 10) as u64;
    let mut r = TonReader::new(Network::Testnet, temp("priority"), pub_servers, fake)
        .with_priority_servers(vec![priority.clone()])
        .with_clock(move || now);
    r.head(Freshness::Action).await.unwrap();
    calls.lock().unwrap().clear();
    // With a live priority node, 100% of account & config reads must stay on it
    // without leaking wallet/game queries to public servers.
    let root = recorded_account();
    let a = TonAddress::from_base64_url(DEPLOYER).unwrap();
    let b = TonAddress::from_base64_url("EQA0xZAOkssePxRNpE8iJ_s-pMclB1SyxcCO22k8RQu3qOsD").unwrap();
    r.account(&root, Freshness::Action).await.unwrap();
    r.account(&a, Freshness::Action).await.unwrap();
    r.account(&b, Freshness::Action).await.unwrap();
    r.config(&dodged_ton::fees::CONFIG_PARAMS, Freshness::Action)
        .await
        .unwrap();
    let asked = calls.lock().unwrap().clone();
    assert_eq!(asked.len(), 4);
    assert!(
        asked.iter().all(|&x| x == priority.addr),
        "all account/config reads must stay on priority server: {asked:?}"
    );

    // Broadcast wave 2: 3 priority Erroring servers return `liteServer.error`
    // in wave 1 -> wave 2 reaches SendOk, AND the 3 Erroring servers are NOT
    // cooled down (contract rejections must not self-DoS the pool).
    let wave1: Vec<LiteServer> = (0..3)
        .map(|i| LiteServer {
            addr: addr(i),
            key: [0; 32],
        })
        .collect();
    let wave2: Vec<LiteServer> = (3..6)
        .map(|i| LiteServer {
            addr: addr(i),
            key: [0; 32],
        })
        .collect();
    let bcalls = Calls::default();
    let mut bmap = HashMap::new();
    for i in 0..3 {
        bmap.insert(addr(i), Erroring);
    }
    for i in 3..6 {
        bmap.insert(addr(i), SendOk);
    }
    let bfake = Fake {
        net: "testnet",
        servers: bmap,
        calls: bcalls.clone(),
    };
    let mut rb = TonReader::new(Network::Testnet, temp("broadcast-waves"), wave2, bfake)
        .with_priority_servers(wave1)
        .with_clock(move || now);
    let taken = rb.broadcast(&[0xb5, 0xee, 0x9c, 0x72]).await;
    assert_eq!(taken, 3, "second wave accepted by all 3 healthy servers");
    assert_eq!(bcalls.lock().unwrap().len(), 6, "3 wave1 + 3 wave2");
    for i in 0..3 {
        assert!(
            !rb.is_cooling(&addr(i)) && !rb.is_banned(&addr(i)),
            "liteServer.error on broadcast must not cool down or ban healthy server {i}"
        );
    }
}

/// Partial key-block progress (`record_key_block`) followed by another server
/// proving a complete head must advance `TrustStore` monotonically without
/// crashing on key-block comparison.
#[tokio::test(start_paused = true)]
async fn partial_key_block_progress_and_older_key_block_head_do_not_crash() {
    use Server::*;
    let (mut r, _) = reader(
        "testnet",
        "partial-kb-record",
        &[PartialKeyThenFail, Honest],
        10,
    );
    let head = r.head(Freshness::Action).await.unwrap();
    assert_eq!(head.id().seqno, recorded_head("testnet"));
    assert!(r.is_cooling(&addr(0)));
}
