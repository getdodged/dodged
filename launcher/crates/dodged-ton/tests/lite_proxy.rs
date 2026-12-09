//! L1 stage 5: a local proxy between the reader and the real testnet
//! liteservers (`docs/ton-liteserver-proofs.md`, §8 tests 2 and 5). The
//! transport to the servers is honest ADNL; the proxy changes one thing in a
//! request or an answer, and the reader must refuse every change (`Forged`,
//! the server banned), never return a value. Real network, run explicitly:
//! `cargo test -p dodged-ton --test lite_proxy -- --ignored --nocapture`.

use std::path::PathBuf;

use dodged_ton::lite::config::{embedded_liteservers, Network, TrustRoot};
use dodged_ton::lite::pool::{Adnl, Freshness, LiteTransport, ReadError, TonReader};
use dodged_ton::lite::tl::{
    AccountState, BlockLink, LiteResponse, PartialBlockProof, SignatureSet, TransactionList,
};
use dodged_ton::lite::transport::{LiteServer, TransportError};
use tonlib_core::TonAddress;

const BLOCK_PROOF: u32 = 0x8aea9c44;
const ACCOUNT_STATE: u32 = 0x6b890e25;
const TRANSACTIONS: u32 = 0x1c40e7a1;
const WAIT: u32 = 0xbaeab892;

#[derive(Clone, Copy, Debug)]
enum Change {
    // getBlockProof answers
    SignatureBit,
    ValidatorNode,
    ValidatorSetHash,
    UnknownSignatureSet,
    BlockRootHash,
    BlockFileHash,
    ConfigProof,
    DestProof,
    // getAccountState answers and requests
    ShardProof,
    AccountProof,
    AccountStateBoc,
    OtherAccount,
    OtherBlock,
    // getTransactions answers and requests
    TransactionBoc,
    OtherHistory,
}

/// What the proxy changes; `other` is the account a request is moved to (with
/// its own last transaction `other_tx`), `old` the block an account request
/// is moved to.
struct Proxy {
    inner: Adnl,
    change: Change,
    other: [u8; 32],
    other_tx: (u64, [u8; 32]),
    old: Vec<u8>,
}

fn method(request: &[u8]) -> (u32, usize) {
    let id = |at: usize| u32::from_le_bytes(request[at..at + 4].try_into().unwrap());
    if id(0) == WAIT {
        (id(12), 12)
    } else {
        (id(0), 0)
    }
}

fn flip_in(raw: &mut [u8], needle: &[u8], at: usize) {
    let pos = raw
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("field in the answer");
    raw[pos + at] ^= 0x01;
}

/// Every occurrence (TL fields and the proofs that carry it).
fn flip_all(raw: &mut [u8], needle: &[u8]) {
    let mut i = 0;
    while i + needle.len() <= raw.len() {
        if &raw[i..i + needle.len()] == needle {
            raw[i] ^= 0x01;
        }
        i += 1;
    }
}

fn mid(bytes: &[u8]) -> (&[u8], usize) {
    let n = bytes.len().min(64);
    let start = bytes.len() / 2 - n / 2;
    (&bytes[start..start + n], n / 2)
}

impl Proxy {
    fn request(&self, mut request: Vec<u8>) -> Vec<u8> {
        let (id, at) = method(&request);
        match (self.change, id) {
            // getAccountState: block(80) at +4, then account (workchain, id).
            (Change::OtherAccount, ACCOUNT_STATE) => {
                request[at + 88..at + 120].copy_from_slice(&self.other)
            }
            (Change::OtherBlock, ACCOUNT_STATE) => {
                request[at + 4..at + 84].copy_from_slice(&self.old)
            }
            // getTransactions: count(4), account (workchain 4, id 32), lt, hash.
            // An honest page of another account's history.
            (Change::OtherHistory, TRANSACTIONS) => {
                request[at + 12..at + 44].copy_from_slice(&self.other);
                request[at + 44..at + 52].copy_from_slice(&self.other_tx.0.to_le_bytes());
                request[at + 52..at + 84].copy_from_slice(&self.other_tx.1);
            }
            _ => {}
        }
        request
    }

