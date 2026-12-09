//! The Rust mirror of `dodged-open-1` against `spec/vectors/ton/`: the
//! vectors come from Sandbox runs of the compiled contracts
//! (`contracts/scripts/export-family.mjs`), so every case here is what the
//! contracts did, not what a second copy of the rules says.

use dodged_ton::body::{self, Delivery, Guard, Keys, Refs, What};
use dodged_ton::fees::{self, Budget, Prices, PurchaseValue};
use dodged_ton::invoice::{self, Invoice, Refused};
use dodged_ton::lite::config::Network;
use dodged_ton::vip::{self, VipPlanLine};
use dodged_ton::{address, cell_from_b64, read, split, usd_rate, Family};
use num_bigint::BigUint;
use serde_json::Value;
use tonlib_core::cell::{ArcCell, CellBuilder};
use tonlib_core::TonAddress;

/// A file of `spec/`; a vector file must be of this family's codes.
fn spec(name: &str) -> Value {
    let path = format!("{}/../../../spec/{name}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let v: Value = serde_json::from_str(&text).unwrap();
    if name.starts_with("vectors/") {
        let codes = &Family::embedded(Network::Testnet).codes;
        assert_eq!(v["family"], "dodged-open-1", "{name}");
        assert_eq!(v["codesHash"], hex(&codes.codes_hash().unwrap()), "{name}");
    }
    v
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}"))
}
/// `"0:<hex>"`.
fn addr(v: &Value) -> TonAddress {
    TonAddress::from_hex_str(s(v)).unwrap()
}
fn raw(a: &TonAddress) -> String {
    format!("{}:{}", a.workchain, hex::encode(a.hash_part.as_slice()))
}
/// A chain-0 account id (`bits256`, 64 hex digits).
fn id(v: &Value) -> TonAddress {
    TonAddress::from_hex_str(&format!("0:{}", s(v))).unwrap()
}
fn maybe_id(v: &Value) -> Option<TonAddress> {
    (!v.is_null()).then(|| id(v))
}
/// `uint256`, 64 hex digits.
fn uint(v: &Value) -> BigUint {
    BigUint::parse_bytes(s(v).as_bytes(), 16).unwrap()
}
/// `coins` and `uint64`: decimal strings.
fn dec(v: &Value) -> BigUint {
    s(v).parse().unwrap()
}
fn dec64(v: &Value) -> u64 {
    s(v).parse().unwrap()
}
fn hex(n: &BigUint) -> String {
    format!("{n:064x}")
}
fn cell_hash(c: &ArcCell) -> String {
    hex::encode(c.cell_hash().as_slice())
}
fn bytes<const N: usize>(v: &Value) -> [u8; N] {
    hex::decode(s(v)).unwrap().try_into().unwrap()
}
fn keys(v: &Value) -> Keys {
    Keys {
        publisher: id(&v["publisher"]),
        guardian: id(&v["guardian"]),
        seller_payout: id(&v["sellerPayout"]),
    }
}
/// The linked list `{seeder, size, next}` of a vector as the lines of a report.
fn report(v: &Value) -> Vec<Delivery> {
    let mut lines = Vec::new();
    let mut line = v;
    while !line.is_null() {
        lines.push(Delivery {
            seeder: id(&line["seeder"]),
            size: dec64(&line["size"]),
        });
        line = &line["next"];
    }
    lines
}
fn refs(v: &Value) -> Refs {
    Refs {
        report: report(&v["report"]),
        curators: report(&v["curators"]),
    }
}
/// The linked list `{dest, bps, gameId, role, next}` of `PlanEntry.plan`.
fn vip_plan(v: &Value) -> Vec<VipPlanLine> {
    let mut lines = Vec::new();
    let mut line = v;
    while !line.is_null() {
        lines.push(VipPlanLine {
            dest: id(&line["dest"]),
            bps: line["bps"].as_u64().unwrap() as u16,
            game_id: dec64(&line["gameId"]),
            role: line["role"].as_u64().unwrap() as u8,
        });
        line = &line["next"];
    }
    lines
}
/// A `VipPass` state against the fields of a vector.
fn assert_vip_pass(p: &read::VipPassState, f: &Value, case: &str) {
    assert_eq!(Value::from(p.network), f["network"], "{case}: network");
    assert_eq!(p.treasury, addr(&f["treasury"]), "{case}: treasury");
    assert_eq!(p.wallet, addr(&f["wallet"]), "{case}: wallet");
    match (&p.period, &f["period"]) {
        (None, Value::Null) => assert_eq!(p.until, 0, "{case}: until"),
        (Some(per), pf) => {
            assert_eq!(u64::from(per.until), pf["until"].as_u64().unwrap(), "{case}: until");
            assert_eq!(p.until, per.until, "{case}: mirror until");
            assert_eq!(per.vip_key, bytes::<32>(&pf["vipKey"]), "{case}: vipKey");
            assert_eq!(per.escrow, dec(&pf["escrow"]), "{case}: escrow");
            assert_eq!(u64::from(per.seq), pf["seq"].as_u64().unwrap(), "{case}: seq");
            assert_eq!(u64::from(per.plan_at), pf["planAt"].as_u64().unwrap(), "{case}: planAt");
            assert_eq!(u64::from(per.total_bps), pf["totalBps"].as_u64().unwrap(), "{case}: totalBps");
            assert_eq!(per.plan, vip_plan(&pf["plan"]), "{case}: plan");
        }
        other => panic!("{case}: period mismatch {other:?}"),
    }
}
fn assert_invoice(inv: &Invoice, f: &Value, case: &str) {
    assert_eq!(raw(&inv.sale), s(&f["sale"]), "{case}: sale");
    assert_eq!(inv.item, uint(&f["item"]), "{case}: item");
    assert_eq!(inv.amount, dec(&f["amount"]), "{case}: amount");
    assert_eq!(
        inv.payer.as_ref().map(raw).as_deref(),
        f["payer"].as_str(),
        "{case}: payer"
    );
    assert_eq!(
        u64::from(inv.valid_until),
        f["validUntil"].as_u64().unwrap(),
        "{case}"
    );
    assert_eq!(
        Some(inv.repeatable),
        f["repeatable"].as_bool(),
        "{case}: repeatable"
    );
    assert_eq!(
        inv.title.as_deref(),
        f["meta"]["title"].as_str(),
        "{case}: title"
    );
}

#[test]
fn addresses_of_both_networks() {
    let v = spec("vectors/ton/addresses.json");
    let mut cases = 0;
    for (net, network) in [("testnet", Network::Testnet), ("mainnet", Network::Mainnet)] {
        let f = Family::embedded(network);
        let n = &v["networks"][net];
        assert_eq!(n["networkId"], f.network_id);
        // The Treasury follows from its code and owner; StoreRoot names it.
        let t = &n["treasury"];
        let owner = addr(&t["owner"]);
        let treasury_data = address::treasury_data(&owner).unwrap();
        assert_eq!(cell_hash(&treasury_data), s(&t["dataHash"]), "{net}");
        assert_eq!(
            raw(&address::treasury(&f.codes, &owner).unwrap()),
            s(&t["address"]),
            "{net}: Treasury"
        );
        assert_eq!(raw(&f.treasury), s(&t["address"]), "{net}: Treasury");
        cases += 1;
        // The deposit is data of the StoreRoot: another deposit, another address.
        assert_eq!(f.register_deposit, dec(&n["registerDeposit"]), "{net}");
        // The UsdRate follows from its code and three sources; a record names
        // it in Register and SetPrice, the Board in its data.
        let r = &n["usdRate"];
        let rate = &f.usd_rate;
        let sources: Vec<String> = rate.sources.iter().map(raw).collect();
        let theirs: Vec<&str> = r["sources"].as_array().unwrap().iter().map(s).collect();
        assert_eq!(sources, theirs, "{net}: sources");
        assert_eq!(rate.min_depth, dec(&r["minDepth"]), "{net}");
        let rate_data = usd_rate::initial_data(&rate.sources, &rate.min_depth).unwrap();
        assert_eq!(cell_hash(&rate_data), s(&r["dataHash"]), "{net}");
        assert_eq!(cell_hash(&rate.code), s(&r["codeHash"]), "{net}");
        let derived = TonAddress::derive(0, rate.code.clone(), rate_data).unwrap();
        assert_eq!(raw(&derived), s(&r["address"]), "{net}: UsdRate");
        assert_eq!(raw(&rate.address), s(&r["address"]), "{net}: UsdRate");
        // Only testnet asks mocks, one in each slot of its UsdRate.
        assert_eq!(n["mocks"].is_array(), net == "testnet", "{net}");
        if let Some(mocks) = n["mocks"].as_array() {
            let mocks: Vec<&str> = mocks.iter().map(|m| s(&m["address"])).collect();
            assert_eq!(mocks, sources, "{net}: mocks");
        }
        cases += 1;
        let root_data = address::root_data(
            f.network_id,
            &f.treasury,
            &f.register_deposit,
            &f.codes,
        )
        .unwrap();
        assert_eq!(cell_hash(&root_data), s(&n["storeRootDataHash"]), "{net}");
        assert_eq!(raw(&f.store_root), s(&n["storeRoot"]), "{net}: StoreRoot");
        cases += 1;
        for g in n["gameSales"].as_array().unwrap() {
            let game_id = dec64(&g["gameId"]);
            assert_eq!(addr(&g["root"]), f.store_root);
            let data = address::game_data(&f.store_root, game_id).unwrap();
            assert_eq!(
                cell_hash(&data),
                s(&g["dataHash"]),
                "{net}: gameId {game_id}"
            );
            assert_eq!(
                raw(&f.game_sale(game_id).unwrap()),
                s(&g["address"]),
                "{net}: gameId {game_id}"
            );
            cases += 1;
        }
        for p in n["vipPasses"].as_array().unwrap() {
            let wallet = addr(&p["wallet"]);
            assert_eq!(p["networkId"], f.network_id, "{net}: vipPass");
            assert_eq!(addr(&p["treasury"]), f.treasury, "{net}: vipPass");
            let data = address::vip_pass_data(f.network_id, &f.treasury, &wallet).unwrap();
            assert_eq!(cell_hash(&data), s(&p["dataHash"]), "{net}: vipPass");
            assert_eq!(
                raw(&f.vip_pass(&wallet).unwrap()),
                s(&p["address"]),
                "{net}: vipPass"
            );
            cases += 1;
        }
        for r in n["receipts"].as_array().unwrap() {
            let (sale, owner) = (addr(&r["sale"]), addr(&r["owner"]));
            let key = uint(&r["key"]);
            if let Some(rep) = r["repeatable"].as_object() {
                let derived = address::repeatable_key(&uint(&rep["item"]), dec64(&rep["queryId"]));
                assert_eq!(derived.unwrap(), key, "{net}: repeatable key");
            }
            let data = address::receipt_data(&sale, &owner, &key, false, false).unwrap();
            assert_eq!(cell_hash(&data), s(&r["dataHash"]), "{net}: receipt");
            assert_eq!(
                raw(&f.receipt(&sale, &owner, &key).unwrap()),
                s(&r["address"]),
                "{net}: receipt"
            );
            cases += 1;
        }
    }
    // 40: the UsdRate of each network.
    assert_eq!(cases, 40);
    // None in either network (owner 19.11: registration is free): a record keeps its keep.
    let deposit = |network| Family::embedded(network).register_deposit.clone();
    assert_eq!(deposit(Network::Mainnet), BigUint::ZERO);
    assert_eq!(deposit(Network::Testnet), BigUint::ZERO);
}

