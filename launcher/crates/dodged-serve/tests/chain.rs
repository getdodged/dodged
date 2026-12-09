//! The license and the receipts on the liteserver answers recorded for
//! `dodged-ton` (`../dodged-ton/tests/vectors/testnet/`: the family deployed
//! in testnet, read without a network), and one test of the real testnet
//! that is run by hand.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use dodged_serve::{Config, Error, GameKey, Network, Player, Server, Wallet, UNPAID_RECHECK_SECS};
use dodged_ton::lite::chain::{verify_proof, TrustStore};
use dodged_ton::lite::pool::LiteTransport;
use dodged_ton::lite::tl::{BlockIdExt, LiteResponse, PartialBlockProof};
use dodged_ton::lite::transport::{LiteServer, TransportError};
use dodged_ton::Family;
use serde_json::Value;
use tonlib_core::TonAddress;

/// The deployer of the family: it owns a license of game A (`gameId` 1) and
/// none of game B (`gameId` 2) — docs/testnet-state.md; both are recorded.
const DEPLOYER: &str = "EQCnN83Tg5-r-2oxrQlUR7bnmNy8rekwQGOTS2WA2MGkJfLS";
/// A wallet none of whose receipts is recorded.
const STRANGER: &str = "kQCzr_kIv2ZKlOU_DHjAAknlOmInGUfCNr7JtYlZQI0gy-gR";

fn vectors() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../dodged-ton/tests/vectors/testnet")
}

fn file(name: &str) -> Vec<u8> {
    std::fs::read(vectors().join(name)).unwrap()
}

fn put_block(w: &mut Vec<u8>, b: &BlockIdExt) {
    w.extend_from_slice(&b.workchain.to_le_bytes());
    w.extend_from_slice(&b.shard.to_le_bytes());
    w.extend_from_slice(&b.seqno.to_le_bytes());
    w.extend_from_slice(&b.root_hash);
    w.extend_from_slice(&b.file_hash);
}

/// An honest liteserver that answers from the recorded files (the fake of
/// `dodged-ton/tests/lite_pool.rs`, its honest half) and counts its answers.
struct Recorded {
    index: Value,
    answers: Arc<AtomicUsize>,
}

impl Recorded {
    /// The recorded chain from the key block the reader asks from.
    fn block_proof(&self, known: &[u8]) -> Result<Vec<u8>, TransportError> {
        let raw = file("block-proof-head.bin");
        let p = PartialBlockProof::from_bytes(&raw).unwrap();
        let block = |b: &BlockIdExt| {
            let mut bytes = Vec::new();
            put_block(&mut bytes, b);
            bytes
        };
        let start = p.steps.iter().position(|l| block(l.ends().0) == known);
        let start = start.ok_or(TransportError::Protocol("not recorded"))?;
        let offset = |i: usize| {
            let mut pattern = 0x520fce1cu32.to_le_bytes().to_vec(); // blockLinkForward
            pattern.extend_from_slice(&[0; 4]); // to_key_block, not compared
            put_block(&mut pattern, p.steps[i].ends().0);
            raw.windows(pattern.len())
                .position(|w| w[..4] == pattern[..4] && w[8..] == pattern[8..])
                .unwrap()
        };
        let mut out = raw[..8].to_vec(); // constructor, complete
        put_block(&mut out, p.steps[start].ends().0);
        put_block(&mut out, &p.to);
        out.extend_from_slice(&((p.steps.len() - start) as u32).to_le_bytes());
        out.extend_from_slice(&raw[offset(start)..]);
        Ok(out)
    }
}

impl LiteTransport for Recorded {
    async fn query(&self, _: &LiteServer, request: Vec<u8>) -> Result<Vec<u8>, TransportError> {
        self.answers.fetch_add(1, Ordering::SeqCst);
        let request = match &request[..] {
            [0x92, 0xb8, 0xea, 0xba, rest @ ..] => &rest[8..], // waitMasterchainSeqno
            r => r,
        };
        if request[..4] == 0x8aea9c44u32.to_le_bytes() {
            return self.block_proof(&request[8..88]);
        }
        let hex: String = request.iter().map(|b| format!("{b:02x}")).collect();
        let entries = self.index["entries"].as_array().unwrap();
        let entry = entries
            .iter()
            .find(|e| e["request_hex"] == hex.as_str())
            .ok_or(TransportError::Protocol("not recorded"))?;
        Ok(file(entry["file"].as_str().unwrap()))
    }
}

