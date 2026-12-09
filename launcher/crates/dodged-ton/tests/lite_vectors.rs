//! L1 on real liteserver answers recorded by `examples/record_lite_vectors.rs`:
//! TL parsing (stage 1), account and history proofs (stage 2) and the
//! key-block chain from the embedded root (stage 3).

use dodged_ton::lite::config::{Network, TrustRoot};
use dodged_ton::lite::tl::*;
use serde_json::Value;
use tonlib_core::cell::BagOfCells;

struct Vectors {
    dir: std::path::PathBuf,
    index: Value,
}

impl Vectors {
    fn load(net: &str) -> Self {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/vectors")
            .join(net);
        let index =
            serde_json::from_slice(&std::fs::read(dir.join("index.json")).unwrap()).unwrap();
        Self { dir, index }
    }

    fn bytes(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.dir.join(format!("{name}.bin"))).unwrap()
    }

    fn entries(&self) -> &Vec<Value> {
        self.index["entries"].as_array().unwrap()
    }
}

fn boc_roots(bytes: &[u8]) -> usize {
    BagOfCells::parse(bytes).expect("BoC").roots.len()
}

/// Checks one recorded `getBlockProof` answer and returns it.
fn chain(v: &Vectors, name: &str, from: &BlockIdExt) -> PartialBlockProof {
    let p = PartialBlockProof::from_bytes(&v.bytes(name)).unwrap();
    assert_eq!(&p.from, from, "{name}: starts at the known block");
    assert!(!p.steps.is_empty(), "{name}: has links");
    let mut at = p.from;
    for step in &p.steps {
        let (a, b) = step.ends();
        assert_eq!(a, &at, "{name}: links are contiguous");
        assert!(
            b.seqno > a.seqno && b.workchain == -1,
            "{name}: forward in masterchain"
        );
        let BlockLink::Forward {
            dest_proof,
            config_proof,
            signatures,
            ..
        } = step
        else {
            panic!("{name}: forward chain has only forward links");
        };
        assert_eq!(boc_roots(dest_proof), 1);
        assert_eq!(boc_roots(config_proof), 1);
        let sigs = match signatures {
            SignatureSet::Ordinary { signatures, .. }
            | SignatureSet::Simplex { signatures, .. } => signatures,
        };
        assert!(!sigs.is_empty() && sigs.iter().all(|s| s.signature.len() == 64));
        at = *b;
    }
    assert_eq!(at, p.to, "{name}: ends at `to`");
    p
}

fn simplex_links(p: &PartialBlockProof) -> usize {
    p.steps
        .iter()
        .filter(|s| {
            matches!(
                s,
                BlockLink::Forward {
                    signatures: SignatureSet::Simplex { .. },
                    ..
                }
            )
        })
        .count()
}

fn check_network(net: &str, network: Network) -> (usize, usize) {
    let v = Vectors::load(net);
    let root = TrustRoot::embedded(network);

    // Every entry is the answer to the recorded request of its method.
    for e in v.entries() {
        let id = match e["method"].as_str().unwrap() {
            "getMasterchainInfo" => 0x89b5e62eu32,
            "getBlockProof" => 0x8aea9c44,
            "getAccountState" => 0x6b890e25,
            "getTransactions" => 0x1c40e7a1,
            m => panic!("unexpected method {m}"),
        };
        let req = hex::decode(e["request_hex"].as_str().unwrap()).unwrap();
        assert_eq!(req[..4], id.to_le_bytes());
        let name = e["file"].as_str().unwrap().trim_end_matches(".bin");
        assert_eq!(v.bytes(name).len() as u64, e["bytes"].as_u64().unwrap());
    }

    let info = MasterchainInfo::from_bytes(&v.bytes("masterchain-info")).unwrap();
    assert_eq!(info.last.workchain, -1);
    assert_eq!(info.last.shard, 0x8000_0000_0000_0000);
    assert_eq!(
        (info.init.root_hash, info.init.file_hash),
        (root.zero_state.root_hash, root.zero_state.file_hash),
        "{net}: server's zero state is the embedded one"
    );

    let first = chain(&v, "block-proof-init-0", &root.init_block);
    let second = chain(&v, "block-proof-init-1", &first.to);
    assert!(!first.complete && !second.complete);
    let tail = PartialBlockProof::from_bytes(&v.bytes("block-proof-head")).unwrap();
    let tail = chain(&v, "block-proof-head", &tail.from);
    assert!(tail.complete);
    assert_eq!(
        tail.to.seqno as u64,
        v.index["head_seqno"].as_u64().unwrap()
    );
    assert!(tail.to.seqno >= info.last.seqno);

    // Account states are read at the head the chain reached; an account that
    // does not exist (a license never bought) has a proof and no state.
    let mut accounts = 0;
    for e in v
        .entries()
        .iter()
        .filter(|e| e["method"] == "getAccountState")
    {
        let name = e["file"].as_str().unwrap().trim_end_matches(".bin");
        if name == "server-error" {
            let err = AccountState::from_bytes(&v.bytes(name)).unwrap_err();
            assert!(matches!(err, TlError::Server { .. }), "{err}");
            continue;
        }
        let s = AccountState::from_bytes(&v.bytes(name)).unwrap();
        assert_eq!(s.id, tail.to, "{name}: read at the proven head");
        assert_eq!(s.shardblk.workchain, 0);
        assert_eq!(
            boc_roots(&s.shard_proof),
            2,
            "{name}: shard proof = mc header + mc state"
        );
        assert_eq!(
            boc_roots(&s.proof),
            2,
            "{name}: proof = shard header + shard state"
        );
        if name.ends_with("-none") {
            assert!(s.state.is_empty(), "{name}: no account");
            continue;
        }
        assert_eq!(boc_roots(&s.state), 1, "{name}: active account state");
        accounts += 1;
    }

    let txs = TransactionList::from_bytes(&v.bytes("transactions")).unwrap();
    assert!(!txs.ids.is_empty());
    assert_eq!(boc_roots(&txs.transactions), txs.ids.len());

    (
        accounts,
        simplex_links(&first) + simplex_links(&second) + simplex_links(&tail),
    )
}