#[test]
fn client_message_bodies() {
    let v = spec("vectors/ton/messages.json");
    let mut built = 0;
    for m in v["messages"].as_array().unwrap() {
        if m["source"] == "contract" {
            continue;
        }
        let (case, f) = (s(&m["case"]), &m["fields"]);
        let query_id = f["queryId"].as_str().map_or(0, |id| id.parse().unwrap());
        let cell = match s(&m["name"]) {
            "Register" => body::register(
                query_id,
                &dec(&f["price"]),
                &dec(&f["priceUsd"]),
                &addr(&f["usdRate"]),
                &uint(&f["invoiceKey"]),
                &keys(&f["keys"]),
            ),
            "Purchase" => {
                let what = if let Some(a) = f["what"].get("Access") {
                    What::Access {
                        expected_price: dec(&a["expectedPrice"]),
                    }
                } else {
                    let b = &f["what"]["ByInvoice"];
                    // The signed cell travels unchanged as the body's first reference.
                    let invoice = cell_from_b64(s(&m["boc"]))
                        .unwrap()
                        .reference(0)
                        .unwrap()
                        .clone();
                    assert_invoice(&invoice::parse(&invoice).unwrap(), &b["invoice"], case);
                    What::ByInvoice {
                        signature: bytes(&b["signature"]),
                        invoice,
                    }
                };
                body::purchase(query_id, &what, &refs(&f["refs"]))
            }
            "Publish" => body::publish(query_id, &bytes(&f["manifestHash"])),
            "SetPrice" => {
                let rate = addr(&f["usdRate"]);
                assert_eq!(
                    rate,
                    Family::embedded(Network::Testnet).usd_rate.address,
                    "{case}"
                );
                body::set_price(query_id, &dec(&f["price"]), &dec(&f["priceUsd"]), &rate)
            }
            "SetPayout" => body::set_payout(query_id, &id(&f["payout"])),
            "Guard" => body::guard(
                query_id,
                &Guard {
                    publisher: maybe_id(&f["publisher"]),
                    guardian: maybe_id(&f["guardian"]),
                    invoice_key: (!f["invoiceKey"].is_null()).then(|| uint(&f["invoiceKey"])),
                    frozen: f["frozen"].as_bool(),
                    listed: f["listed"].as_bool(),
                },
            ),
            "ProveReceipt" => body::prove_receipt(query_id),
            "Vote" => body::vote(query_id, f["like"].as_bool().unwrap()),
            "BuyVip" => vip::buy_vip(
                query_id,
                &dec(&f["amount"]),
                f["treasuryBps"].as_u64().unwrap() as u16,
                &bytes(&f["vipKey"]),
            ),
            "UpdatePlan" => {
                let ef = &f["entry"];
                let entry = vip::plan_entry(
                    &addr(&ef["vipPass"]),
                    ef["until"].as_u64().unwrap() as u32,
                    ef["seq"].as_u64().unwrap() as u32,
                    ef["validUntil"].as_u64().unwrap() as u32,
                    &vip_plan(&ef["plan"]),
                )
                .unwrap();
                vip::update_plan(&bytes(&f["signature"]), &entry)
            }
            "Distribute" => vip::distribute(&addr(&f["keeper"])),
            // Sent by the owner of the Treasury, not by a client of the store.
            "Withdraw" | "TransferTreasury" | "AcceptTreasury" => continue,
            other => panic!("{case}: no builder for the client message {other}"),
        }
        .unwrap();
        assert_eq!(cell_hash(&cell), s(&m["hash"]), "{case}");
        assert_eq!(
            cell.bit_len() as u64,
            m["bits"].as_u64().unwrap(),
            "{case}: bits"
        );
        assert_eq!(
            cell.references().len() as u64,
            m["refs"].as_u64().unwrap(),
            "{case}: refs"
        );
        built += 1;
    }
    assert_eq!(built, 16, "every client and external message of §3.3 / §3.13 has a builder");

    let mut cells = 0;
    for c in v["cells"].as_array().unwrap() {
        let hash = s(&c["hash"]);
        match s(&c["name"]) {
            "Keys" => assert_eq!(
                cell_hash(&body::keys_cell(&keys(&c["fields"])).unwrap()),
                hash
            ),
            "Refs" => assert_eq!(
                cell_hash(&body::refs_cell(&refs(&c["fields"])).unwrap()),
                hash
            ),
            "Delivery" => {
                let lines = report(&c["fields"]);
                assert_eq!(lines.len(), 8, "a full report");
                let cell = body::report_cell(&lines).unwrap().unwrap();
                assert_eq!(cell_hash(&cell), hash);
            }
            "PlanEntry" => {
                let f = &c["fields"];
                let cell = vip::plan_entry(
                    &addr(&f["vipPass"]),
                    f["until"].as_u64().unwrap() as u32,
                    f["seq"].as_u64().unwrap() as u32,
                    f["validUntil"].as_u64().unwrap() as u32,
                    &vip_plan(&f["plan"]),
                )
                .unwrap();
                assert_eq!(cell_hash(&cell), hash);
            }
            "VipPlanLine" => {
                let lines = vip_plan(&c["fields"]);
                assert_eq!(lines.len(), 3, "author + seeder + curator");
                let cell = vip::plan_cell(&lines).unwrap().unwrap();
                assert_eq!(cell_hash(&cell), hash);
            }
            "Invoice" => {
                let cell = cell_from_b64(s(&c["boc"])).unwrap();
                assert_eq!(cell_hash(&cell), hash);
                assert_invoice(
                    &invoice::parse(&cell).unwrap(),
                    &c["fields"],
                    "Invoice cell",
                );
            }
            _ => continue,
        }
        cells += 1;
    }
    assert_eq!(cells, 6);
    assert!(body::report_cell(&[]).unwrap().is_none());
    assert!(vip::plan_cell(&[]).unwrap().is_none());
}

