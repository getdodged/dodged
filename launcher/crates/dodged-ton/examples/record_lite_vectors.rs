//! Records public liteserver answers into `tests/vectors/<network>/` for the L1
//! tests (`docs/ton-liteserver-proofs.md`, §8). Developer tool, not shipped.
//! Reads only public data; sends no messages and touches no keys.
//!
//! ```text
//! cargo run -p dodged-ton --example record_lite_vectors -- testnet <tx_lt> <tx_hash_hex>
//! cargo run -p dodged-ton --example record_lite_vectors -- mainnet <tx_lt> <tx_hash_hex>
//! ```
//! `(tx_lt, tx_hash)` is the last transaction of the history account (testnet
//! StoreRoot, mainnet V4R2 wallet) — a starting hint for `getTransactions`.
//! The testnet contracts are those of the embedded `dodged-open-1` family as
//! deployed (`contracts/.deploy/open-1-testnet.json`): StoreRoot, both test
//! records, a paid license, an absent one and a `VipPass` with VIP. Record after
//! `contracts/scripts/e2e-testnet.mjs` and `tools/testnet-fixtures/`, then
//! record the prices at the same head (`record_config_prices` in
//! `tests/lite_vectors.rs`) at once: a liteserver keeps recent states only.
//!
//! Every `getBlockProof` answer of the walk from `init_block` is verified with
//! `lite::chain`; the key block the last call starts from is written to
//! `config/accelerator.json`. `record_lite_vectors -- <network> accelerator`
//! only walks (verified) to the start of the recorded `block-proof-head` and
//! writes it there, without recording anything.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use dodged_ton::lite::chain::{verify_proof, BlockRef};
use dodged_ton::lite::config::{embedded_liteservers, Network, TrustRoot};
use dodged_ton::lite::tl::*;
use dodged_ton::lite::transport::{Connection, LiteServer, CONNECT_TIMEOUT, QUERY_TIMEOUT};
use dodged_ton::{parse_address, Family, ACCESS_KEY};
use serde_json::{json, Value};
use tonlib_core::TonAddress;

/// `getBlockProof` calls recorded from `init_block` (each crosses up to 16
/// validator-set changes) and the cap on the unrecorded walk to the head.
const INIT_PROOF_CALLS: usize = 2;
/// The deployer of the testnet family (C3a): publisher of both test records,
/// owner of a license of gameId 1 and none of gameId 2.
const DEPLOYER: &str = "kQCnN83Tg5-r-2oxrQlUR7bnmNy8rekwQGOTS2WA2MGkJUlY";
/// The deployer: the e2e scenario opens a VIP period on its `VipPass` (a
/// purchase deploys no `VipPass`).
const VIP_OWNER: &str = "0:a737cdd3839fabfb6a31ad095447b6e798dcbcade9304063934b6580d8c1a425";
const MAX_WALK_CALLS: usize = 2000;

struct Recorder {
    dir: std::path::PathBuf,
    conn: Connection,
    server: LiteServer,
    entries: Vec<Value>,
}

impl Recorder {
    async fn fetch(&mut self, req: &LiteRequest) -> (Vec<u8>, u64) {
        let answer = self
            .conn
            .query(&req.to_bytes(), QUERY_TIMEOUT)
            .await
            .unwrap_or_else(|_| panic!("{}", req.method()));
        (
            answer,
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs(),
        )
    }

    fn save(&mut self, name: &str, req: &LiteRequest, note: &str, answer: &[u8], at: u64) {
        std::fs::write(self.dir.join(format!("{name}.bin")), answer).unwrap();
        println!("{name}: {} bytes", answer.len());
        self.entries.push(json!({
            "file": format!("{name}.bin"),
            "method": req.method(),
            "note": note,
            "server": self.server.addr.to_string(),
            "server_key": hex::encode(self.server.key),
            "at": at,
            "request_hex": hex::encode(req.to_bytes()),
            "bytes": answer.len(),
        }));
    }

    async fn call(&mut self, name: &str, req: &LiteRequest, note: &str) -> Vec<u8> {
        let (answer, at) = self.fetch(req).await;
        self.save(name, req, note, &answer, at);
        answer
    }
}

fn account(addr: &TonAddress) -> AccountId {
    AccountId {
        workchain: addr.workchain,
        id: addr.hash_part.as_slice().try_into().unwrap(),
    }
}