#[test]
fn testnet_answers_parse() {
    let (accounts, simplex) = check_network("testnet", Network::Testnet);
    // StoreRoot, two GameSales, a paid Receipt, a PlayerProfile, V4R2 and V5R1
    // wallets; the absent Receipt is not counted.
    assert_eq!(accounts, 7);
    assert!(simplex > 0, "testnet signs with Simplex");
}

#[test]
fn mainnet_answers_parse() {
    let (accounts, simplex) = check_network("mainnet", Network::Mainnet);
    assert_eq!(accounts, 2);
    let first =
        PartialBlockProof::from_bytes(&Vectors::load("mainnet").bytes("block-proof-init-0"))
            .unwrap();
    assert_eq!(
        simplex_links(&first),
        0,
        "mainnet init_block predates Simplex"
    );
    assert!(simplex > 0, "the mainnet head is signed with Simplex");
}

#[test]
fn request_encoding_matches_recorded_bytes() {
    let v = Vectors::load("testnet");
    let root = TrustRoot::embedded(Network::Testnet);
    let e = &v.entries()[1]; // block-proof-init-0
    assert_eq!(e["file"], "block-proof-init-0.bin");
    let req = LiteRequest::BlockProof {
        known: root.init_block,
        target: None,
    };
    assert_eq!(
        hex::encode(req.to_bytes()),
        e["request_hex"].as_str().unwrap()
    );
    assert_eq!(
        hex::encode(LiteRequest::MasterchainInfo.to_bytes()),
        v.entries()[0]["request_hex"]
    );
}

// ---- Stage 2: shard, account and history proofs ----

use dodged_ton::lite::chain::{verify_proof, BlockRef, TrustStore};
use dodged_ton::lite::proof::{self, AccountState as Proven, ProvenAccount};
use std::sync::{Arc, OnceLock};
use tonlib_core::cell::{ArcCell, Cell};
use tonlib_core::wallet::version_helper::VersionHelper;
use tonlib_core::wallet::wallet_version::WalletVersion;
use tonlib_core::TonAddress;

fn network(v: &Vectors) -> Network {
    match v.index["network"].as_str().unwrap() {
        "mainnet" => Network::Mainnet,
        _ => Network::Testnet,
    }
}

fn block_proof(v: &Vectors, name: &str) -> PartialBlockProof {
    PartialBlockProof::from_bytes(&v.bytes(name)).unwrap()
}

/// A trust store that was never saved: it starts at the embedded root.
fn fresh_store(v: &Vectors) -> TrustStore {
    TrustStore::open(network(v), v.dir.join("no-such-trust.json"))
}

/// The masterchain block the accounts were read at, proven by the recorded
/// last chain step from the embedded accelerator (stage 3).
fn proven_head(v: &Vectors) -> BlockRef {
    static HEADS: OnceLock<std::sync::Mutex<Vec<(String, BlockRef)>>> = OnceLock::new();
    let net = v.index["network"].as_str().unwrap().to_string();
    let mut heads = HEADS.get_or_init(Default::default).lock().unwrap();
    if let Some((_, head)) = heads.iter().find(|(n, _)| *n == net) {
        return *head;
    }
    let head = verify_proof(
        fresh_store(v).key_block(),
        &block_proof(v, "block-proof-head"),
    )
    .unwrap_or_else(|e| panic!("{net} head: {e:#}"))
    .last;
    heads.push((net, head));
    head
}

/// The account the recorded `getAccountState` request asked for.
fn requested(v: &Vectors, name: &str) -> TonAddress {
    let e = v
        .entries()
        .iter()
        .find(|e| e["file"] == format!("{name}.bin"))
        .unwrap();
    let req = hex::decode(e["request_hex"].as_str().unwrap()).unwrap();
    let wc = i32::from_le_bytes(req[84..88].try_into().unwrap());
    let id: [u8; 32] = req[88..120].try_into().unwrap();
    TonAddress::new(wc, tonlib_core::TonHash::from(id))
}

fn answer(v: &Vectors, name: &str) -> AccountState {
    AccountState::from_bytes(&v.bytes(name)).unwrap()
}