#[test]
fn storage_and_the_effective_price() {
    let v = spec("vectors/ton/states.json");
    let f = Family::embedded(Network::Testnet);
    let (mut checked, mut vips) = (0, 0);
    for st in v["states"].as_array().unwrap() {
        let (case, fl) = (s(&st["case"]), &st["fields"]);
        let data = cell_from_b64(s(&st["data"]["boc"])).unwrap();
        assert_eq!(cell_hash(&data), s(&st["data"]["hash"]), "{case}");
        let code = match s(&st["contract"]) {
            "GameSale" => &f.codes.game_sale,
            "StoreRoot" => &f.codes.store_root,
            "Treasury" => &f.codes.treasury,
            "Receipt" => &f.codes.receipt,
            "VipPass" => &f.vip.code,
            other => panic!("{other}"),
        };
        // `stateHash`: the hash of StateInit of the code and the current data.
        let state = TonAddress::derive(0, code.clone(), data.clone()).unwrap();
        assert_eq!(
            hex::encode(state.hash_part.as_slice()),
            s(&st["stateHash"]),
            "{case}"
        );
        match s(&st["contract"]) {
            "GameSale" => {
                let g = read::parse_game(&data).unwrap();
                assert_eq!(g.root, addr(&fl["root"]), "{case}");
                assert_eq!(g.game_id, dec64(&fl["gameId"]), "{case}");
                assert_eq!(
                    raw(&f.game_sale(g.game_id).unwrap()),
                    s(&st["address"]),
                    "{case}"
                );
                let m = &fl["mutable"];
                let Some(g) = g.mutable else {
                    assert!(m.is_null(), "{case}");
                    checked += 1;
                    continue;
                };
                assert_eq!(Some(g.listed), m["listed"].as_bool(), "{case}");
                assert_eq!(Some(g.frozen), m["frozen"].as_bool(), "{case}");
                assert_eq!(g.price, dec(&m["price"]), "{case}");
                assert_eq!(g.price_usd, dec(&m["priceUsd"]), "{case}");
                assert_eq!(raw(&g.usd_rate), s(&m["codes"]["usdRate"]), "{case}");
                assert_eq!(g.usd_rate, f.usd_rate.address, "{case}");
                assert_eq!(g.invoice_key, uint(&m["invoiceKey"]), "{case}");
                assert_eq!(g.keys, keys(&m["keys"]), "{case}");
                match (&g.current, &m["current"]) {
                    (None, Value::Null) => {}
                    (Some(r), c) => {
                        assert_eq!(r.manifest_hash, uint(&c["manifestHash"]), "{case}");
                        assert_eq!(u64::from(r.release_id), c["releaseId"].as_u64().unwrap());
                        assert_eq!(
                            u64::from(r.activation_at),
                            c["activationAt"].as_u64().unwrap()
                        );
                    }
                    other => panic!("{case}: current {other:?}"),
                }
                match (&g.pending_price, &m["pendingPrice"]) {
                    (None, Value::Null) => assert_eq!(*g.effective_price(u32::MAX), g.price),
                    (Some(p), c) => {
                        assert_eq!(p.price, dec(&c["price"]), "{case}");
                        assert_eq!(p.price_usd, dec(&c["priceUsd"]), "{case}");
                        assert_eq!(raw(&p.usd_rate), s(&c["usdRate"]), "{case}");
                        let at = c["activationAt"].as_u64().unwrap() as u32;
                        assert_eq!(p.activation_at, at, "{case}");
                        // §3.7: the pending price is in force from activationAt on.
                        assert_eq!(*g.effective_price(at - 1), g.price, "{case}");
                        assert_eq!(*g.effective_price(at), p.price, "{case}");
                        assert_eq!(*g.effective_price_usd(at - 1), g.price_usd, "{case}");
                        assert_eq!(*g.effective_price_usd(at), p.price_usd, "{case}");
                        assert_eq!(*g.effective_usd_rate(at - 1), g.usd_rate, "{case}");
                        assert_eq!(*g.effective_usd_rate(at), p.usd_rate, "{case}");
                        let now = v["now"].as_u64().unwrap() as u32;
                        assert_eq!(*g.effective_price(now), g.price, "{case}: not yet at NOW");
                    }
                    other => panic!("{case}: pendingPrice {other:?}"),
                }
            }
            "StoreRoot" => {
                let r = read::parse_root(&data).unwrap();
                assert_eq!(Value::from(r.network), fl["network"], "{case}");
                assert_eq!(r.game_count, dec64(&fl["gameCount"]), "{case}");
                assert_eq!(raw(&r.treasury), s(&fl["treasury"]), "{case}");
                assert_eq!(r.treasury, f.treasury, "{case}");
                assert_eq!(r.deposit, dec(&fl["deposit"]), "{case}");
                assert_eq!(r.deposit, f.register_deposit, "{case}");
                assert!(fl.get("usdRate").is_none(), "{case}: StoreRoot names no UsdRate");
                assert_eq!(raw(&f.store_root), s(&st["address"]));
            }
            "Treasury" => {
                assert_eq!(raw(&f.treasury), s(&st["address"]), "{case}");
                // Without a successor the data is the initial data of its owner.
                if fl["pendingOwner"].is_null() {
                    let owner = addr(&fl["owner"]);
                    assert_eq!(address::treasury_data(&owner).unwrap(), data, "{case}");
                    assert_eq!(address::treasury(&f.codes, &owner).unwrap(), state);
                }
            }
            "Receipt" => {
                let r = read::parse_receipt(&data).unwrap();
                let (sale, owner, key) = (addr(&fl["sale"]), addr(&fl["owner"]), uint(&fl["key"]));
                assert_eq!((&r.sale, &r.owner, &r.key), (&sale, &owner, &key), "{case}");
                assert_eq!(Some(r.paid), fl["paid"].as_bool(), "{case}");
                assert_eq!(
                    raw(&f.receipt(&sale, &owner, &key).unwrap()),
                    s(&st["address"]),
                    "{case}"
                );
                // A frozen license keeps this hash: it is recognised by it (§3.1).
                assert_eq!(
                    f.receipt_state(&sale, &owner, &key, r.paid, r.voted)
                        .unwrap(),
                    state,
                    "{case}"
                );
            }
            "VipPass" => {
                let p = read::parse_vip_pass(&data).unwrap();
                assert_vip_pass(&p, fl, case);
                assert_eq!(p.treasury, f.treasury, "{case}");
                assert_eq!(p.network, f.network_id, "{case}");
                vips += usize::from(p.until > 0);
                assert_eq!(
                    raw(&f.vip_pass(&p.wallet).unwrap()),
                    s(&st["address"]),
                    "{case}"
                );
            }
            _ => unreachable!(),
        }
        checked += 1;
    }
    assert_eq!((checked, vips), (13, 1));
}

/// `vip.json`, `VipPass` 30-day escrow lifecycle (`BuyVip` -> `UpdatePlan` ->
/// `Distribute` + empty-plan fallback to Treasury) as the companion contract ran it.
#[test]
fn vip_pass_escrow_lifecycle() {
    let v = spec("vectors/ton/vip.json");
    let f = Family::embedded(Network::Testnet);
    let prices = vector_prices(&spec("vectors/ton/fees.json"));
    let body = |cell: &ArcCell, v: &Value, what: &str| {
        assert_eq!(cell_hash(cell), s(&v["hash"]), "{what}");
        assert_eq!(cell.bit_len() as u64, v["bits"].as_u64().unwrap(), "{what}");
        let refs = cell.references().len() as u64;
        assert_eq!(refs, v["refs"].as_u64().unwrap(), "{what}");
    };
    let state = |v: &Value, what: &str| {
        let data = cell_from_b64(s(&v["data"]["boc"])).unwrap();
        assert_eq!(cell_hash(&data), s(&v["data"]["hash"]), "{what}");
        let p = read::parse_vip_pass(&data).unwrap();
        assert_vip_pass(&p, &v["fields"], what);
        p
    };

    // Constants and fee formulas.
    let vc = &v["constants"];
    assert_eq!(u64::from(f.vip.term), vc["VIP_TERM"].as_u64().unwrap());
    assert_eq!(f.vip.min_payouts, vc["VIP_MIN_PAYOUTS"].as_u64().unwrap());
    assert_eq!(u64::from(f.vip.min_treasury_bps), vc["VIP_MIN_TREASURY_BPS"].as_u64().unwrap());
    assert_eq!(f.vip.max_payouts as u64, vc["MAX_VIP_PAYOUTS"].as_u64().unwrap());
    assert_eq!(u64::from(f.vip.max_updates), vc["MAX_VIP_UPDATES"].as_u64().unwrap());
    assert_eq!(u64::from(f.vip.plan_window), vc["VIP_PLAN_WINDOW"].as_u64().unwrap());
    assert_eq!(u64::from(f.vip.keeper_grace), vc["VIP_KEEPER_GRACE"].as_u64().unwrap());
    assert_eq!(f.vip.keeper_floor, vc["VIP_KEEPER_FLOOR"].as_u64().unwrap());
    assert_eq!(f.vip.rent_seconds, vc["VIP_RENT_SECONDS"].as_u64().unwrap());
    assert_eq!(prices.vip_min(f), dec(&v["vipMin"]));
    assert_eq!(fees::buy_vip_fees(f, &prices), dec(&v["buyVipFees"]));
    assert_eq!(fees::update_plan_fees(f, &prices), dec(&v["updatePlanFees"]));
    assert_eq!(fees::distribute_exec_fees(f, &prices), dec(&v["distributeExecFees"]));
    assert_eq!(fees::distribute_import_fees(f, &prices), dec(&v["distributeImportFees"]));
    assert_eq!(fees::vip_rent(f, &prices), dec(&v["vipRent"]));

    // 1. BuyVip 50/50 escrow from wallet to its undeployed VipPass.
    let buy = &v["buy"];
    let wallet = addr(&buy["wallet"]);
    let pass = f.vip_pass(&wallet).unwrap();
    assert_eq!(raw(&pass), s(&buy["vipPass"]));
    let initial = address::vip_pass_data(f.network_id, &f.treasury, &wallet).unwrap();
    body(&initial, &buy["initialData"], "initial data");
    let init = f.vip_pass_init(&wallet).unwrap();
    assert_eq!(init.cell_hash().as_slice(), pass.hash_part.as_slice());

    // Mainnet VipPass StateInit hash equals derived address, and non-basechain wallets fail fast.
    let fm = Family::embedded(Network::Mainnet);
    let mp = fm.vip_pass(&wallet).unwrap();
    let mi = fm.vip_pass_init(&wallet).unwrap();
    assert_eq!(mi.cell_hash().as_slice(), mp.hash_part.as_slice());
    let mc_wallet = TonAddress::new(-1, wallet.hash_part.clone());
    assert!(fm.vip_pass(&mc_wallet).is_err());
    assert!(fm.vip_pass_init(&mc_wallet).is_err());

    let bf = &buy["body"]["fields"];
    let amount = dec(&bf["amount"]);
    let treasury_bps = bf["treasuryBps"].as_u64().unwrap() as u16;
    let vip_key = bytes::<32>(&bf["vipKey"]);
    let query_id = dec64(&bf["queryId"]);
    let built = vip::buy_vip(query_id, &amount, treasury_bps, &vip_key).unwrap();
    body(&built, &buy["body"], "BuyVip");
    assert!(amount >= prices.vip_min(f));
    let escrow = &amount - (&amount * u32::from(treasury_bps) / 10_000u32);
    assert_eq!(fees::escrow_reserve(f, &prices, &escrow, true), dec(&buy["reserve"]));
    assert_eq!(
        fees::buy_vip_value(f, &prices, &amount, treasury_bps, true, &BigUint::ZERO),
        dec(&buy["value"])
    );
    let fee_cell = cell_from_b64(s(&buy["fee"]["body"]["boc"])).unwrap();
    let fee_body = read::parse_fee(&fee_cell).unwrap();
    let st = state(&buy["state"], "bought");
    let now = v["now"].as_u64().unwrap();
    assert_eq!(u64::from(st.until), now + u64::from(f.vip.term));
    assert_eq!(fee_body.vip_pass(f, &pass), Some(pass.clone()));
    assert_eq!(fee_body.vip_escrow(f, &pass), Some((pass.clone(), st.until)));
    // Spoofed sender address MUST be rejected by Fee::vip_pass / Fee::vip_escrow.
    assert_eq!(fee_body.vip_pass(f, &wallet), None);
    assert_eq!(fee_body.vip_escrow(f, &wallet), None);

    // 2. External UpdatePlan signed by vipKey.
    let upd = &v["updatePlan"];
    let ef = &upd["entry"]["fields"];
    let plan = vip_plan(&ef["plan"]);
    let entry = vip::plan_entry(
        &addr(&ef["vipPass"]),
        ef["until"].as_u64().unwrap() as u32,
        ef["seq"].as_u64().unwrap() as u32,
        ef["validUntil"].as_u64().unwrap() as u32,
        &plan,
    )
    .unwrap();
    body(&entry, &upd["entry"], "PlanEntry");
    let upd_body = vip::update_plan(&bytes(&upd["body"]["fields"]["signature"]), &entry).unwrap();
    body(&upd_body, &upd["body"], "UpdatePlan");
    let upd_st = state(&upd["state"], "planned");
    let period = upd_st.period.as_ref().unwrap();
    assert_eq!(period.seq, 1);
    assert_eq!(period.total_bps, 10_000);
    assert_eq!(period.plan, plan);

    // 3. Permissionless Distribute after 24 h grace: keeper reward + Shares + Excess + reset.
    let dist = &v["distribute"];
    let keeper = addr(&dist["keeper"]);
    let dist_body = vip::distribute(&keeper).unwrap();
    body(&dist_body, &dist["body"], "Distribute");
    let shares = dist["shares"].as_array().unwrap();
    assert_eq!(shares.len(), plan.len());
    for (sh, line) in shares.iter().zip(&plan) {
        let got = read::parse_share(&cell_from_b64(s(&sh["body"]["boc"])).unwrap()).unwrap();
        assert_eq!(got.role, line.role);
        assert_eq!((got.game_id, got.query_id), (line.game_id, u64::from(st.until)));
        assert_eq!(dodged_ton::u256_bytes(&got.key).unwrap(), wallet.hash_part.as_slice());
        assert_eq!(dec(&sh["value"]), &escrow * u32::from(line.bps) / 10_000u32);
    }
    assert_eq!(dec(&dist["keeperReward"][0]), fees::keeper_reward(f, &prices, &escrow));
    // Also verify `escrow_reserve` / `buy_vip_value` with `has_key = false` and out-of-range `treasury_bps` safety.
    let no_key = fees::escrow_reserve(f, &prices, &escrow, false);
    assert!(no_key < fees::escrow_reserve(f, &prices, &escrow, true));
    assert_eq!(
        fees::buy_vip_value(f, &prices, &amount, 10_000, false, &BigUint::ZERO),
        &amount + fees::buy_vip_fees(f, &prices)
    );
    assert_eq!(
        fees::buy_vip_value(f, &prices, &amount, 12_345, true, &BigUint::ZERO),
        &amount + fees::buy_vip_fees(f, &prices)
    );
    let reset_st = state(&dist["state"], "distributed");
    assert!(reset_st.period.is_none());
    assert_eq!(reset_st.until, 0);
    // After Distribute, storage resets byte-for-byte to initial StateInit data!
    assert_eq!(s(&dist["state"]["data"]["hash"]), s(&buy["initialData"]["hash"]));

    // 4. Empty-plan Distribute: 100 % of escrow goes to Treasury as plain top-up.
    let emp = &v["emptyPlanDistribute"];
    let emp_wallet = addr(&emp["wallet"]);
    assert_eq!(raw(&f.vip_pass(&emp_wallet).unwrap()), s(&emp["vipPass"]));
    assert_eq!(dec(&emp["treasuryTopUp"]), escrow);
    let emp_st = state(&emp["state"], "empty-plan distributed");
    assert!(emp_st.period.is_none());
}