/// Unix time of the recorded head.
fn head_time(dir: &std::path::Path) -> u64 {
    let proof = PartialBlockProof::from_bytes(&file("block-proof-head.bin")).unwrap();
    let start = TrustStore::open(Network::Testnet, dir.join("probe.json"));
    let end = verify_proof(start.key_block(), &proof).unwrap();
    u64::from(end.last.gen_utime())
}

struct Stand {
    server: Server<Recorded>,
    answers: Arc<AtomicUsize>,
    /// Seconds the server's clock is past the recorded head.
    late: Arc<AtomicU64>,
    _dir: tempfile::TempDir,
}

impl Stand {
    fn answers(&self) -> usize {
        self.answers.load(Ordering::SeqCst)
    }
}

fn recorded_family() -> &'static Family {
    Family::embedded(Network::Testnet)
}

/// A server of record `game_id` of the recorded testnet family.
fn stand(game_id: u64) -> Stand {
    let sale = recorded_family().game_sale(game_id).unwrap();
    stand_of(GameKey(sale.hash_part.as_slice().try_into().unwrap()))
}

/// A server of `game` over the recorded answers, its clock 10 s after the
/// recorded head.
fn stand_of(game: GameKey) -> Stand {
    let dir = tempfile::tempdir().unwrap();
    let answers = Arc::new(AtomicUsize::new(0));
    let recorded = Recorded {
        index: serde_json::from_slice(&file("index.json")).unwrap(),
        answers: answers.clone(),
    };
    let servers = (0..3)
        .map(|i| LiteServer {
            addr: SocketAddr::from(([10, 0, i, 1], 4000)),
            key: [0; 32],
        })
        .collect();
    let head = head_time(dir.path());
    let late = Arc::new(AtomicU64::new(10));
    let clock = {
        let late = late.clone();
        move || head + late.load(Ordering::SeqCst)
    };
    let config = Config::new(Network::Testnet, game, dir.path());
    Stand {
        server: Server::with_transport_and_family(
            config,
            recorded_family(),
            servers,
            recorded,
            clock,
        )
        .unwrap(),
        answers,
        late,
        _dir: dir,
    }
}

/// A player as `admit` gives one, of the wallet `address`.
fn player(address: &str) -> Player {
    let address = TonAddress::from_base64_url(address).unwrap();
    Player {
        player_id: "dg_test".into(),
        wallet: Wallet {
            key: [0; 32],
            address: address.hash_part.as_slice().try_into().unwrap(),
        },
        name: "Deployer".into(),
    }
}

#[tokio::test]
#[ignore = "recorded 17.11 testnet snapshot predates 29.11 4-contract layout; re-record with examples/record_lite_vectors.rs after testnet deploy"]
async fn a_paid_license_is_proven_once_and_remembered() {
    let a = stand(1);
    let owner = player(DEPLOYER);
    assert!(a.server.licensed(&owner).await.unwrap());
    let asked = a.answers();
    assert!(asked > 0, "the record and the receipt were read");
    // Licenses are not revoked: no second read, also much later and with
    // the liteservers out of reach of a fresh head.
    a.late.store(100_000, Ordering::SeqCst);
    assert!(a.server.licensed(&owner).await.unwrap());
    // The license is the receipt with key 0 of the same wallet.
    assert!(a.server.paid(&owner, &[0; 32]).await.unwrap());
    assert_eq!(a.answers(), asked);
}