fn prove(v: &Vectors, name: &str) -> ProvenAccount {
    proof::verify_account(&proven_head(v), &requested(v, name), &answer(v, name))
        .unwrap_or_else(|e| panic!("{name}: {e:#}"))
}

#[test]
fn proven_account_time_comes_from_the_shard_not_the_masterchain_head() {
    // The shard block of a recording may carry the time of its head (the
    // testnet recording of 11.11 does); one recording must show the lag.
    let mut lag = false;
    for (net, name) in [
        ("testnet", "account-store-root"),
        ("mainnet", "account-wallet-v4"),
    ] {
        let vectors = Vectors::load(net);
        // Not every vector set uses the same wallet label; use a recorded
        // account request if the named wallet is absent.
        let name = if vectors
            .entries()
            .iter()
            .any(|e| e["file"] == format!("{name}.bin"))
        {
            name.to_owned()
        } else {
            vectors
                .entries()
                .iter()
                .filter_map(|e| e["file"].as_str())
                .find(|file| file.starts_with("account-"))
                .unwrap()
                .trim_end_matches(".bin")
                .to_owned()
        };
        let account = prove(&vectors, &name);
        let time = account.shard_gen_utime;
        let head = account.block.gen_utime();
        assert!(time > 1_600_000_000 && time <= head);
        assert!(
            head - time < 3600,
            "recorded shard time must be close to its head"
        );
        lag |= time != head;
    }
    assert!(lag, "a recorded proof demonstrates the shard lag");
}

/// The data cell of a proven active account.
fn data(account: &ProvenAccount) -> &ArcCell {
    match &account.state {
        Proven::Active {
            code_hash: Some(_),
            data: Some(data),
        } => data,
        other => panic!("{}: not active: {other:?}", account.address),
    }
}

/// The recorded testnet accounts are the embedded `dodged-open-1` family
/// (edition 14; the Treasury of before): each one
/// proven, run by the code of the family description, and its storage as
/// the deployment left it (records 1–7 with the fixtures of
/// `tools/testnet-fixtures/`, the pending price of `gameId` 1 with the
/// UsdRate of the family), with the one vote of the deployer's license.
#[test]
#[ignore = "recorded 17.11 testnet snapshot predates 29.11 4-contract layout; re-record with examples/record_lite_vectors.rs after testnet deploy"]
fn testnet_accounts_are_the_family() {
    use dodged_ton::{read, Family, ACCESS_KEY};
    use num_bigint::BigUint;
    let v = Vectors::load("testnet");
    let family = Family::embedded(Network::Testnet);
    let codes = &family.codes;
    let gram = |nano: u64| BigUint::from(nano);
    let deployer = requested(&v, "account-wallet-v4r2");

    let root = prove(&v, "account-store-root");
    assert_eq!(root.address, family.store_root);
    assert!(root.last_tx.is_some() && root.balance > 0);
    let state = read::parse_root(root.data_with_code(&codes.store_root).unwrap()).unwrap();
    assert_eq!((state.network, state.game_count), (-3, 11));
    assert_eq!(state.treasury, family.treasury);

    let (a, b) = (family.game_sale(1).unwrap(), family.game_sale(2).unwrap());
    let game = |name: &str, sale: &TonAddress| {
        let account = prove(&v, name);
        assert_eq!(&account.address, sale, "{name}");
        let game = read::parse_game(account.data_with_code(&codes.game_sale).unwrap()).unwrap();
        assert_eq!(game.root, family.store_root);
        assert_eq!(&family.game_sale(game.game_id).unwrap(), sale);
        game.mutable.unwrap()
    };
    let one = game("account-game-sale-1", &a);
    assert!(one.listed && !one.frozen && one.price == gram(100_000_000));
    assert_eq!(one.keys.publisher, deployer);
    assert_eq!(one.current.as_ref().unwrap().release_id, 3);
    assert_eq!(
        (one.likes, one.dislikes),
        (1, 0),
        "the deployer's license voted"
    );
    let pending = one.pending_price.as_ref().unwrap();
    assert_eq!(
        (&pending.price, pending.activation_at),
        (&gram(150_000_000), 1794942336)
    );
    assert_eq!(pending.usd_rate, family.usd_rate.address, "the UsdRate of the family");
    // The effective price by the shard block time (§3.7): the old one until then.
    let at = root.shard_gen_utime;
    assert!(at < pending.activation_at);
    assert_eq!(one.effective_price(at), &gram(100_000_000));
    assert_eq!(
        one.effective_price(pending.activation_at),
        &gram(150_000_000)
    );
    let two = game("account-game-sale-2", &b);
    assert!(two.listed && two.pending_price.is_none() && two.price == gram(500_000_000));
    assert_eq!(two.current.as_ref().unwrap().release_id, 1);

    let key = BigUint::from(ACCESS_KEY);
    let paid = prove(&v, "account-receipt-paid");
    assert_eq!(paid.address, family.receipt(&a, &deployer, &key).unwrap());
    let receipt = read::parse_receipt(paid.data_with_code(&codes.receipt).unwrap()).unwrap();
    assert!(receipt.paid && receipt.sale == a && receipt.owner == deployer && receipt.key == key);
    assert!(receipt.voted, "its one vote is given");
    let none = prove(&v, "account-receipt-none");
    assert_eq!(none.address, family.receipt(&b, &deployer, &key).unwrap());
    assert!(matches!(none.state, Proven::Nonexist), "{:?}", none.state);

    let pass = prove(&v, "account-vip-pass");
    let p = read::parse_vip_pass(pass.data_with_code(&family.vip.code).unwrap()).unwrap();
    assert_eq!(pass.address, family.vip_pass(&p.wallet).unwrap());
}