    fn answer(&self, id: u32, mut raw: Vec<u8>) -> Vec<u8> {
        use Change::*;
        match (self.change, id) {
            (
                SignatureBit | ValidatorNode | ValidatorSetHash | UnknownSignatureSet
                | BlockRootHash | BlockFileHash | ConfigProof | DestProof,
                BLOCK_PROOF,
            ) => {
                let Ok(p) = PartialBlockProof::from_bytes(&raw) else {
                    return raw;
                };
                let Some(BlockLink::Forward {
                    to,
                    dest_proof,
                    config_proof,
                    signatures,
                    ..
                }) = p
                    .steps
                    .iter()
                    .rev()
                    .find(|l| matches!(l, BlockLink::Forward { .. }))
                else {
                    // A chain of back links only: flip the target root hash.
                    flip_all(&mut raw, &p.to.root_hash);
                    return raw;
                };
                let (ctor, sigs) = match signatures {
                    SignatureSet::Ordinary { signatures, .. } => (0xf644a6e6u32, signatures),
                    SignatureSet::Simplex { signatures, .. } => (0xac249800u32, signatures),
                };
                match self.change {
                    SignatureBit => flip_in(&mut raw, &sigs[0].signature, 10),
                    ValidatorNode => flip_in(&mut raw, &sigs[0].node_id_short, 3),
                    BlockRootHash => flip_all(&mut raw, &to.root_hash),
                    BlockFileHash => flip_all(&mut raw, &to.file_hash),
                    ConfigProof => {
                        let (part, at) = mid(config_proof);
                        flip_in(&mut raw, part, at)
                    }
                    DestProof => {
                        let (part, at) = mid(dest_proof);
                        flip_in(&mut raw, part, at)
                    }
                    ValidatorSetHash | UnknownSignatureSet => {
                        let pos = raw
                            .windows(4)
                            .rposition(|w| w == ctor.to_le_bytes())
                            .expect("signature set");
                        if let ValidatorSetHash = self.change {
                            // Ordinary: vsh is the first int; Simplex: the second.
                            let field = if ctor == 0xf644a6e6 { 4 } else { 8 };
                            raw[pos + field] ^= 0x01;
                        } else {
                            raw[pos..pos + 4].copy_from_slice(&0xdeadbeefu32.to_le_bytes());
                        }
                    }
                    _ => unreachable!(),
                }
                raw
            }
            (ShardProof | AccountProof | AccountStateBoc, ACCOUNT_STATE) => {
                let Ok(a) = AccountState::from_bytes(&raw) else {
                    return raw;
                };
                let field = match self.change {
                    ShardProof => a.shard_proof,
                    AccountProof => a.proof,
                    _ => a.state,
                };
                let (part, at) = mid(&field);
                flip_in(&mut raw, part, at);
                raw
            }
            (TransactionBoc, TRANSACTIONS) => {
                let Ok(list) = TransactionList::from_bytes(&raw) else {
                    return raw;
                };
                let (part, at) = mid(&list.transactions);
                flip_in(&mut raw, part, at);
                raw
            }
            _ => raw,
        }
    }
}

impl LiteTransport for Proxy {
    async fn query(
        &self,
        server: &LiteServer,
        request: Vec<u8>,
    ) -> Result<Vec<u8>, TransportError> {
        let (id, _) = method(&request);
        let answer = self.inner.query(server, self.request(request)).await?;
        Ok(self.answer(id, answer))
    }
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dodged-lite-proxy-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(format!("{name}.json"))
}

/// Two testnet accounts with a history: the StoreRoot and GameSale 1 of the
/// `dodged-open-1` family recorded in `tests/vectors/testnet/` (L1 needs no
/// family).
const HISTORY: &str = "EQD_xSij3XI7LTyO8hcm7bNxhNXn3Mj0YCpOXPKdXFPxp-Qg";
const STRANGER: &str = "EQA3ltuQfKbp8DujhT14zEjvHHtmUC69WTz6R6FRefNE6pmV";