/// The external message helper (`Flush` on `UsdRate`, `SetNodes` on `Board`):
/// `ext_in_msg_info` with no source and no import fee, no StateInit, body by ref.
#[test]
fn an_external_message_carries_a_body_to_an_account() {
    let v = spec("vectors/ton/usd-rate.json");
    assert_eq!(s(&v["flows"]["flushed"]["transactions"][0]["at"]), "UsdRate");
    let target = addr(&v["states"][0]["address"]);
    let body = cell_from_b64(s(&v["flows"]["flushed"]["body"]["boc"])).unwrap();
    let boc = dodged_ton::external(&target, &body).unwrap();
    let message = dodged_ton::untrusted_cell(&boc).unwrap();
    let mut p = message.parser();
    assert_eq!(p.load_u8(2).unwrap(), 0b10, "ext_in_msg_info");
    assert_eq!(p.load_u8(2).unwrap(), 0, "src: addr_none");
    assert_eq!(p.load_address().unwrap(), target);
    assert_eq!(p.load_coins().unwrap(), BigUint::ZERO, "import_fee");
    assert!(!p.load_bit().unwrap(), "no StateInit");
    assert!(p.load_bit().unwrap(), "the body by reference");
    assert_eq!(p.remaining_bits(), 0);
    assert_eq!(message.references().len(), 1);
    assert_eq!(message.reference(0).unwrap().cell_hash(), body.cell_hash());
}

/// `minPayout` of the vectors: `MIN_PAYOUT_FORWARDS` lump prices of the
/// config they were run with (`fees.json`).
fn vector_min(split: &Value) -> BigUint {
    let fees = spec("vectors/ton/fees.json");
    let prices = vector_prices(&fees);
    let min = prices.min_payout(&Family::embedded(Network::Testnet).constants);
    assert_eq!(min, dec(&fees["minPayout"]["value"]));
    assert_eq!(min, dec(&split["minPayout"]));
    min
}

#[test]
fn split_shown_in_the_payment_window() {
    let v = spec("vectors/ton/split.json");
    let c = &Family::embedded(Network::Testnet).constants;
    let min = &vector_min(&v);
    let sizes_of = |list: &Value| -> Vec<u64> {
        (list.as_array().unwrap().iter())
            .map(|line| dec64(&line["size"]))
            .collect()
    };
    let mut checked = 0;
    for case in v["cases"].as_array().unwrap() {
        let price = dec(&case["price"]);
        let weights = sizes_of(&case["curators"]);
        let sizes = sizes_of(&case["report"]);
        let name = format!("P {price}, curators {weights:?}, report {sizes:?}");
        let got = split::split(c, min, &price, &weights, &sizes);
        assert_eq!(got.seller, dec(&case["s"]), "{name}: S");
        assert_eq!(got.network, dec(&case["n"]), "{name}: N");
        let to_curators: Vec<BigUint> = case["toCurators"].as_array().unwrap().iter().map(dec).collect();
        assert_eq!(got.curators, to_curators, "{name}: curators");
        assert_eq!(got.curators.iter().sum::<BigUint>(), dec(&case["c"]), "{name}: C paid");
        assert_eq!(got.seeders, dec(&case["t"]), "{name}: T");
        assert_eq!(got.lines.len(), sizes.len(), "{name}");
        // The Share messages of the run: (role, line, amount).
        let zero = BigUint::ZERO;
        let mut shares = vec![(0, 0, got.seller.clone())];
        shares.extend(
            (0u64..)
                .zip(&got.lines)
                .filter(|(_, part)| **part > zero)
                .map(|(line, part)| (1, line, part.clone())),
        );
        if got.rest > zero {
            shares.push((2, 0, got.rest.clone()));
        }
        shares.extend(
            (0u64..)
                .zip(&got.curators)
                .filter(|(_, part)| **part > zero)
                .map(|(line, part)| (u64::from(read::ROLE_CURATOR), line, part.clone())),
        );
        shares.sort();
        let mut seen: Vec<(u64, u64, BigUint)> = case["shares"]
            .as_array()
            .unwrap()
            .iter()
            .map(|sh| {
                (
                    sh["role"].as_u64().unwrap(),
                    sh["line"].as_u64().unwrap_or(0),
                    dec(&sh["amount"]),
                )
            })
            .collect();
        seen.sort();
        assert_eq!(shares, seen, "{name}");
        // Nothing is lost, and nothing goes to the Treasury: the parts add up
        // to the payment.
        let paid: BigUint = shares.iter().map(|(_, _, amount)| amount).sum();
        assert_eq!(paid, price, "{name}: sum");
        checked += 1;
    }
    assert!(checked >= 100, "{checked} cases");
    let at = |key: &str| dec(&v["thresholds"][key]);
    let one = BigUint::from(1u8);
    let split = |price: &BigUint, weights: &[u64], sizes: &[u64]| split::split(c, min, price, weights, sizes);
    // The first prices at which one full curator and each of four are paid;
    // one nanogram below, the seeders take their part.
    assert_eq!(at("oneCurator"), BigUint::from(133_334_000u64));
    assert_eq!(at("fourCurators"), BigUint::from(533_336_000u64));
    assert_eq!(&split(&at("oneCurator"), &[10_000], &[]).curators[0], min);
    let got = split(&(at("oneCurator") - &one), &[10_000], &[]);
    assert_eq!((got.curators[0].clone(), &got.seeders), (BigUint::ZERO, &got.network));
    let four = [10_000; 4];
    assert!(split(&at("fourCurators"), &four, &[]).curators.iter().all(|part| part == min));
    assert!(split(&(at("fourCurators") - &one), &four, &[]).curators.iter().all(|part| *part == BigUint::ZERO));
    // A light weight alone takes its part of the pool, the rest stays with the seeders.
    let got = split(&BigUint::from(10_000_000_000u64), &[1_000], &[]);
    assert_eq!(got.curators, [BigUint::from(75_000_000u64)]);
    assert_eq!(got.seeders, BigUint::from(1_425_000_000u64));
    // The first price at which the one line of a report is paid.
    assert_eq!(&split(&at("oneLine"), &[], &[1]).lines[0], min);
    let got = split(&(at("oneLine") - &one), &[], &[1]);
    assert_eq!((&got.lines[0], &got.rest), (&BigUint::ZERO, &got.seeders));
    // The first price at which the second line of a 3 : 1 report is paid; one
    // nanogram below, the contract gives its part to the seller.
    let p = at("secondLineOfThreeToOne");
    let got = split(&p, &[], &[3, 1]);
    assert_eq!(&got.lines[1], min);
    assert_eq!(got.rest, BigUint::ZERO);
    let got = split(&(&p - &one), &[], &[3, 1]);
    assert_eq!(got.lines[1], BigUint::ZERO);
    assert_eq!(got.rest, &got.seeders - &got.lines[0]);
    assert!(got.rest > BigUint::ZERO);
}