/// The proofs of the recorded testnet accounts, whatever family they belong
/// to: each one is proven at its address; a contract is active and not a
/// wallet, a wallet is recognised by its code.
#[test]
fn testnet_accounts_are_proven() {
    let v = Vectors::load("testnet");
    let v4r2 = VersionHelper::get_code(WalletVersion::V4R2).unwrap();
    let root = prove(&v, "account-store-root");
    assert!(root.last_tx.is_some() && root.balance > 0);
    data(&root);
    let none = prove(&v, "account-receipt-none");
    assert!(matches!(none.state, Proven::Nonexist), "{:?}", none.state);

    for name in [
        "account-game-sale-1",
        "account-game-sale-2",
        "account-receipt-paid",
        "account-profile",
    ] {
        let contract = prove(&v, name);
        data(&contract);
        assert_eq!(
            contract.wallet_version(),
            None,
            "{name}: a contract is not a wallet"
        );
        assert!(contract.data_with_code(v4r2).is_err(), "{name}");
    }

    for (name, version) in [
        ("account-wallet-v4r2", WalletVersion::V4R2),
        ("account-wallet-v5r1", WalletVersion::V5R1),
    ] {
        let wallet = prove(&v, name);
        assert_eq!(wallet.wallet_version(), Some(version), "{name}");
        let code = VersionHelper::get_code(version).unwrap();
        assert_eq!(wallet.data_with_code(code).unwrap(), data(&wallet));
    }
    assert_eq!(root.wallet_version(), None);
    // `StorageInfo`: what the rent is counted on and when it was last paid.
    // The root pays its rent from its balance and owes nothing; an absent
    // account has none.
    for account in [&root, &prove(&v, "account-profile")] {
        let s = &account.storage;
        assert!(
            s.cells > 0 && s.bits > s.cells && s.last_paid > 0 && s.last_paid <= account.shard_gen_utime,
            "{s:?}"
        );
    }
    assert_eq!(root.storage.due, 0);
    assert_eq!(none.storage, proof::Storage::default());
}

#[test]
fn mainnet_wallets_are_proven() {
    let v = Vectors::load("mainnet");
    for (name, version) in [
        ("account-wallet-v4r2", WalletVersion::V4R2),
        ("account-wallet-v5r1", WalletVersion::V5R1),
    ] {
        let wallet = prove(&v, name);
        assert_eq!(wallet.wallet_version(), Some(version), "{name}");
        assert_eq!(wallet.shard_block.workchain, 0);
    }
}

/// The proven account and the recorded history answer for it.
fn history(net: &str, account: &str) -> (ProvenAccount, TransactionList) {
    let v = Vectors::load(net);
    let txs = TransactionList::from_bytes(&v.bytes("transactions")).unwrap();
    (prove(&v, account), txs)
}

#[test]
fn history_chains_from_the_proven_account() {
    for (net, account) in [
        ("testnet", "account-store-root"),
        ("mainnet", "account-wallet-v4r2"),
    ] {
        let (acc, list) = history(net, account);
        let txs = proof::verify_transactions(&acc.address, acc.last_tx.unwrap(), &list)
            .unwrap_or_else(|e| panic!("{net}: {e:#}"));
        assert_eq!(txs.len(), list.ids.len());
        assert_eq!((txs[0].lt, txs[0].hash), acc.last_tx.unwrap());
        assert!(txs.windows(2).all(|w| w[0].prev == (w[1].lt, w[1].hash)));
    }
}

// ---- Forgeries: each one must be rejected ----

fn flip(h: &mut [u8; 32]) {
    h[7] ^= 0x10;
}

fn rejected<T: std::fmt::Debug>(what: &str, r: anyhow::Result<T>) {
    assert!(r.is_err(), "{what}: forgery accepted: {r:?}");
}

/// A level-1 pruned branch standing for `cell`.
fn pruned(cell: &ArcCell) -> ArcCell {
    let mut data = vec![1, 1];
    data.extend_from_slice(cell.get_hash(0).as_slice());
    data.extend_from_slice(&cell.get_depth(0).to_be_bytes());
    Arc::new(Cell::new(data, 288, vec![], true).unwrap())
}