#[tokio::test]
#[ignore = "recorded 17.11 testnet snapshot predates 29.11 4-contract layout; re-record with examples/record_lite_vectors.rs after testnet deploy"]
async fn a_missing_license_is_no_and_is_read_again_only_after_a_pause() {
    let b = stand(2);
    let owner = player(DEPLOYER);
    assert!(!b.server.licensed(&owner).await.unwrap());
    let asked = b.answers();
    // At once: the answer of the memory, no read.
    assert!(!b.server.licensed(&owner).await.unwrap());
    assert!(!b.server.paid(&owner, &[0; 32]).await.unwrap());
    assert_eq!(b.answers(), asked);
    // After the pause the chain is asked again: a license may have been bought.
    b.late.fetch_add(UNPAID_RECHECK_SECS, Ordering::SeqCst);
    assert!(!b.server.licensed(&owner).await.unwrap());
    assert!(b.answers() > asked);
}

#[tokio::test]
#[ignore = "recorded 17.11 testnet snapshot predates 29.11 4-contract layout; re-record with examples/record_lite_vectors.rs after testnet deploy"]
async fn a_receipt_is_read_by_its_key_and_an_unproven_answer_is_an_error() {
    let a = stand(1);
    let owner = player(DEPLOYER);
    // The paid receipt of the recorded state, by its key.
    assert!(a.server.paid(&owner, &[0; 32]).await.unwrap());
    // Nothing is recorded for this wallet or for this key: the liteservers
    // do not answer. That is an error to retry, never "not paid".
    let stranger = player(STRANGER);
    assert!(matches!(
        a.server.licensed(&stranger).await,
        Err(Error::Ton(_))
    ));
    assert!(matches!(
        a.server.paid(&owner, &[9; 32]).await,
        Err(Error::Ton(_))
    ));
    // A GameKey that is no record of the family (here the StoreRoot, whose
    // state is recorded) is refused by its proven code.
    let root = recorded_family().store_root.clone();
    let not_a_game = stand_of(GameKey(root.hash_part.as_slice().try_into().unwrap()));
    assert!(matches!(
        not_a_game.server.licensed(&owner).await,
        Err(Error::Ton(_))
    ));
    assert!(not_a_game.answers() > 0);
}

/// `Server::new` takes the embedded family only when it is ready: mainnet
/// names its real Treasury owner since 17.11, so a mainnet server starts
/// (nothing goes to the network before the first read); the same check
/// still refuses a description marked provisional.
#[test]
fn mainnet_provisional_treasury_owner_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let config = Config::new(Network::Mainnet, GameKey([1; 32]), dir.path());
    assert!(Server::new(config).is_ok());
    assert!(dir.path().join("server.key").is_file());
    let embedded = Family::embedded(Network::Mainnet);
    assert!(!embedded.treasury_owner_provisional);
    let json = include_str!("../../../../spec/families/dodged-open-1/mainnet.json");
    let mut file: serde_json::Value = serde_json::from_str(json).unwrap();
    file["treasuryOwnerProvisional"] = true.into();
    let provisional = Family::from_json(Network::Mainnet, &file.to_string()).unwrap();
    assert!(provisional.ensure_production_ready().is_err());
}

/// The real testnet through public liteservers: the deployer's license of
/// game A is paid, of game B is not (docs/testnet-state.md). Run with
/// `cargo test -p dodged-serve --test chain live -- --ignored --nocapture`.
#[tokio::test]
#[ignore = "real testnet liteservers; run explicitly"]
async fn live_testnet_license_of_the_deployer() {
    let games = [
        (
            "2684382580977b1c3ac1016c30fa7c001bff92b9df6e3a3087f746274fb7d6f3",
            true,
        ),
        (
            "a3d41add0b5b6c0b70d09c04fb3c1d30099141db0b65f02575eecbf133bf1a85",
            false,
        ),
    ];
    let owner = player(DEPLOYER);
    for (game, licensed) in games {
        let dir = tempfile::tempdir().unwrap();
        let game = GameKey::from_hex(game).unwrap();
        let server = Server::new(Config::new(Network::Testnet, game, dir.path())).unwrap();
        let answer = server.licensed(&owner).await.unwrap();
        println!("game {game}: licensed {answer}");
        assert_eq!(answer, licensed);
    }
}
