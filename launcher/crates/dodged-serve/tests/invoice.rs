//! An invoice signed here is what the contract's vectors hold
//! (`spec/vectors/ton/invoice.json`), passes the launcher's check
//! (`dodged_ton::invoice::check`), and its receipt key is the protocol's
//! (`spec/vectors/sdk/receipt-key.json`).

use dodged_serve::{load_or_create_key, sign_invoice, Error, GameKey, Invoice, SigningKey};
use dodged_ton::invoice::{check, Refused};
use num_bigint::BigUint;
use serde_json::Value;
use tonlib_core::TonAddress;

fn unhex<const N: usize>(text: &str) -> [u8; N] {
    let bytes: Vec<u8> = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect();
    bytes.try_into().unwrap()
}

/// `"0:<64 hex>"` → the account id.
fn account(value: &Value) -> [u8; 32] {
    unhex(value.as_str().unwrap().strip_prefix("0:").unwrap())
}

fn vectors(path: &str) -> Value {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../spec/vectors/");
    serde_json::from_slice(&std::fs::read(format!("{root}{path}")).unwrap()).unwrap()
}

#[test]
fn a_signed_invoice_is_the_contracts_vector_and_passes_the_launchers_check() {
    let v = vectors("ton/invoice.json");
    // The public test key of the vectors.
    let key = SigningKey::from_bytes(&unhex(v["testKey"]["seed"].as_str().unwrap()));
    let invoice_key = BigUint::from_bytes_be(&key.verifying_key().to_bytes());
    let game = GameKey(account(&v["sale"]));
    let sale = TonAddress::from_hex_str(v["sale"].as_str().unwrap()).unwrap();
    let now = v["now"].as_u64().unwrap() as u32;
    let paid = v["paid"].as_array().unwrap();
    assert_eq!(paid.len(), 2, "a one-time and a repeatable invoice");
    for case in paid {
        let name = case["case"].as_str().unwrap();
        let f = &case["invoice"]["fields"];
        let invoice = Invoice {
            item: unhex(f["item"].as_str().unwrap()),
            amount: f["amount"].as_str().unwrap().parse().unwrap(),
            title: f["meta"]["title"].as_str().unwrap_or_default().to_owned(),
            payer: (!f["payer"].is_null()).then(|| account(&f["payer"])),
            valid_until: f["validUntil"].as_u64().unwrap() as u32,
            repeatable: f["repeatable"].as_bool().unwrap(),
        };
        let signed = sign_invoice(&key, &game, &invoice).unwrap();
        // The same cell and — Ed25519 is deterministic — the same signature.
        let cell = dodged_ton::untrusted_cell(&signed.boc).unwrap();
        assert_eq!(
            cell.cell_hash().as_slice(),
            unhex::<32>(case["invoice"]["hash"].as_str().unwrap()),
            "{name}"
        );
        assert_eq!(
            signed.signature,
            unhex::<64>(case["signature"].as_str().unwrap()),
            "{name}"
        );
        // What the launcher does in `pay_invoice` before the payment window.
        let payer = TonAddress::from_hex_str(case["payer"].as_str().unwrap()).unwrap();
        let checked = check(&cell, &signed.signature, &sale, &invoice_key, &payer, now).unwrap();
        assert_eq!(checked.title.clone().unwrap_or_default(), invoice.title);
        // The receipt the payment created, by the server's own formula.
        let nonce: u64 = case["queryId"].as_str().unwrap().parse().unwrap();
        let receipt_key = invoice.receipt_key(nonce);
        assert_eq!(receipt_key, unhex::<32>(case["key"].as_str().unwrap()));
        assert_eq!(
            BigUint::from_bytes_be(&receipt_key),
            checked.key(nonce).unwrap()
        );
        // Another payer, a later time, another record, another key.
        let other = TonAddress::from_hex_str(&format!("0:{}", "55".repeat(32))).unwrap();
        let refused =
            |sale, key, payer, now| check(&cell, &signed.signature, sale, key, payer, now);
        if invoice.payer.is_some() {
            assert_eq!(
                refused(&sale, &invoice_key, &other, now),
                Err(Refused::Exit(425))
            );
        }
        assert_eq!(
            refused(&sale, &invoice_key, &payer, invoice.valid_until + 1),
            Err(Refused::Exit(421))
        );
        assert_eq!(
            refused(&other, &invoice_key, &payer, now),
            Err(Refused::Exit(420))
        );
        assert_eq!(
            refused(&sale, &BigUint::from(7u8), &payer, now),
            Err(Refused::Exit(419))
        );
    }
}

#[test]
fn the_receipt_key_is_the_protocols() {
    let v = vectors("sdk/receipt-key.json");
    let cases = v["cases"].as_array().unwrap();
    assert!(cases.len() >= 4);
    for case in cases {
        let mut invoice = Invoice {
            item: unhex(case["item"].as_str().unwrap()),
            amount: 1,
            title: String::new(),
            payer: None,
            valid_until: u32::MAX,
            repeatable: true,
        };
        let nonce: u64 = case["nonce"].as_str().unwrap().parse().unwrap();
        let expected: [u8; 32] = unhex(case["receiptKey"].as_str().unwrap());
        assert_eq!(invoice.receipt_key(nonce), expected);
        assert_eq!(dodged_serve::receipt_key(&invoice.item, nonce), expected);
        // A one-time invoice: the key is the item, whatever the nonce.
        invoice.repeatable = false;
        assert_eq!(invoice.receipt_key(nonce), invoice.item);
    }
}

#[test]
fn what_the_contract_refuses_is_not_signed() {
    let dir = tempfile::tempdir().unwrap();
    let key = load_or_create_key(&dir.path().join("invoice.key")).unwrap();
    let game = GameKey([0x50; 32]);
    let good = Invoice {
        item: [1; 32],
        amount: 1,
        title: "Ж".repeat(32),
        payer: None,
        valid_until: u32::MAX,
        repeatable: true,
    };
    sign_invoice(&key, &game, &good).unwrap();
    let refused = |change: fn(&mut Invoice)| {
        let mut invoice = good.clone();
        change(&mut invoice);
        sign_invoice(&key, &game, &invoice).unwrap_err()
    };
    assert!(matches!(refused(|i| i.item = [0; 32]), Error::ItemZero));
    assert!(matches!(refused(|i| i.amount = 0), Error::AmountZero));
    assert!(matches!(refused(|i| i.title.push('!')), Error::BadTitle));
    assert!(matches!(
        refused(|i| i.title = "two\nlines".into()),
        Error::BadTitle
    ));
}