#[test]
fn account_forgeries_are_rejected() {
    let v = Vectors::load("testnet");
    let head = proven_head(&v);
    let addr = requested(&v, "account-store-root");
    let honest = answer(&v, "account-store-root");
    let other = answer(&v, "account-game-sale-1");
    let check = |block: &BlockRef, addr: &TonAddress, a: &AccountState| {
        proof::verify_account(block, addr, a).map(|_| ())
    };
    check(&head, &addr, &honest).unwrap();

    // The block itself is a proven `BlockRef` now; the answer may still
    // claim another one.
    let mut a = honest.clone();
    flip(&mut a.id.root_hash);
    rejected("bit in root_hash", check(&head, &addr, &a));
    let mut a = honest.clone();
    flip(&mut a.id.file_hash);
    rejected("bit in file_hash", check(&head, &addr, &a));
    let mut a = honest.clone();
    a.id.seqno -= 1;
    rejected("answer for another block", check(&head, &addr, &a));
    rejected(
        "answer for another address",
        check(&head, &requested(&v, "account-game-sale-1"), &honest),
    );

    let mut a = honest.clone();
    a.shard_proof = honest.proof.clone();
    rejected("shard_proof replaced", check(&head, &addr, &a));
    let mut a = honest.clone();
    flip(&mut a.shardblk.root_hash);
    rejected("bit in shard root_hash", check(&head, &addr, &a));
    let mut a = honest.clone();
    flip(&mut a.shardblk.file_hash);
    rejected("bit in shard file_hash", check(&head, &addr, &a));
    let mut a = honest.clone();
    a.proof = other.proof.clone();
    rejected(
        "proof of another account: pruned branch on the path",
        check(&head, &addr, &a),
    );
    let mut a = honest.clone();
    a.state = other.state.clone();
    rejected("state of another account", check(&head, &addr, &a));
    let mut a = honest.clone();
    a.state.clear();
    rejected("state withheld", check(&head, &addr, &a));

    // Pruned branch in place of `data`: same level-0 hash, data withheld.
    let acc = prove(&v, "account-store-root");
    let data = data(&acc);
    let root = BagOfCells::parse(&honest.state)
        .unwrap()
        .single_root()
        .unwrap();
    let refs: Vec<ArcCell> = root
        .references()
        .iter()
        .map(|r| if r == data { pruned(r) } else { r.clone() })
        .collect();
    let forged = Cell::new(root.data().to_vec(), root.bit_len(), refs, false).unwrap();
    assert_eq!(forged.get_hash(0), root.get_hash(0));
    let mut a = honest.clone();
    a.state = BagOfCells::from_root(forged).serialize(false).unwrap();
    rejected("pruned branch instead of data", check(&head, &addr, &a));

    // `code_hash`: the proven StoreRoot is not a wallet.
    let v4r2 = VersionHelper::get_code(WalletVersion::V4R2).unwrap();
    rejected("other code", acc.data_with_code(v4r2));
}

#[test]
fn history_forgeries_are_rejected() {
    let (acc, list) = history("testnet", "account-store-root");
    let from = acc.last_tx.unwrap();
    let roots = BagOfCells::parse(&list.transactions).unwrap().roots;
    assert!(
        roots.len() >= 3,
        "need 3 transactions to drop the middle one"
    );
    let with = |cells: Vec<ArcCell>| TransactionList {
        ids: list.ids[..cells.len()].to_vec(),
        transactions: BagOfCells::new(&cells).serialize(false).unwrap(),
    };
    let verify = |l: &TransactionList| proof::verify_transactions(&acc.address, from, l);

    rejected(
        "first transaction skipped",
        verify(&with(roots[1..].to_vec())),
    );
    let mut skip = roots.clone();
    skip.remove(1);
    rejected("middle transaction skipped", verify(&with(skip)));
    let (_, mainnet) = history("mainnet", "account-wallet-v4r2");
    let mut swap = roots.clone();
    swap[1] = BagOfCells::parse(&mainnet.transactions).unwrap().roots[0].clone();
    rejected("transaction replaced", verify(&with(swap)));
    let mut cut = roots.clone();
    cut[1] = pruned(&roots[1]);
    rejected("pruned branch instead of a transaction", verify(&with(cut)));
    let mut start = from;
    flip(&mut start.1);
    rejected(
        "history not from the proven last_tx",
        proof::verify_transactions(&acc.address, start, &list),
    );
    let stranger = requested(&Vectors::load("testnet"), "account-game-sale-1");
    rejected(
        "history of another account",
        proof::verify_transactions(&stranger, from, &list),
    );
}

// ---- Stage 3: the key-block chain ----

#[test]
fn chain_from_init_block_is_proven() {
    for net in ["mainnet", "testnet"] {
        let v = Vectors::load(net);
        let first = verify_proof(
            &BlockRef::init_block(network(&v)),
            &block_proof(&v, "block-proof-init-0"),
        )
        .unwrap_or_else(|e| panic!("{net} init-0: {e:#}"));
        let second = verify_proof(&first.key_block, &block_proof(&v, "block-proof-init-1"))
            .unwrap_or_else(|e| panic!("{net} init-1: {e:#}"));
        assert!(second.key_block.id().seqno > first.key_block.id().seqno);
        assert_eq!(
            second.last, second.key_block,
            "{net}: partial proofs end at key blocks"
        );
        assert!(second.last.gen_utime() > first.last.gen_utime());
    }
}

