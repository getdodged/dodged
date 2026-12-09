//! Untrusted liteserver answers into the L1 parsers and verifiers: the first
//! byte picks the answer type, the rest is the answer. Nothing may panic; a
//! forged answer may only be refused. Seeds: the recorded testnet vectors,
//! each prefixed with its type byte (docs/ton-liteserver-proofs.md, §10).
#![no_main]

use std::sync::OnceLock;

use dodged_ton::lite::chain::{verify_proof, BlockRef, TrustStore};
use dodged_ton::lite::config::Network;
use dodged_ton::lite::proof::{verify_account, verify_transactions};
use dodged_ton::lite::tl::{
    AccountState, LiteResponse, MasterchainInfo, PartialBlockProof, SendMsgStatus, TransactionList,
};
use libfuzzer_sys::fuzz_target;
use tonlib_core::TonAddress;

const VECTORS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/vectors/testnet/");

/// The trusted key block and the proven head of the recorded vectors.
fn blocks() -> &'static (BlockRef, BlockRef) {
    static BLOCKS: OnceLock<(BlockRef, BlockRef)> = OnceLock::new();
    BLOCKS.get_or_init(|| {
        let none = std::env::temp_dir().join("dodged-fuzz-no-trust.json");
        let key = *TrustStore::open(Network::Testnet, none).key_block();
        let raw = std::fs::read(format!("{VECTORS}block-proof-head.bin")).unwrap();
        let head = verify_proof(&key, &PartialBlockProof::from_bytes(&raw).unwrap())
            .unwrap()
            .last;
        (key, head)
    })
}

fuzz_target!(|data: &[u8]| {
    let Some((&kind, answer)) = data.split_first() else {
        return;
    };
    let (key, head) = blocks();
    // Any testnet account: the verifier must refuse a proof for another one.
    let root =
        TonAddress::from_base64_url("kQAloiqSUg1w9JEpVk5kg2EcyXIQOc6hO288Yg7WhsUuCN0h").unwrap();
    match kind % 5 {
        0 => {
            if let Ok(p) = PartialBlockProof::from_bytes(answer) {
                let _ = verify_proof(key, &p);
            }
        }
        1 => {
            if let Ok(a) = AccountState::from_bytes(answer) {
                let _ = verify_account(head, &root, &a);
            }
        }
        2 => {
            if let Ok(list) = TransactionList::from_bytes(answer) {
                let hash = list.ids.first().map_or([0; 32], |b| b.root_hash);
                let _ = verify_transactions(&root, (1, hash), &list);
            }
        }
        3 => {
            let _ = MasterchainInfo::from_bytes(answer);
        }
        _ => {
            let _ = SendMsgStatus::from_bytes(answer);
        }
    }
});