/// The client's choice of the curator lines: the heaviest first, at most
/// `MAX_CURATORS`, and none whose part is dust — so every named curator is paid.
#[test]
fn curator_lines_are_the_heaviest_without_dust() {
    let v = spec("vectors/ton/split.json");
    let c = &Family::embedded(Network::Testnet).constants;
    let min = &vector_min(&v);
    let ten = BigUint::from(10_000_000_000u64);
    // Six candidates for 10 GRAM: the four heaviest, in order of weight; equal
    // weights keep the order the client gave them.
    let chosen = split::curators(c, min, &ten, vec![(1u8, 500), (2, 10_000), (3, 3_200), (4, 10_000), (5, 1_000), (6, 800)]);
    assert_eq!(chosen, [(2, 10_000), (4, 10_000), (3, 3_200), (5, 1_000)]);
    let weights: Vec<u64> = chosen.iter().map(|(_, w)| *w).collect();
    assert!(split::split(c, min, &ten, &weights, &[]).curators.iter().all(|part| part >= min));
    // Weights are clamped to 1..=CURATOR_UNIT, as the record accepts them.
    assert_eq!(split::curators(c, min, &ten, vec![(1u8, 0), (2, 50_000)]), [(2, 10_000)]);
    // 0.3 GRAM: C = 0.0225, two full curators are paid 0.01125 each, a third would be dust.
    let small = BigUint::from(300_000_000u64);
    assert_eq!(split::curator_pool(c, &small), BigUint::from(22_500_000u64));
    let chosen = split::curators(c, min, &small, vec![(1u8, 10_000), (2, 10_000), (3, 10_000)]);
    assert_eq!(chosen, [(1, 10_000), (2, 10_000)]);
    // Below the threshold of one curator nobody is named: the seeders take the pool.
    let below = dec(&v["thresholds"]["oneCurator"]) - BigUint::from(1u8);
    assert!(split::curators(c, min, &below, vec![(1u8, 10_000)]).is_empty());
    assert!(split::curators::<u8>(c, min, &ten, Vec::new()).is_empty());
}

/// The client's choice of the report lines: the contract gives the part of a
/// dust line to the seller, so the client drops such lines beforehand and the
/// lines that stay share the whole `T`.
#[test]
fn report_lines_are_the_largest_without_dust() {
    let v = spec("vectors/ton/split.json");
    let c = &Family::embedded(Network::Testnet).constants;
    let min = &vector_min(&v);
    let paid = |price: &BigUint, weights: &[u64], lines: &[(u8, u64)]| {
        let sizes: Vec<u64> = lines.iter().map(|(_, size)| *size).collect();
        split::split(c, min, price, weights, &sizes)
    };
    // At the threshold of the vectors both lines of 3 : 1 stay; one nanogram
    // below, the second is dropped and the first takes the whole T.
    let p = dec(&v["thresholds"]["secondLineOfThreeToOne"]);
    let t = paid(&p, &[], &[]).seeders;
    let both = split::report(c, min, &t, vec![(2u8, 1u64), (1, 3)]);
    assert_eq!(both, [(1, 3), (2, 1)], "largest first");
    let below = &p - BigUint::from(1u8);
    let t = paid(&below, &[], &[]).seeders;
    let one = split::report(c, min, &t, vec![(2u8, 1u64), (1, 3)]);
    assert_eq!(one, [(1, 3)]);
    let got = paid(&below, &[], &one);
    assert_eq!((got.lines[0].clone(), got.rest), (t, BigUint::ZERO));

    // Two equal lines, each below the floor, of a T above it: one of them
    // stays and takes the whole T — the seeders' part is not lost. A 0.1 GRAM
    // payment with no curator: T = N = 0.015 GRAM.
    let price = BigUint::from(100_000_000u32);
    let t = paid(&price, &[], &[]).seeders;
    assert_eq!(t, BigUint::from(15_000_000u32));
    assert!(&t / 2u8 < *min && t >= *min);
    let lines = split::report(c, min, &t, vec![(2u8, 500u64), (1, 500)]);
    assert_eq!(lines, [(1, 500)], "the first by wallet of the equal ones");
    let got = paid(&price, &[], &lines);
    assert_eq!((got.lines[0].clone(), got.rest), (t, BigUint::ZERO));
    // A T below the floor pays nobody: no report, the seller takes it.
    let dust = min - 1u8;
    assert!(split::report(c, min, &dust, vec![(1u8, 500u64), (2, 500)]).is_empty());

    // Ten candidates for 10 GRAM with a light curator (weight 3 333: T = 1.25
    // GRAM): the eight largest, then dust goes one by one, each time counted anew.
    let price = BigUint::from(10_000_000_000u64);
    let t = paid(&price, &[3_333], &[]).seeders;
    assert_eq!(t, BigUint::from(1_250_025_000u64));
    let candidates: Vec<(u8, u64)> = vec![
        (1, 1000),
        (2, 900),
        (3, 800),
        (4, 0), // never a line: the contract refuses 0 bytes (429)
        (5, 12),
        (6, 11),
        (7, 10),
        (8, 9),
        (9, 8),
        (10, 7), // the ninth by size
        (11, 6),
    ];
    let lines = split::report(c, min, &t, candidates.clone());
    // 12 of 2723 is 0.0055 GRAM — dust; so are 11 and 10. Without them 9 of
    // 2709 is dust too … until only the three large lines stay.
    assert_eq!(lines, [(1, 1000), (2, 900), (3, 800)]);
    let got = paid(&price, &[3_333], &lines);
    assert!(got.lines.iter().all(|part| part >= min));
    assert!(got.rest < BigUint::from(lines.len()), "only the rounding");
    // Each drop is counted anew: a line that is dust among eight is paid
    // among fewer. Of T = 0.726 GRAM, 14 of the 1020 bytes of the first eight
    // is 0.00996 GRAM — dust; 14 of 1014 is 0.01002 once the lines of 1 are gone.
    let t726 = BigUint::from(726_000_000u64);
    let mut uneven: Vec<(u8, u64)> = (1..=7).map(|w| (w, 1)).collect();
    uneven.extend([(8, 14), (9, 1000)]);
    assert!(&t726 * 14u8 / 1020u16 < *min && &t726 * 14u8 / 1014u16 >= *min);
    assert_eq!(split::report(c, min, &t726, uneven), [(9, 1000), (8, 14)]);
    // Never more than MAX_SEEDERS lines; equal sizes in the order of the wallets.
    let even: Vec<(u8, u64)> = (1..=12).rev().map(|w| (w, 5)).collect();
    let lines = split::report(c, min, &t, even);
    assert_eq!(lines.len(), c.max_seeders);
    assert_eq!(lines[0], (1, 5));
    assert_eq!(lines[7], (8, 5));
    // Nothing to split: no report.
    assert!(split::report(c, min, &BigUint::ZERO, candidates).is_empty());
    assert!(split::report::<u8>(c, min, &t, Vec::new()).is_empty());
}

/// `Refs` cells the record refuses (`split.json`): the builder makes exactly
/// these cells, so the rules that keep a client from sending them are its own
/// (`split::report`, the payer never in the report).
#[test]
fn refused_refs_are_what_the_client_must_not_build() {
    let v = spec("vectors/ton/split.json");
    let c = &Family::embedded(Network::Testnet).constants;
    let mut codes = Vec::new();
    for case in v["refused"].as_array().unwrap() {
        let name = s(&case["case"]);
        let r = refs(&case["refs"]["fields"]);
        let cell = body::refs_cell(&r).unwrap();
        assert_eq!(cell_hash(&cell), s(&case["refs"]["hash"]), "{name}");
        let payer = addr(&case["payer"]);
        let code = case["exitCode"].as_u64().unwrap();
        // Why the record refuses it, by the client's own rules.
        let why = if (r.report.iter().chain(&r.curators)).any(|line| line.seeder == payer) {
            427
        } else if r.report.len() > c.max_seeders
            || r.report.iter().any(|line| line.size == 0)
            || r.curators.len() > c.max_curators
            || (r.curators.iter()).any(|line| line.size == 0 || line.size > c.curator_unit)
        {
            429
        } else {
            0
        };
        assert_eq!(why, code, "{name}");
        // `split::report` never returns such lines.
        let lines: Vec<_> = r
            .report
            .iter()
            .map(|l| (l.seeder.to_hex(), l.size))
            .collect();
        let chosen = split::report(c, &BigUint::ZERO, &BigUint::from(u64::MAX), lines);
        assert!(chosen.len() <= c.max_seeders && chosen.iter().all(|(_, size)| *size > 0));
        codes.push(code);
    }
    assert_eq!(codes, [429, 429, 427, 429, 429, 429, 427]);
}