fn addr(s: &str) -> TonAddress {
    TonAddress::from_base64_url(s).unwrap()
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let usage =
        "usage: record_lite_vectors <testnet|mainnet> (<tx_lt> <tx_hash_hex> | accelerator)";
    let net = args.first().expect(usage);
    let network = match net.as_str() {
        "testnet" => Network::Testnet,
        "mainnet" => Network::Mainnet,
        _ => panic!("network must be testnet or mainnet"),
    };
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/vectors")
        .join(net);
    let (tx_hint, target) = match &args[1..] {
        [mode] if mode == "accelerator" => {
            let head = std::fs::read(dir.join("block-proof-head.bin")).unwrap();
            (
                None,
                Some(PartialBlockProof::from_bytes(&head).unwrap().from),
            )
        }
        [lt, hash] => (
            Some((
                lt.parse::<u64>().unwrap(),
                <[u8; 32]>::try_from(hex::decode(hash).unwrap()).unwrap(),
            )),
            None,
        ),
        _ => panic!("{usage}"),
    };

    // Public accounts: (vector name, address, what it is).
    let mut accounts: Vec<(&str, TonAddress, String)> = Vec::new();
    let history = if network == Network::Testnet {
        let family = Family::embedded(Network::Testnet);
        let root = family.store_root.clone();
        let deployer = addr(DEPLOYER);
        let (sale1, sale2) = (family.game_sale(1).unwrap(), family.game_sale(2).unwrap());
        let key = num_bigint::BigUint::from(ACCESS_KEY);
        accounts.push((
            "account-store-root",
            root.clone(),
            "StoreRoot (spec/families/dodged-open-1/testnet.json)".into(),
        ));
        accounts.push((
            "account-game-sale-1",
            sale1.clone(),
            "GameSale gameId 1 (pending price)".into(),
        ));
        accounts.push((
            "account-game-sale-2",
            sale2.clone(),
            "GameSale gameId 2".into(),
        ));
        accounts.push((
            "account-receipt-paid",
            family.receipt(&sale1, &deployer, &key).unwrap(),
            "Receipt key 0 of gameId 1, deployer, paid".into(),
        ));
        accounts.push((
            "account-receipt-none",
            family.receipt(&sale2, &deployer, &key).unwrap(),
            "Receipt key 0 of gameId 2, deployer, never paid".into(),
        ));
        accounts.push((
            "account-vip-pass",
            family
                .vip_pass(&parse_address(VIP_OWNER).unwrap())
                .unwrap(),
            "VipPass of the deployer".into(),
        ));
        accounts.push((
            "account-wallet-v4r2",
            deployer,
            "deployer wallet V4R2".into(),
        ));
        accounts.push((
            "account-wallet-v5r1",
            addr("0QA0xZAOkssePxRNpE8iJ_s-pMclB1SyxcCO22k8RQu3qA1M"),
            "public V5R1 wallet (TON Center v3 walletStates)".into(),
        ));
        "account-store-root"
    } else {
        accounts.push((
            "account-wallet-v4r2",
            addr("UQA99CkCUht-RIQVVC1g2gZlmQFMszDhb1-R4Dl5MNbVJdHM"),
            "public V4R2 wallet (TON Center v3 walletStates)".into(),
        ));
        accounts.push((
            "account-wallet-v5r1",
            addr("UQA-Rtwi3uFKtA6Miydi7AKwbtBpqvCsLpOu_TqAAJa47W-I"),
            "public V5R1 wallet (TON Center v3 walletStates)".into(),
        ));
        "account-wallet-v4r2"
    };

    let root = TrustRoot::embedded(network);
    let mut conn = None;
    for server in embedded_liteservers(network) {
        match Connection::connect(&server, CONNECT_TIMEOUT).await {
            Ok(c) => {
                conn = Some((c, server));
                break;
            }
            Err(e) => eprintln!("{}: {e}", server.addr),
        }
    }
    let (conn, server) = conn.expect("no liteserver reachable");
    std::fs::create_dir_all(&dir).unwrap();
    let mut rec = Recorder {
        dir,
        conn,
        server,
        entries: Vec::new(),
    };

    if target.is_none() {
        rec.call("masterchain-info", &LiteRequest::MasterchainInfo, "head")
            .await;
    }

    // Key-block chain from the embedded init_block to the server's last block:
    // the first calls are recorded, the walk in between is not, the call that
    // completes the chain (from a recent key block) is recorded too. Its end is
    // the block of the account reads below.
    let mut known = BlockRef::init_block(network);
    let (mut walked, mut links) = (0, 0);
    let head = loop {
        let req = LiteRequest::BlockProof {
            known: *known.id(),
            target,
        };
        let (bytes, at) = rec.fetch(&req).await;
        let proof = PartialBlockProof::from_bytes(&bytes).unwrap();
        let end = verify_proof(&known, &proof)
            .unwrap_or_else(|e| panic!("call {walked} from {}: {e:#}", known.id().seqno));
        if target.is_none() && walked < INIT_PROOF_CALLS {
            let note = format!("chain step {walked} from init_block");
            rec.save(
                &format!("block-proof-init-{walked}"),
                &req,
                &note,
                &bytes,
                at,
            );
        }
        walked += 1;
        links += proof.steps.len();
        if proof.complete {
            if target.is_none() && walked > INIT_PROOF_CALLS {
                let note = format!(
                    "last chain step {walked} from key block {}",
                    known.id().seqno
                );
                rec.save("block-proof-head", &req, &note, &bytes, at);
            }
            break end.last;
        }
        assert!(walked < MAX_WALK_CALLS, "chain walk does not progress");
        known = end.key_block;
    };
    println!(
        "verified {walked} calls, {links} links: init_block {} -> {}",
        root.init_block.seqno,
        head.id().seqno
    );
    if let Some(target) = target {
        assert_eq!(*head.id(), target, "walk ends at the recorded head's start");
    }
    // The accelerator is the key block that `block-proof-head` starts from.
    write_accelerator(net, if target.is_some() { &head } else { &known });
    let Some(tx_hint) = tx_hint else {
        return;
    };
    let head = *head.id();

    // A server may not have the newest shard block yet: retry, and keep the
    // first such `liteServer.error` as a vector of its own.
    let mut error_saved = false;
    for (name, a, note) in &accounts {
        let req = LiteRequest::AccountState {
            block: head,
            account: account(a),
        };
        let note = format!("{note}: {}", a.to_base64_url());
        for attempt in 0.. {
            let (answer, at) = rec.fetch(&req).await;
            match AccountState::from_bytes(&answer) {
                Err(TlError::Server { .. }) if attempt < 10 => {
                    if !error_saved {
                        rec.save(
                            "server-error",
                            &req,
                            "liteServer.error, then retried",
                            &answer,
                            at,
                        );
                        error_saved = true;
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                }
                _ => {
                    rec.save(name, &req, &note, &answer, at);
                    break;
                }
            }
        }
    }
    let target = &accounts.iter().find(|(n, ..)| *n == history).unwrap().1;
    let req = LiteRequest::Transactions {
        count: 8,
        account: account(target),
        lt: tx_hint.0,
        hash: tx_hint.1,
    };
    rec.call("transactions", &req, &format!("history of {history}"))
        .await;

    let index = json!({
        "network": net,
        "tool": "cargo run -p dodged-ton --example record_lite_vectors",
        "head_seqno": head.seqno,
        "init_block_seqno": root.init_block.seqno,
        "proof_chain_calls": walked,
        "entries": rec.entries,
    });
    std::fs::write(
        rec.dir.join("index.json"),
        serde_json::to_string_pretty(&index).unwrap() + "\n",
    )
    .unwrap();
    if network == Network::Testnet {
        let family_src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../spec/families/dodged-open-1/testnet.json");
        std::fs::copy(family_src, rec.dir.join("family.json")).unwrap();
    }
}

fn write_accelerator(net: &str, key_block: &BlockRef) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/accelerator.json");
    let mut acc: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let b64 = |h: &[u8]| base64::engine::general_purpose::STANDARD.encode(h);
    let id = key_block.id();
    acc[net] = json!({
        "workchain": id.workchain,
        "shard": id.shard as i64,
        "seqno": id.seqno,
        "root_hash": b64(&id.root_hash),
        "file_hash": b64(&id.file_hash),
    });
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&acc).unwrap()
            + "
",
    )
    .unwrap();
    println!("accelerator {net}: key block {}", id.seqno);
}
