//! The reader of the Board against `spec/vectors/ton/board.json`: raw data
//! of a Board after Sandbox runs of the compiled contract
//! (`contracts/scripts/export-family.mjs`), its fields as the JS side reads
//! them, the places a reader keeps at a block time and the `SetNodes`
//! bodies signed by the node keys of public test seeds.

use std::net::SocketAddr;

use dodged_ton::board::{self, BoardState};
use dodged_ton::lite::config::Network;
use dodged_ton::{cell_from_b64, parse_address, Family};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::Value;
use tonlib_core::cell::ArcCell;
use tonlib_core::TonAddress;

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}"))
}

fn list(v: &Value) -> &Vec<Value> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}"))
}

fn u32_of(v: &Value) -> u32 {
    u32::try_from(v.as_u64().unwrap_or_else(|| panic!("not a number: {v}"))).unwrap()
}

fn hash(cell: &ArcCell) -> String {
    hex::encode(cell.cell_hash().as_slice())
}

fn bytes32(v: &Value) -> [u8; 32] {
    hex::decode(s(v)).unwrap().try_into().unwrap()
}

/// `{ip, port}` of the vector as a socket address.
fn node(v: &Value) -> SocketAddr {
    SocketAddr::new(
        s(&v["ip"]).parse().unwrap(),
        u16::try_from(v["port"].as_u64().unwrap()).unwrap(),
    )
}

fn nodes(v: &Value) -> Vec<SocketAddr> {
    if v.is_null() {
        return Vec::new();
    }
    list(v).iter().map(node).collect()
}