#[test]
fn invoices_are_checked_like_the_game_sale() {
    let v = spec("vectors/ton/invoice.json");
    let f = Family::embedded(Network::Testnet);
    let now = v["now"].as_u64().unwrap() as u32;
    let key = uint(&v["testKey"]["publicKey"]);
    let sale = addr(&v["sale"]);
    let mut checked = 0;
    for p in v["paid"].as_array().unwrap() {
        let case = s(&p["case"]);
        let cell = cell_from_b64(s(&p["invoice"]["boc"])).unwrap();
        assert_eq!(cell_hash(&cell), s(&p["invoice"]["hash"]), "{case}");
        let signature = bytes(&p["signature"]);
        let payer = addr(&p["payer"]);
        let inv = invoice::check(&cell, &signature, &sale, &key, &payer, now).unwrap();
        assert_invoice(&inv, &p["invoice"]["fields"], case);
        let query_id = dec64(&p["queryId"]);
        let receipt_key = inv.key(query_id).unwrap();
        assert_eq!(hex(&receipt_key), s(&p["key"]), "{case}: key");
        if !p["keyCell"].is_null() {
            assert_eq!(
                s(&p["keyCell"]["hash"]),
                s(&p["key"]),
                "{case}: key = hash{{item, queryId}}"
            );
        }
        assert_eq!(
            raw(&f.receipt(&sale, &payer, &receipt_key).unwrap()),
            s(&p["receipt"]),
            "{case}"
        );
        let what = What::ByInvoice {
            signature,
            invoice: cell,
        };
        let purchase = body::purchase(query_id, &what, &Refs::default()).unwrap();
        assert_eq!(
            cell_hash(&purchase),
            s(&p["purchase"]["hash"]),
            "{case}: Purchase"
        );
        checked += 1;
    }
    for r in v["refused"].as_array().unwrap() {
        let case = s(&r["case"]);
        let record = s(&r["record"]);
        // The test record of `invoicesOff` was registered with invoiceKey 0.
        let record_key = if record == "invoicesOff" {
            BigUint::ZERO
        } else {
            key.clone()
        };
        let cell = cell_from_b64(s(&r["invoice"]["boc"])).unwrap();
        let got = invoice::check(
            &cell,
            &bytes(&r["signature"]),
            &addr(&v[record]),
            &record_key,
            &addr(&r["payer"]),
            now,
        );
        let code = r["exitCode"].as_u64().unwrap() as u16;
        assert_eq!(got.unwrap_err(), Refused::Exit(code), "{case}");
        checked += 1;
    }
    assert_eq!(checked, 10);
}

/// The client's own rule (§3.3): a title over 64 bytes of UTF-8 is refused.
#[test]
fn an_invoice_title_over_64_bytes_is_malformed() {
    let sale = Family::embedded(Network::Testnet).game_sale(1).unwrap();
    let with_title = |title: &str| {
        let meta = CellBuilder::new()
            .store_slice(title.as_bytes())
            .unwrap()
            .build()
            .unwrap();
        let mut b = CellBuilder::new();
        b.store_u32(32, body::ops().invoice).unwrap();
        b.store_address(&sale).unwrap();
        b.store_uint(256, &BigUint::from(1u8)).unwrap();
        b.store_coins(&BigUint::from(1u8)).unwrap();
        b.store_address(&TonAddress::NULL).unwrap();
        b.store_u32(32, 1).unwrap();
        b.store_bit(false).unwrap();
        b.store_ref_cell_optional(Some(&std::sync::Arc::new(meta)))
            .unwrap();
        std::sync::Arc::new(b.build().unwrap())
    };
    let ok = "Ж".repeat(32);
    assert_eq!(
        invoice::parse(&with_title(&ok)).unwrap().title.as_deref(),
        Some(ok.as_str())
    );
    assert!(invoice::parse(&with_title(&format!("{ok}!"))).is_err());
}

/// The prices of the config the vectors of `fees.json` were run with.
fn vector_prices(fees: &Value) -> Prices {
    let c = &fees["config"];
    Prices {
        flat_gas_limit: dec64(&c["gas"]["flatLimit"]),
        flat_gas_price: dec64(&c["gas"]["flatGasPrice"]),
        gas_price: dec64(&c["gas"]["gasPrice"]),
        lump_price: dec64(&c["msg"]["lumpPrice"]),
        bit_price: dec64(&c["msg"]["bitPrice"]),
        cell_price: dec64(&c["msg"]["cellPrice"]),
        bit_price_ps: dec64(&c["storage"]["bitPricePs"]),
        cell_price_ps: dec64(&c["storage"]["cellPricePs"]),
        storage: Vec::new(),
    }
}

/// `fees.json`: the budgets of the family description priced by a config,
/// the smallest payout, and the least value each contract accepts (one
/// nanogram less is 408). The payment window sends exactly this value;
/// unused gas comes back.
#[test]
fn budgets_are_priced_like_the_contracts() {
    let v = spec("vectors/ton/fees.json");
    let prices = vector_prices(&v);
    for network in [Network::Testnet, Network::Mainnet] {
        let family = Family::embedded(network);
        let b = &family.budgets;
        let mut names = Vec::new();
        for case in v["budgets"].as_array().unwrap() {
            let unit = |k: &str| case[k].as_u64().unwrap();
            let budget = Budget {
                gas: unit("gas"),
                messages: unit("messages"),
                bits: unit("bits"),
                cells: unit("cells"),
            };
            let ours = match s(&case["name"]) {
                "purchase" => &b.purchase,
                "register" => &b.register,
                "vote" => &b.vote,
                "buyVip" => &family.vip.buy_budget,
                "updatePlan" => &family.vip.update_budget,
                "distributeVip" => &family.vip.distribute_budget,
                "rate" => &family.usd_rate.rate_budget,
                other => panic!("unknown budget {other}"),
            };
            assert_eq!(ours, &budget, "the family description holds the budget");
            // `vote`: each of its steps priced on its own (`formula`).
            let fee = match s(&case["name"]) {
                "vote" => {
                    let formula = "messages × (gasFee(gas) + lumpPrice + fwd(bits, cells))";
                    assert_eq!(s(&case["formula"]), formula);
                    fees::vote_budget(family, &prices)
                }
                _ => {
                    assert!(case.get("formula").is_none(), "{}", case["name"]);
                    prices.budget(ours)
                }
            };
            assert_eq!(fee, dec(&case["fee"]), "{}", case["name"]);
            names.push(s(&case["name"]));
        }
        assert_eq!(
            names,
            [
                "purchase",
                "register",
                "vote",
                "buyVip",
                "updatePlan",
                "distributeVip",
                "rate"
            ]
        );
        // The request to each source: twice what it demands and the gas of
        // `spareGas`; rateFees() is the three and the budget of UsdRate, the
        // least value of a Quote (408 below).
        let queries = v["sourceQueries"].as_array().unwrap();
        let formats = ["dedust-v2", "stonfi-v2", "tonco-v2"];
        assert_eq!(queries.len(), 3);
        assert_eq!(v["spareGas"].as_u64(), Some(family.usd_rate.spare_gas));
        for (slot, q) in queries.iter().enumerate() {
            assert_eq!(s(&q["format"]), formats[slot]);
            let ours = &family.usd_rate.source_budgets[slot];
            let unit = |k: &str| q[k].as_u64().unwrap();
            let units = (ours.gas, ours.messages, ours.bits, ours.cells);
            let theirs = (unit("gas"), unit("messages"), unit("bits"), unit("cells"));
            assert_eq!(units, theirs, "{}", formats[slot]);
            assert_eq!(prices.budget(ours), dec(&q["demand"]));
            assert_eq!(fees::query_value(family, &prices, slot), dec(&q["value"]));
        }
        assert_eq!(fees::rate_fees(family, &prices), dec(&v["rateFees"]));
        let m = &v["minPayout"];
        assert_eq!(
            m["forwards"].as_u64(),
            Some(family.constants.min_payout_forwards)
        );
        assert_eq!(dec64(&m["lumpPrice"]), prices.lump_price);
        assert_eq!(prices.min_payout(&family.constants), dec(&m["value"]));
        // vipMin() = VIP_MIN_PAYOUTS × minPayout().
        let vip = &v["vipMin"];
        assert_eq!(vip["payouts"].as_u64(), Some(family.vip.min_payouts));
        assert_eq!(prices.vip_min(family), dec(&vip["value"]));
        // The reserve rule (§3.9): the largest state of each contract with
        // money of its own and its rent for RENT_YEARS under this config.
        let rent = &family.rent;
        let ahead = &v["rentAhead"];
        for (name, state) in [
            ("storeRoot", &rent.store_root),
            ("record", &rent.record),
            ("board", &rent.board),
        ] {
            let st = &ahead[name];
            assert_eq!(
                (st["bits"].as_u64(), st["cells"].as_u64(), st["seconds"].as_u64()),
                (Some(state.bits), Some(state.cells), Some(rent.seconds)),
                "the family description holds the largest state of {name}"
            );
            assert_eq!(fees::rent_ahead(family, &prices, state), dec(&st["value"]), "{name}");
        }
        let (root_ahead, record_ahead) = (
            fees::rent_ahead(family, &prices, &rent.store_root),
            fees::rent_ahead(family, &prices, &rent.record),
        );
        // The bound of the body of a Quote and the forwarding of a body that
        // size (`quoteUnits`).
        let quote = &family.usd_rate.quote;
        let q = &v["quote"];
        assert_eq!(
            (q["bits"].as_u64(), q["cells"].as_u64()),
            (Some(quote.bits), Some(quote.cells))
        );
        assert_eq!(
            BigUint::from(prices.lump_price) + prices.forward_fee(quote.bits, quote.cells),
            dec(&q["fee"])
        );
        // The minimums of the vectors are those of a contract that lacks
        // nothing of its keep; the client attaches the whole rent ahead on
        // top, and what is not lacked comes back.
        let minimums = v["minimums"].as_array().unwrap();
        assert_eq!(minimums.len(), 6);
        // A record of either network keeps the rent ahead of a record (more
        // than its deposit 0); the register minimum of the vectors is that.
        let keeps = fees::record_keeps(family, &prices);
        assert_eq!(keeps, record_ahead);
        if network == Network::Testnet {
            assert_eq!(
                &keeps + prices.budget(&b.register),
                dec(&minimums[0]["minimum"])
            );
        }
        assert_eq!(
            fees::register_value(family, &prices, &BigUint::ZERO),
            &keeps + prices.budget(&b.register) + &root_ahead
        );
        // The license as any receipt: the amount and the purchase budget,
        // and the rent ahead of the record on top.
        for (case, amount) in [(1, 10_000_000_000u64), (2, 2_000_000_000)] {
            let value = PurchaseValue::new(family, &prices, &BigUint::from(amount), &BigUint::ZERO);
            assert_eq!(value.least(), dec(&minimums[case]["minimum"]));
            assert_eq!(value.rent, record_ahead);
            assert_eq!(value.total(), value.least() + &record_ahead);
        }
        assert_eq!(
            fees::vote_budget(family, &prices),
            dec(&minimums[3]["minimum"])
        );
        // A new VipPass owes nothing (50 % escrow with vipKey).
        assert_eq!(
            fees::buy_vip_value(
                family,
                &prices,
                &prices.vip_min(family),
                5_000,
                true,
                &BigUint::ZERO
            ),
            dec(&minimums[4]["minimum"])
        );
        assert_eq!(
            fees::rate_fees(family, &prices),
            dec(&minimums[5]["minimum"])
        );
        // `minValues` of the Board vector: the budgets of Propose and
        // SetNodes under this config (the rateFees of a Quote is above) and
        // the rent ahead of a full Board.
        if network == Network::Testnet {
            let (board, vector) = (&family.board, spec("vectors/ton/board.json"));
            let min = &vector["minValues"];
            assert_eq!(prices.budget(&board.propose_budget), dec(&min["propose"]));
            assert_eq!(prices.budget(&board.nodes_budget), dec(&min["nodes"]));
            assert_eq!(
                fees::rent_ahead(family, &prices, &rent.board),
                dec(&min["rentAhead"])
            );
        }
    }
    // The flat part: up to the flat limit gas costs the flat price.
    assert_eq!(prices.gas_fee(100), BigUint::from(6667u32));
    assert_eq!(prices.gas_fee(101), BigUint::from(6667u32 + 67));
}