#[test]
fn head_is_proven_and_the_store_continues_from_it() {
    let dir = std::env::temp_dir().join(format!("dodged-l1s3-{}", std::process::id()));
    for net in ["mainnet", "testnet"] {
        let v = Vectors::load(net);
        let path = dir.join(format!("{net}-ton-trust.json"));
        let mut store = TrustStore::open(network(&v), &path);
        assert_eq!(
            store.key_block().id(),
            &TrustRoot::embedded(network(&v)).accelerator
        );
        let head = store.advance(&block_proof(&v, "block-proof-head")).unwrap();
        assert_eq!(head, proven_head(&v));
        assert_eq!(
            head.id().seqno as u64,
            v.index["head_seqno"].as_u64().unwrap()
        );
        // The head is from the recording session (index `at`, Unix seconds).
        let at: Vec<u64> = v.index["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["at"].as_u64().unwrap())
            .collect();
        let (first, last) = (at.iter().min().unwrap(), at.iter().max().unwrap());
        assert!((first - 600..=*last).contains(&u64::from(head.gen_utime())));
        let key = *store.key_block();
        assert!(key.id().seqno > TrustRoot::embedded(network(&v)).accelerator.seqno);

        // The next run continues from the saved key block, not from the root.
        let reopened = TrustStore::open(network(&v), &path);
        assert_eq!((reopened.key_block(), reopened.head()), (&key, Some(&head)));
        // A file of the other network is ignored.
        let other = if net == "mainnet" {
            Network::Testnet
        } else {
            Network::Mainnet
        };
        assert_eq!(
            TrustStore::open(other, &path).key_block().id(),
            &TrustRoot::embedded(other).accelerator
        );
        // So is a file proven from another root (a network reset, a hardfork
        // that came with a launcher update), or of a build that did not
        // record the root.
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let root = hex::encode(TrustRoot::embedded(network(&v)).init_block.root_hash);
        assert_eq!(saved["root"], root.as_str());
        for other_root in [
            serde_json::json!(hex::encode([7u8; 32])),
            serde_json::Value::Null,
        ] {
            let mut file = saved.clone();
            match other_root {
                serde_json::Value::Null => file.as_object_mut().unwrap().remove("root"),
                r => file.as_object_mut().unwrap().insert("root".into(), r),
            };
            std::fs::write(&path, file.to_string()).unwrap();
            assert_eq!(
                TrustStore::open(network(&v), &path).key_block().id(),
                &TrustRoot::embedded(network(&v)).accelerator
            );
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The first link of a recorded proof, as a proof of its own.
fn one_link(v: &Vectors, name: &str) -> PartialBlockProof {
    let mut p = block_proof(v, name);
    p.steps.truncate(1);
    p.to = *p.steps[0].ends().1;
    p
}

fn sig_set(p: &mut PartialBlockProof) -> (&mut i32, &mut i32, &mut Vec<Signature>) {
    let BlockLink::Forward { signatures, .. } = &mut p.steps[0] else {
        unreachable!()
    };
    match signatures {
        SignatureSet::Ordinary {
            validator_set_hash,
            catchain_seqno,
            signatures,
        } => (validator_set_hash, catchain_seqno, signatures),
        SignatureSet::Simplex {
            validator_set_hash,
            cc_seqno,
            signatures,
            ..
        } => (validator_set_hash, cc_seqno, signatures),
    }
}

fn forward_to(p: &mut PartialBlockProof) -> (&mut BlockIdExt, &mut Vec<u8>) {
    let BlockLink::Forward {
        to, config_proof, ..
    } = &mut p.steps[0]
    else {
        unreachable!()
    };
    (to, config_proof)
}

#[test]
fn chain_forgeries_are_rejected() {
    // Mainnet init_block signs ordinarily, testnet with Simplex. A foreign
    // signer is a validator of the other network.
    for (net, other) in [("mainnet", "testnet"), ("testnet", "mainnet")] {
        let v = Vectors::load(net);
        let foreign =
            sig_set(&mut one_link(&Vectors::load(other), "block-proof-init-0")).2[0].clone();
        let root = BlockRef::init_block(network(&v));
        let honest = one_link(&v, "block-proof-init-0");
        verify_proof(&root, &honest).unwrap();
        let forged = |what: &str, edit: &dyn Fn(&mut PartialBlockProof)| {
            let mut p = honest.clone();
            edit(&mut p);
            rejected(&format!("{net}: {what}"), verify_proof(&root, &p));
        };

        forged("bit in a signature", &|p| {
            sig_set(p).2[3].signature[5] ^= 0x04
        });
        forged("bit in validator_set_hash", &|p| *sig_set(p).0 ^= 0x100);
        forged("other catchain_seqno", &|p| *sig_set(p).1 += 1);
        forged("signer twice", &|p| {
            let s = sig_set(p).2;
            s.push(s[0].clone());
        });
        forged("signer replaced by a foreign one", &|p| {
            sig_set(p).2[0] = foreign.clone()
        });
        forged("bit in file_hash of the signed block", &|p| {
            let to = forward_to(p).0;
            flip(&mut to.file_hash);
            p.to = *forward_to(p).0;
        });
        forged("bit in a validator weight", &|p| {
            let config_proof = forward_to(p).1;
            // validator_addr#73 ed25519_pubkey#8e81278a pubkey:bits256 weight:uint64,
            // at any bit offset inside the leaf cell's data.
            let bit = |i: usize| config_proof[i / 8] >> (7 - i % 8) & 1;
            let at = (0..config_proof.len() * 8 - 40)
                .find(|&i| {
                    (0..40).fold(0u64, |a, k| a << 1 | u64::from(bit(i + k))) == 0x738e81278a
                })
                .expect("a ValidatorDescr in the config proof");
            let w = at + 40 + 256 + 63; // lowest bit of the weight
            config_proof[w / 8] ^= 1 << (7 - w % 8);
        });
        forged("first link missing", &|p| {
            let full = block_proof(&v, "block-proof-init-0");
            p.steps = full.steps[1..].to_vec();
            p.to = full.to;
        });
        // The first key block changes the validator set: a link straight to
        // the second one, "signed" under the old set, does not verify.
        // (Skipping a key block that keeps the set is valid, as in tonlib.)
        forged("key block skipped", &|p| {
            let full = block_proof(&v, "block-proof-init-0");
            let (BlockLink::Forward { config_proof, .. }, mut second) =
                (full.steps[0].clone(), full.steps[1].clone())
            else {
                unreachable!()
            };
            if let BlockLink::Forward {
                from,
                config_proof: c,
                ..
            } = &mut second
            {
                *from = full.from;
                *c = config_proof;
            }
            p.to = *second.ends().1;
            p.steps = vec![second];
        });
        forged("backward link", &|p| {
            let (from, to) = (*p.steps[0].ends().0, *p.steps[0].ends().1);
            p.steps[0] = BlockLink::Back {
                to_key_block: true,
                from,
                to,
                dest_proof: vec![],
                proof: vec![],
                state_proof: vec![],
            };
        });
        forged("foreign signer added", &|p| {
            sig_set(p).2.push(foreign.clone())
        });

        // Signatures dropped until the weight is no longer above 2/3: the
        // last accepted set is above it, the next one is rejected.
        let mut p = honest.clone();
        loop {
            sig_set(&mut p).2.pop();
            if let Err(e) = verify_proof(&root, &p) {
                assert!(format!("{e:#}").contains("not above 2/3"), "{net}: {e:#}");
                break;
            }
        }
    }

    // An unknown signature set type does not parse; an unknown Simplex
    // candidate type is rejected.
    let v = Vectors::load("testnet");
    let raw = v.bytes("block-proof-init-0");
    let tag = 0xac249800u32.to_le_bytes();
    let at = raw.windows(4).position(|w| w == tag).unwrap();
    let mut unknown = raw.clone();
    unknown[at..at + 4].copy_from_slice(&0x0badf00du32.to_le_bytes());
    assert_eq!(
        PartialBlockProof::from_bytes(&unknown),
        Err(TlError::UnknownConstructor(0x0badf00d))
    );
    let mut p = one_link(&v, "block-proof-init-0");
    let BlockLink::Forward {
        signatures: SignatureSet::Simplex { candidate, .. },
        ..
    } = &mut p.steps[0]
    else {
        unreachable!()
    };
    candidate[..4].copy_from_slice(&0x0badf00du32.to_le_bytes());
    rejected(
        "unknown candidate type",
        verify_proof(&BlockRef::init_block(Network::Testnet), &p),
    );
}

#[test]
fn trust_store_is_monotonic_and_ignores_downloaded_roots() {
    let dir = std::env::temp_dir().join(format!("dodged-l1s3m-{}", std::process::id()));
    let v = Vectors::load("testnet");
    let path = dir.join("ton-trust.json");
    let mut store = TrustStore::open(Network::Testnet, &path);
    let head = block_proof(&v, "block-proof-head");
    store.advance(&head).unwrap();

    // An older chain, or the same answer again, does not continue the store.
    rejected("block older than the store", store.advance(&head));
    rejected(
        "chain from init_block",
        store.advance(&block_proof(&v, "block-proof-init-0")),
    );

    // A saved key block older than the embedded accelerator is ignored.
    let init = TrustRoot::embedded(Network::Testnet).init_block;
    let stale = serde_json::json!({
        "network": "testnet",
        "key_block": {"seqno": init.seqno, "root_hash": hex::encode(init.root_hash),
                      "file_hash": hex::encode(init.file_hash), "gen_utime": 0},
        "head": null,
    });
    std::fs::write(&path, stale.to_string()).unwrap();
    let store = TrustStore::open(Network::Testnet, &path);
    assert_eq!(
        store.key_block().id(),
        &TrustRoot::embedded(Network::Testnet).accelerator
    );
    // So is a damaged file.
    std::fs::write(&path, b"{ not json").unwrap();
    assert_eq!(
        TrustStore::open(Network::Testnet, &path).key_block(),
        store.key_block()
    );

    // A downloaded config naming another root (here: a real later key block)
    // changes nothing: only its servers are read, the store starts at the
    // embedded root, and a chain from that other root is rejected.
    let other_root = block_proof(&v, "block-proof-init-1").from;
    let cfg = include_str!("../config/testnet.global.config.json")
        .replace(&init.seqno.to_string(), &other_root.seqno.to_string());
    assert!(cfg.contains(&other_root.seqno.to_string()));
    assert!(dodged_ton::lite::config::liteservers(&cfg).is_ok());
    let mut store = TrustStore::open(Network::Testnet, dir.join("fresh.json"));
    rejected(
        "chain from a downloaded root",
        store.advance(&block_proof(&v, "block-proof-init-1")),
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

// ---- Configuration: the prices of the purchase budgets (protocol §3.9) ----

use dodged_ton::fees::{Prices, PurchaseValue, CONFIG_PARAMS};

/// `getConfigParams` at the recorded head, recorded by
/// [`record_config_prices`] (not in `index.json`: the account recorder does not
/// ask for it).
fn config_answer(v: &Vectors) -> ConfigInfo {
    ConfigInfo::from_bytes(&v.bytes("config-prices")).unwrap()
}

#[test]
fn config_prices_are_proven() {
    let v = Vectors::load("testnet");
    let head = proven_head(&v);
    let answer = config_answer(&v);
    let config = proof::verify_config(&head, &CONFIG_PARAMS, &answer).unwrap();
    assert_eq!(
        config.params.keys().copied().collect::<Vec<_>>(),
        CONFIG_PARAMS
    );
    let prices = Prices::from_config(&config.params, head.gen_utime()).unwrap();
    let family = dodged_ton::Family::embedded(Network::Testnet);
    let license = PurchaseValue::new(family, &prices, &100_000_000u32.into(), &0u32.into());
    println!("testnet prices {prices:?}: a 0.1 GRAM license carries {license:?}");
    // The purchase budget is a few hundredths of a GRAM.
    assert!(license.gas > 0u32.into() && license.gas < 50_000_000u32.into());
    // A parameter the configuration does not have is proven absent.
    let mut asked = CONFIG_PARAMS.to_vec();
    asked.push(4_000_000);
    let absent = proof::verify_config(&head, &asked, &answer).unwrap();
    assert!(!absent.params.contains_key(&4_000_000));
}

#[test]
fn config_forgeries_are_rejected() {
    let v = Vectors::load("testnet");
    let head = proven_head(&v);
    let honest = config_answer(&v);
    let check = |a: &ConfigInfo| proof::verify_config(&head, &CONFIG_PARAMS, a).map(|_| ());
    check(&honest).unwrap();
    let mut a = honest.clone();
    flip(&mut a.id.root_hash);
    rejected("another block", check(&a));
    let mut a = honest.clone();
    std::mem::swap(&mut a.state_proof, &mut a.config_proof);
    rejected("proofs swapped", check(&a));
    // A changed byte inside the state proof: the hashes no longer meet.
    for at in [
        honest.config_proof.len() / 2,
        honest.config_proof.len() - 40,
    ] {
        let mut a = honest.clone();
        a.config_proof[at] ^= 0x01;
        rejected("changed config proof byte", check(&a));
    }
    // Withheld data: the parameter cell replaced by a pruned branch.
    let boc = BagOfCells::parse(&honest.config_proof).unwrap();
    let root = boc.single_root().unwrap();
    let deep = |c: &ArcCell| -> ArcCell { pruned(c) };
    let state = root.reference(0).unwrap();
    let pruned_state = Arc::new(
        Cell::new(
            root.data().to_vec(),
            root.bit_len(),
            vec![deep(state)],
            true,
        )
        .unwrap(),
    );
    let mut a = honest.clone();
    a.config_proof = BagOfCells::from_root((*pruned_state).clone())
        .serialize(true)
        .unwrap();
    rejected("state withheld", check(&a));
}

/// Records [`config_answer`] from a public liteserver at the recorded head
/// (a liteserver keeps recent states only, so record soon after the accounts).
/// `cargo test -p dodged-ton --test lite_vectors record_config_prices -- --ignored --nocapture`
#[tokio::test]
#[ignore = "real testnet liteservers; writes tests/vectors/testnet/config-prices.bin"]
async fn record_config_prices() {
    use dodged_ton::lite::config::embedded_liteservers;
    use dodged_ton::lite::pool::{Adnl, LiteTransport};
    let v = Vectors::load("testnet");
    let head = proven_head(&v);
    let request = LiteRequest::ConfigParams {
        block: *head.id(),
        params: CONFIG_PARAMS.iter().map(|&n| n as i32).collect(),
    };
    let transport = Adnl::default();
    for server in embedded_liteservers(Network::Testnet) {
        let Ok(bytes) = transport.query(&server, request.to_bytes()).await else {
            println!("{}: no answer", server.addr);
            continue;
        };
        match ConfigInfo::from_bytes(&bytes)
            .map_err(anyhow::Error::from)
            .and_then(|a| proof::verify_config(&head, &CONFIG_PARAMS, &a))
        {
            Ok(config) => {
                std::fs::write(v.dir.join("config-prices.bin"), &bytes).unwrap();
                println!(
                    "{}: block {} params {:?} — written",
                    server.addr,
                    head.id().seqno,
                    config.params.keys().collect::<Vec<_>>()
                );
                return;
            }
            Err(e) => println!("{}: {e:#}", server.addr),
        }
    }
    panic!("no liteserver answered for block {}", head.id().seqno);
}