fn vector() -> Value {
    let path = format!(
        "{}/../../../spec/vectors/ton/board.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let codes = &Family::embedded(Network::Testnet).codes;
    assert_eq!(v["family"], "dodged-open-1");
    assert_eq!(
        s(&v["codesHash"]),
        format!("{:064x}", codes.codes_hash().unwrap())
    );
    v
}

#[test]
fn board_states_of_the_vectors_are_read() {
    let v = vector();
    let f = Family::embedded(Network::Testnet);
    assert_eq!(f.board.address.to_hex(), s(&v["board"]));
    assert_eq!(f.treasury.to_hex(), s(&v["treasury"]));
    let constants = &v["nodes"];
    assert_eq!(f.board.nodes_per_place as u64, constants["perPlace"]);
    assert_eq!(u64::from(f.board.nodes_interval), constants["interval"]);
    assert_eq!(u64::from(f.board.nodes_window), constants["window"]);
    assert_eq!(u64::from(f.board.proposal_term), v["proposalTerm"]);
    assert_eq!(u64::from(f.board.place_step), v["placeStep"]);
    let (mut places, mut with_nodes, mut v4) = (0, 0, 0);
    for st in list(&v["states"]) {
        let (case, fl) = (s(&st["case"]), &st["fields"]);
        let data = cell_from_b64(s(&st["data"]["boc"])).unwrap();
        assert_eq!(hash(&data), s(&st["data"]["hash"]));
        // `stateHash`: the hash of StateInit of the Board's code and this data.
        let state = TonAddress::derive(0, f.board.code.clone(), data.clone()).unwrap();
        assert_eq!(
            hex::encode(state.hash_part.as_slice()),
            s(&st["stateHash"]),
            "{case}"
        );
        let b = board::parse_board(&data).unwrap();
        assert_eq!(b.treasury.to_hex(), s(&fl["treasury"]), "{case}");
        let prices = &fl["prices"];
        assert_eq!(b.prices.usd_rate.to_hex(), s(&prices["usdRate"]), "{case}");
        assert_eq!(b.prices.floor_usd.to_string(), s(&prices["floorUsd"]));
        assert_eq!(b.prices.floor_gram.to_string(), s(&prices["floorGram"]));
        assert_eq!(b.prices, f.board.prices, "{case}");
        assert_eq!(b.proposals.len(), list(&fl["proposals"]).len(), "{case}");
        assert_eq!(
            u64::from(fl["proposalCount"].as_u64().unwrap()),
            b.proposals.len() as u64
        );
        // Both sides list a dictionary in the order of its keys.
        for (mine, theirs) in b.proposals.iter().zip(list(&fl["proposals"])) {
            assert_eq!(hex::encode(mine.record), s(&theirs["record"]), "{case}");
            assert_eq!(mine.expires_at, u32_of(&theirs["expiresAt"]), "{case}");
            assert_eq!(mine.paid.to_string(), s(&theirs["paid"]), "{case}");
            assert_eq!(hex::encode(mine.node_key), s(&theirs["nodeKey"]), "{case}");
            assert_eq!(mine.nodes_seq, u32_of(&theirs["nodesSeq"]), "{case}");
            assert_eq!(mine.nodes_at, u32_of(&theirs["nodesAt"]), "{case}");
            assert_eq!(mine.nodes, nodes(&theirs["nodes"]), "{case}");
            places += 1;
            with_nodes += usize::from(!mine.nodes.is_empty());
            v4 += mine.nodes.iter().filter(|n| n.is_ipv4()).count();
        }
        // What a reader keeps at a block of time `at`.
        for live in list(&st["live"]) {
            let at = u32_of(&live["at"]);
            let kept: BoardState = b.clone().live(at);
            let records = kept.proposals.iter().map(|p| hex::encode(p.record));
            let records = records.collect::<Vec<_>>();
            assert_eq!(live["proposals"], Value::from(records), "{case} at {at}");
        }
    }
    assert!(places >= 6 && with_nodes >= 3 && v4 >= 1);
}

/// The floor at the rate of the runs, the fund that stays on the Board, and
/// the price of a freed place, as `board.tolk` computes them (`prices` of
/// the vector).
#[test]
fn place_prices_of_the_vectors() {
    let v = vector();
    let f = Family::embedded(Network::Testnet);
    assert_eq!(f.usd_rate.address.to_hex(), s(&v["usdRate"]));
    let rate = s(&v["rate"]).parse().unwrap();
    let floor = f.board.prices.floor(&rate);
    assert_eq!(floor.to_string(), s(&v["floor"]));
    // The fund a price fills up to: the rent ahead and `writes` SetNodes at their worst.
    let writes = v["fund"]["writes"].as_u64().unwrap();
    let min = |k: &str| {
        s(&v["minValues"][k])
            .parse::<num_bigint::BigUint>()
            .unwrap()
    };
    assert_eq!(
        (min("rentAhead") + min("nodes") * writes).to_string(),
        s(&v["fund"]["full"])
    );
    let mut checked = 0;
    for p in list(&v["prices"]) {
        let place = board::Proposal {
            record: [0; 32],
            expires_at: u32_of(&p["expiresAt"]),
            paid: s(&p["paid"]).parse().unwrap(),
            node_key: [0; 32],
            nodes_seq: 0,
            nodes_at: 0,
            nodes: Vec::new(),
        };
        let floor = s(&p["floor"]).parse().unwrap();
        let at = u32_of(&p["now"]);
        let price = f.board.place_price(&place, at, &floor);
        assert_eq!(price.to_string(), s(&p["price"]), "{p}");
        checked += 1;
    }
    assert!(checked >= 4);
}

/// `SetNodes` as the launcher builds it is the body of the vector bit for
/// bit: the list, the `NodesEntry` whose cell hash the node key signs, and
/// the body with the signature of the public test seed (Ed25519 is
/// deterministic). The node keys of the seeds are the vector's.
#[test]
fn set_nodes_bodies_of_the_vectors_are_built() {
    let v = vector();
    let f = Family::embedded(Network::Testnet);
    let keys: Vec<SigningKey> = list(&v["nodeKeys"])
        .iter()
        .map(|k| {
            let key = SigningKey::from_bytes(&bytes32(&k["seed"]));
            assert_eq!(
                hex::encode(key.verifying_key().to_bytes()),
                s(&k["publicKey"])
            );
            key
        })
        .collect();
    let mut built = 0;
    for case in list(&v["setNodes"]) {
        let name = s(&case["case"]);
        let e = &case["entry"];
        let board_addr = parse_address(s(&e["board"])).unwrap();
        assert_eq!(board_addr, f.board.address, "{name}");
        let written = nodes(&e["nodes"]);
        let list_cell = board::node_list(&written).unwrap();
        assert_eq!(hash(&list_cell), s(&case["list"]["hash"]), "{name}");
        let entry = board::nodes_entry(
            &board_addr,
            &bytes32(&e["place"]),
            u32_of(&e["seq"]),
            u32_of(&e["validUntil"]),
            &written,
        )
        .unwrap();
        assert_eq!(hash(&entry), s(&case["entryCell"]["hash"]), "{name}");
        assert_eq!(hash(&entry), s(&case["signedHash"]), "{name}");
        // The vector names the public key that signed; its seed is public.
        let key = (keys.iter())
            .find(|k| hex::encode(k.verifying_key().to_bytes()) == s(&case["nodeKey"]))
            .unwrap_or_else(|| panic!("{name}: no seed of the node key"));
        let signature = key.sign(entry.cell_hash().as_slice()).to_bytes();
        let body = board::set_nodes(&signature, &entry).unwrap();
        let theirs = cell_from_b64(s(&case["body"]["boc"])).unwrap();
        assert_eq!(hash(&body), hash(&theirs), "{name}");
        assert_eq!(hash(&body), s(&case["body"]["hash"]), "{name}");
        let mut p = body.parser();
        assert_eq!(p.load_u32(32).unwrap(), 0x4751_0072);
        built += 1;
    }
    assert!(built >= 6);
}