/// The embedded mainnet description names the real Treasury owner (17.11):
/// it is ready, and its owner is not the testnet one. The same description
/// marked provisional is still refused.
#[test]
fn mainnet_provisional_treasury_owner_is_refused_in_production() {
    assert!(Family::embedded(Network::Testnet)
        .ensure_production_ready()
        .is_ok());
    let embedded = Family::embedded(Network::Mainnet);
    assert!(!embedded.treasury_owner_provisional);
    assert!(embedded.ensure_production_ready().is_ok());
    let mut mainnet = spec("families/dodged-open-1/mainnet.json");
    let testnet = spec("families/dodged-open-1/testnet.json");
    assert_ne!(mainnet.get("treasuryOwnerProvisional"), Some(&Value::Bool(true)));
    assert_ne!(mainnet["treasuryOwner"], testnet["treasuryOwner"]);
    assert_ne!(mainnet["treasury"], testnet["treasury"]);
    mainnet["treasuryOwnerProvisional"] = Value::Bool(true);
    let provisional = Family::from_json(Network::Mainnet, &mainnet.to_string()).unwrap();
    assert!(provisional.ensure_production_ready().is_err());
    assert_eq!(provisional.store_root, embedded.store_root);
}

/// The network id is that of the network, not of the file: a testnet
/// description whose StoreRoot follows from the mainnet id is refused, and
/// `networkId` of the file decides nothing.
#[test]
fn the_network_id_comes_from_the_network() {
    let testnet = Family::embedded(Network::Testnet);
    assert_eq!(testnet.network_id, Network::Testnet.id());
    assert_eq!(Family::embedded(Network::Mainnet).network_id, Network::Mainnet.id());
    let data = address::root_data(
        Network::Mainnet.id(),
        &testnet.treasury,
        &testnet.register_deposit,
        &testnet.codes,
    )
    .unwrap();
    let foreign = TonAddress::derive(0, testnet.codes.store_root.clone(), data).unwrap();
    let mut file = spec("families/dodged-open-1/testnet.json");
    file["networkId"] = Value::from(Network::Mainnet.id());
    let parsed = Family::from_json(Network::Testnet, &file.to_string()).unwrap();
    assert_eq!(parsed.network_id, Network::Testnet.id());
    file["storeRoot"] = Value::from(raw(&foreign));
    let error = Family::from_json(Network::Testnet, &file.to_string()).err().unwrap();
    assert!(error.to_string().starts_with("storeRoot of the description"), "{error:#}");
}

/// Every budget of the description is `{gas, messages, bits, cells}` and none
/// has a default: a description without the Board's budgets, or with a budget
/// of another shape, is refused.
#[test]
fn a_description_without_a_budget_is_refused() {
    let file = spec("families/dodged-open-1/testnet.json");
    assert!(Family::from_json(Network::Testnet, &file.to_string()).is_ok());
    let refused = |edit: &dyn Fn(&mut Value)| {
        let mut f = file.clone();
        edit(&mut f);
        Family::from_json(Network::Testnet, &f.to_string()).is_err()
    };
    assert!(refused(&|f| {
        f["board"].as_object_mut().unwrap().remove("budgets");
    }));
    assert!(refused(&|f| {
        let b = f["board"]["budgets"]["propose"].as_object_mut().unwrap();
        let bits = b.remove("bits").unwrap();
        b.insert("forwardBits".into(), bits);
    }));
    assert!(refused(&|f| {
        f["usdRate"]["budgets"]["rate"].as_object_mut().unwrap().remove("cells");
    }));
    assert!(refused(&|f| {
        f["budgets"].as_object_mut().unwrap().remove("vote");
    }));
    // The reserve rule and the bound of a Quote have no default either.
    assert!(refused(&|f| {
        f.as_object_mut().unwrap().remove("rent");
    }));
    assert!(refused(&|f| {
        f["rent"]["states"].as_object_mut().unwrap().remove("board");
    }));
    assert!(refused(&|f| {
        f["rent"]["seconds"] = Value::from(86_400);
    }));
    assert!(refused(&|f| {
        f["usdRate"].as_object_mut().unwrap().remove("quote");
    }));
    // Companion VipPass section, its budgets and constants have no defaults either.
    assert!(refused(&|f| {
        f.as_object_mut().unwrap().remove("vip");
    }));
    assert!(refused(&|f| {
        f["vip"]["budgets"].as_object_mut().unwrap().remove("buy");
    }));
    assert!(refused(&|f| {
        f["vip"]["budgets"].as_object_mut().unwrap().remove("distribute");
    }));
    assert!(refused(&|f| {
        f["vip"].as_object_mut().unwrap().remove("constants");
    }));
}

/// The body of the longest `Quote` of an honest client — a `Purchase` by
/// invoice with the longest numbers, a payer and a title of 64 bytes, 4
/// curators and 8 lines of the report (`contracts/tests/helpers.mjs`,
/// `longestPurchase`) — is exactly the bound of UsdRate (`usdRate.quote`)
/// by its own size, as `calculateSize` counts it: its distinct cells and
/// their bits, without the cell of the Quote. It is built.
#[test]
fn the_longest_honest_quote_is_the_bound() {
    let family = Family::embedded(Network::Testnet);
    let prices = vector_prices(&spec("vectors/ton/fees.json"));
    let addr = |n: u8| TonAddress::new(0, tonlib_core::TonHash::from([n; 32]));
    let meta = CellBuilder::new()
        .store_slice("я".repeat(32).as_bytes())
        .unwrap()
        .build()
        .unwrap();
    let mut b = CellBuilder::new();
    b.store_u32(32, body::ops().invoice).unwrap();
    b.store_address(&addr(1)).unwrap();
    b.store_uint(256, &((BigUint::from(1u8) << 256u32) - 1u8)).unwrap();
    b.store_coins(&((BigUint::from(1u8) << 120u32) - 1u8)).unwrap();
    b.store_address(&addr(2)).unwrap();
    b.store_u32(32, u32::MAX).unwrap();
    b.store_bit(true).unwrap();
    b.store_ref_cell_optional(Some(&std::sync::Arc::new(meta)))
        .unwrap();
    let invoice = std::sync::Arc::new(b.build().unwrap());
    let line = |n: u8, size: u64| Delivery {
        seeder: addr(n),
        size,
    };
    let refs = Refs {
        curators: (0..4).map(|i| line(10 + i, 10_000)).collect(),
        report: (0..8).map(|i| line(30 + i, u64::MAX)).collect(),
    };
    let what = What::ByInvoice {
        signature: [0x5a; 64],
        invoice,
    };
    let purchase = body::purchase(u64::MAX, &what, &refs).unwrap();
    let quote = usd_rate::quote(&addr(3), &purchase).unwrap();
    let mut seen = std::collections::HashSet::new();
    let (mut bits, mut cells) = (0u64, 0u64);
    let mut stack = vec![&quote.references()[0]];
    while let Some(cell) = stack.pop() {
        if seen.insert(cell.cell_hash()) {
            bits += cell.bit_len() as u64;
            cells += 1;
            stack.extend(cell.references());
        }
    }
    let bound = &family.usd_rate.quote;
    assert_eq!((bits, cells), (bound.bits, bound.cells));
    assert!(fees::quote_fees(family, &prices, &quote, &BigUint::ZERO).is_ok());
}