fn block_bytes(b: &dodged_ton::lite::tl::BlockIdExt) -> Vec<u8> {
    let mut w = Vec::new();
    w.extend_from_slice(&b.workchain.to_le_bytes());
    w.extend_from_slice(&b.shard.to_le_bytes());
    w.extend_from_slice(&b.seqno.to_le_bytes());
    w.extend_from_slice(&b.root_hash);
    w.extend_from_slice(&b.file_hash);
    w
}

fn forged<T: std::fmt::Debug>(change: Change, result: Result<T, ReadError>) {
    match result {
        Err(e @ ReadError::Forged) => println!("{change:?}: refused — {e}"),
        other => panic!("{change:?}: not refused: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "real testnet liteservers through a tampering proxy; run explicitly"]
async fn a_tampering_proxy_is_refused() {
    let root = TonAddress::from_base64_url(HISTORY).unwrap();
    let stranger = TonAddress::from_base64_url(STRANGER).unwrap();
    let trust = temp("honest-trust");
    let _ = std::fs::remove_file(&trust);
    let servers = embedded_liteservers(Network::Testnet);
    let accelerator = TrustRoot::embedded(Network::Testnet).accelerator;

    // An honest session: the head, StoreRoot and its history, saved trust.
    let mut honest = TonReader::new(Network::Testnet, &trust, servers.clone(), Adnl::default());
    let head = honest.head(Freshness::Display).await.unwrap();
    let account = honest.account(&root, Freshness::Display).await.unwrap();
    let last_tx = account.last_tx.expect("StoreRoot has transactions");
    honest.transactions(&root, last_tx, 4).await.unwrap();
    let other_tx = honest
        .account(&stranger, Freshness::Display)
        .await
        .unwrap()
        .last_tx
        .expect("GameSale 1 has transactions");
    println!(
        "honest: head {} via {} servers, StoreRoot balance {}",
        head.id().seqno,
        servers.len(),
        account.balance
    );

    use Change::*;
    let changes = [
        SignatureBit,
        ValidatorNode,
        ValidatorSetHash,
        UnknownSignatureSet,
        BlockRootHash,
        BlockFileHash,
        ConfigProof,
        DestProof,
        ShardProof,
        AccountProof,
        AccountStateBoc,
        OtherAccount,
        OtherBlock,
        TransactionBoc,
        OtherHistory,
    ];
    for change in changes {
        let proxy = Proxy {
            inner: Adnl::default(),
            change,
            other: stranger.hash_part.as_slice().try_into().unwrap(),
            other_tx,
            old: block_bytes(&accelerator),
        };
        let file = temp(&format!("{change:?}"));
        match change {
            // Head changes start from the embedded root, like a first run.
            SignatureBit | ValidatorNode | ValidatorSetHash | UnknownSignatureSet
            | BlockRootHash | BlockFileHash | ConfigProof | DestProof => {
                let _ = std::fs::remove_file(&file);
                let mut r = TonReader::new(Network::Testnet, &file, servers.clone(), proxy);
                let head = r.head(Freshness::Display).await;
                if matches!(change, UnknownSignatureSet) {
                    // A format L1 cannot check is not a forgery: no ban, the
                    // launcher asks for an update (`lite_pool`, same rule).
                    assert!(matches!(head, Err(ReadError::Unsupported)), "{head:?}");
                    assert!(!servers.iter().any(|s| r.is_banned(&s.addr)));
                    println!("{change:?}: unsupported, nobody banned");
                } else {
                    forged(change, head);
                }
            }
            _ => {
                std::fs::copy(&trust, &file).unwrap();
                let mut r = TonReader::new(Network::Testnet, &file, servers.clone(), proxy);
                if matches!(change, TransactionBoc | OtherHistory) {
                    forged(change, r.transactions(&root, last_tx, 4).await);
                } else {
                    forged(change, r.account(&root, Freshness::Display).await);
                }
                assert!(
                    servers.iter().any(|s| r.is_banned(&s.addr)),
                    "{change:?}: no server banned"
                );
            }
        }
    }
}