/// `bounces.json`: what comes back to the payer. A purchase returns its
/// change once, all of it at the end of the chain (`Excess` from the
/// Receipt); a repeated payment one `Refund` from the Receipt, a refused
/// `Grant` one `Refund` from the record; a bounced `Rate` returns the vote's
/// value and the license may vote again.
#[test]
fn change_comes_back_to_the_payer_once() {
    let v = spec("vectors/ton/bounces.json");
    let scenarios = v["scenarios"].as_array().unwrap();
    let to_buyer = |name: &str| -> Vec<(&str, &str)> {
        let scenario = scenarios
            .iter()
            .find(|sc| s(&sc["name"]).starts_with(name))
            .unwrap_or_else(|| panic!("no scenario {name}"));
        assert_eq!(scenario["keptInFamily"], "0", "{name}");
        scenario["deliveries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["to"] == "buyer")
            .map(|d| (s(&d["op"]), s(&d["amount"])))
            .collect()
    };
    let rest = ("Excess", "rest");
    assert_eq!(
        to_buyer("Payouts are non-bounceable"),
        [rest],
        "a purchase that went through"
    );
    assert_eq!(to_buyer("Receipt already paid"), [("Refund", "rest")]);
    assert_eq!(to_buyer("Grant bounced"), [("Refund", "rest")]);
    assert_eq!(to_buyer("Rate bounced"), [rest]);
    // No run returns an overpayment of its own: the change is one message.
    for scenario in scenarios {
        for d in scenario["deliveries"].as_array().unwrap() {
            assert_ne!(d["amount"], "overpaid", "{}", scenario["name"]);
        }
    }
    // A purchase that went through: of 11 GRAM attached to a 10 GRAM
    // license the buyer gets back the overpayment and what the budget did
    // not spend, at most the whole budget more.
    let family = Family::embedded(Network::Testnet);
    let prices = vector_prices(&spec("vectors/ton/fees.json"));
    let value = PurchaseValue::new(
        family,
        &prices,
        &BigUint::from(10_000_000_000u64),
        &BigUint::ZERO,
    );
    let surplus = BigUint::from(11_000_000_000u64) - value.least();
    let went = scenarios
        .iter()
        .find(|sc| s(&sc["name"]).starts_with("Payouts are non-bounceable"))
        .unwrap();
    let change = went["deliveries"].as_array().unwrap().iter().find(|d| d["to"] == "buyer");
    let came = dec(&change.unwrap()["value"]);
    assert!(came >= surplus && &came - &surplus < value.gas, "{came}");
}

#[test]
fn registry_codes_are_the_abi_and_not_4_1() {
    let registry = spec("registry.json");
    let reserved: Vec<&str> = registry["tonReserved41"]["codes"]
        .as_object()
        .unwrap()
        .values()
        .map(s)
        .collect();
    let abis: Vec<Value> = ["StoreRoot", "GameSale", "Receipt", "Treasury", "VipPass"]
        .iter()
        .map(|c| spec(&format!("families/dodged-open-1/abi/{c}.json")))
        .collect();
    let prefix = |name: &str| {
        abis.iter()
            .flat_map(|abi| abi["declarations"].as_array().unwrap())
            .find(|d| d["kind"] == "struct" && d["name"] == name)
            .map(|d| {
                (
                    d["prefix"]["prefix_num"].as_u64().unwrap(),
                    d["prefix"]["prefix_len"].as_u64().unwrap(),
                )
            })
            .unwrap_or_else(|| panic!("{name} not in the ABI"))
    };
    let ops = body::ops();
    let messages = [
        ("Register", ops.register),
        ("Purchase", ops.purchase),
        ("Publish", ops.publish),
        ("SetPrice", ops.set_price),
        ("SetPayout", ops.set_payout),
        ("Guard", ops.guard),
        ("ProveReceipt", ops.prove_receipt),
        ("Vote", ops.vote),
        ("BuyVip", ops.buy_vip),
        ("UpdatePlan", ops.update_plan),
        ("Distribute", ops.distribute_vip),
    ];
    for (name, code) in messages.into_iter().chain([("Invoice", ops.invoice)]) {
        assert_eq!(prefix(name), (u64::from(code), 32), "{name}");
        assert!(
            !reserved.contains(&format!("0x{code:08x}").as_str()),
            "{name} is a 4.1 code"
        );
    }
    assert!(messages.iter().all(|(_, code)| code >> 16 == 0x4751));
    assert_eq!(
        ops.invoice >> 16,
        0x4750,
        "the one open-1 value in 0x4750xxxx"
    );
    assert_eq!(prefix("Access"), (u64::from(ops.access), 2));
    assert_eq!(prefix("ByInvoice"), (u64::from(ops.by_invoice), 2));
}

/// `usd-rate.json`: the rule of a price in dollars as the contracts run it
/// (`toGram`; the address of UsdRate is in `addresses.json`), the bodies a client builds (`Quote`,
/// `Flush`) and the data of UsdRate with its waiting requests. The votes
/// (`rateOfVotes`, `votes`) only UsdRate counts: export-family checks them
/// against its runs, the client has no copy of them.
#[test]
fn prices_in_dollars_are_turned_into_gram_like_the_contracts() {
    let v = spec("vectors/ton/usd-rate.json");
    let f = Family::embedded(Network::Testnet);
    assert_eq!(dec64(&v["usdUnit"]), usd_rate::USD_UNIT);
    assert_eq!(v["pendingTtl"].as_u64(), Some(u64::from(f.usd_rate.pending_ttl)));
    assert_eq!(v["earlyTtl"].as_u64(), Some(u64::from(f.usd_rate.early_ttl)));
    assert_eq!(v["agreeBps"].as_u64(), Some(f.usd_rate.agree_bps));
    assert_eq!(dec(&v["minDepth"]), f.usd_rate.min_depth);

    let cases = v["usdToGram"].as_array().unwrap();
    for c in cases {
        let got = usd_rate::usd_to_gram(&dec(&c["priceUsd"]), &dec(&c["priceGram"]), &dec(&c["rate"]));
        assert_eq!(got, dec(&c["result"]), "{}", c["case"]);
    }
    assert_eq!(cases.len(), 11);

    // The rule of the votes: the client asks it only for when `Flush` may
    // close a request.
    let votes = v["rateOfVotes"].as_array().unwrap();
    for c in votes {
        let [a, b, d] = [0, 1, 2].map(|i| dec64(&c["votes"][i]));
        let rate = usd_rate::rate_of_votes(a, b, d, f.usd_rate.agree_bps);
        assert_eq!(rate, dec64(&c["rate"]), "{}", c["case"]);
    }
    assert!(!votes.is_empty());

    let ops = body::ops();
    let mut built = 0;
    for m in v["messages"].as_array().unwrap() {
        let (name, fl) = (s(&m["name"]), &m["fields"]);
        // `RateNonce` is a cell without an opcode.
        let op = (m["op"].as_str()).map(|op| u32::from_str_radix(op.trim_start_matches("0x"), 16).unwrap());
        let cell = match name {
            "Quote" => {
                assert_eq!(op, Some(ops.quote));
                let body = cell_from_b64(s(&m["boc"])).unwrap().reference(0).unwrap().clone();
                assert_eq!(cell_hash(&body), s(&fl["body"]["hash"]));
                usd_rate::quote(&addr(&fl["target"]), &body).unwrap()
            }
            "Flush" => {
                assert_eq!(op, Some(ops.flush));
                usd_rate::flush(dec64(&fl["id"])).unwrap()
            }
            "Priced" => {
                assert_eq!(op, Some(ops.priced));
                continue;
            }
            // Sent by UsdRate, a source or (in testnet) anybody to a mock.
            _ => continue,
        };
        assert_eq!(cell_hash(&cell), s(&m["hash"]), "{name}");
        assert_eq!(cell.bit_len() as u64, m["bits"].as_u64().unwrap(), "{name}");
        built += 1;
    }
    assert_eq!(built, 2);
    let flushed = &v["flows"]["flushed"];
    let flush = v["messages"].as_array().unwrap().iter().find(|m| m["name"] == "Flush").unwrap();
    assert_eq!(s(&flushed["body"]["hash"]), s(&flush["hash"]));
    let flushed_id = dec64(&flush["fields"]["id"]);

    let (mut states, mut waiting, mut flushes) = (0, 0, 0);
    for st in v["states"].as_array().unwrap() {
        let (case, fl) = (s(&st["case"]), &st["fields"]);
        let data = cell_from_b64(s(&st["data"]["boc"])).unwrap();
        assert_eq!(cell_hash(&data), s(&st["data"]["hash"]), "{case}");
        let r = usd_rate::parse_usd_rate(&data).unwrap();
        let sources = ["dedust", "ston", "tonco"].map(|k| s(&fl["sources"][k]));
        assert_eq!(r.sources.iter().map(raw).collect::<Vec<_>>(), sources, "{case}");
        assert_eq!(r.min_depth, dec(&fl["minDepth"]), "{case}");
        assert_eq!(r.asked, dec64(&fl["asked"]), "{case}");
        assert_eq!(u64::from(r.waiting), fl["waiting"].as_u64().unwrap(), "{case}");
        assert_eq!(r.last_rate, dec(&fl["lastRate"]), "{case}");
        assert_eq!(u64::from(r.last_at), fl["lastAt"].as_u64().unwrap(), "{case}");
        let theirs = fl["pending"].as_array().unwrap();
        assert_eq!(r.pending.len(), theirs.len(), "{case}");
        for (mine, t) in r.pending.iter().zip(theirs) {
            let p = &t["value"];
            assert_eq!(mine.id, dec64(&t["key"]), "{case}");
            assert_eq!(raw(&mine.payer), s(&p["payer"]), "{case}");
            assert_eq!(raw(&mine.target), s(&p["target"]), "{case}");
            assert_eq!(mine.value, dec(&p["value"]), "{case}");
            assert_eq!(u64::from(mine.at), p["at"].as_u64().unwrap(), "{case}");
            assert_eq!(u64::from(mine.nonce), p["nonce"].as_u64().unwrap(), "{case}");
            assert_eq!(u64::from(mine.got), p["got"].as_u64().unwrap(), "{case}");
            let votes = ["v0", "v1", "v2"].map(|k| dec64(&p[k]));
            assert_eq!(mine.votes, votes, "{case}");
            assert_eq!(cell_hash(&mine.body), s(&p["body"]["hash"]), "{case}");
            // Flush closes it from `at + EARLY_TTL` on when its votes give a
            // rate, else from `at + PENDING_TTL`, not a second earlier.
            let rate = &f.usd_rate;
            let [a, b, d] = mine.votes;
            let early = usd_rate::rate_of_votes(a, b, d, rate.agree_bps) > 0;
            let ttl = if early { rate.early_ttl } else { rate.pending_ttl };
            let closes = |at: u32| r.flushable(rate, at).any(|q| q.id == mine.id);
            assert!(!closes(mine.at + ttl - 1) && closes(mine.at + ttl), "{case}");
            if mine.id == flushed_id {
                flushes += 1;
            }
            waiting += 1;
        }
        // The data of the one as deployed is its initial data.
        if r.asked == 0 && s(&st["address"]) == raw(&f.usd_rate.address) {
            let rate = &f.usd_rate;
            let initial = usd_rate::initial_data(&rate.sources, &rate.min_depth);
            assert_eq!(initial.unwrap(), data, "{case}");
        }
        states += 1;
    }
    assert_eq!((states, waiting, flushes), (4, 55, 1));
}
