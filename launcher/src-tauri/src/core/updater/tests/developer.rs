//! The embedded support file (`support.json`) and canonical developer release checks.

use super::*;

/// The product's support file, `config/support.json`: mainnet.
const MAINNET_FILE: &[u8] = include_bytes!("../../../../config/support.json");

/// The file of the tests and of a testnet build reads: it names the testnet
/// launcher record and its canonical publisher and guardian keys. Support
/// without an own record is no file; nor is the earlier layout with a section
/// per network or legacy fields.
#[test]
fn the_support_file_reads() -> Result<()> {
    assert_eq!(
        support::PATH,
        "launcher/src-tauri/config/support-testnet.json"
    );
    let file = support::parse(support::BYTES)?;
    assert_eq!(
        file.own.map(|k| k.to_hex()).as_deref(),
        Some(TESTNET_RECORD)
    );
    let dev = file.developer.context("testnet support")?;
    assert_eq!(dev.publisher, dev.guardian);
    support::ensure_production_ready_for(support::BYTES)?;
    let zero = "0:0000000000000000000000000000000000000000000000000000000000000000";
    let bad = format!(
        r#"{{"ownRecord":null,"developer":{{"publisher":"{zero}","guardian":"{zero}"}}}}"#
    );
    assert!(support::parse(bad.as_bytes()).is_err());
    let testnet = String::from_utf8(support::BYTES.to_vec())?;
    let mainnet = String::from_utf8(MAINNET_FILE.to_vec())?;
    let sections = format!(r#"{{"testnet":{testnet},"mainnet":{mainnet}}}"#);
    assert!(support::parse(sections.as_bytes()).is_err());
    assert!(support::ensure_production_ready_for(sections.as_bytes()).is_err());
    Ok(())
}

/// The product's file names the canonical mainnet launcher record and its
/// developer keys (24.11.2026, docs/mainnet-state.md): it reads and the start
/// goes on. A file of that layout that names nothing is refused at the start;
/// half filled, too.
#[test]
fn the_mainnet_support_file_reads_and_starts_only_when_filled() -> Result<()> {
    let shipped = support::parse(MAINNET_FILE)?;
    assert_eq!(
        shipped.own.map(|k| k.to_hex()).as_deref(),
        Some("03bf65295505b69e87e39bb033cb68fb61ac4e4139dbf0894abc5dc4be71c3e4")
    );
    assert!(shipped.developer.is_some());
    support::ensure_production_ready_for(MAINNET_FILE)?;
    let empty = br#"{"ownRecord":null,"developer":null}"#;
    assert_eq!(support::parse(empty)?, support::SupportFile::default());
    let refusal = support::ensure_production_ready_for(empty)
        .expect_err("mainnet support.json with null records must be refused at startup");
    // The player reads this sentence in the one native window of the start.
    assert_eq!(refusal.to_string(), support::NOT_READY);
    assert!(support::NOT_READY.starts_with("Эта сборка DODGED не готова к запуску"));
    let record = "11".repeat(32);
    let (publisher, guardian) = (
        format!("0:{}", "33".repeat(32)),
        format!("0:{}", "44".repeat(32)),
    );
    let mut file: serde_json::Value = serde_json::from_slice(MAINNET_FILE)?;
    file["ownRecord"] = record.clone().into();
    file["developer"] = serde_json::json!({ "publisher": publisher, "guardian": guardian });
    let filled = serde_json::to_vec_pretty(&file)?;
    let read = support::parse(&filled)?;
    assert_eq!(read.own.map(|k| k.to_hex()), Some(record));
    let dev = read.developer.context("mainnet support")?;
    assert_eq!(
        (dev.publisher.to_hex(), dev.guardian.to_hex()),
        (publisher.clone(), guardian.clone())
    );
    support::ensure_production_ready_for(&filled)?;
    for missing in ["ownRecord", "developer"] {
        let mut half = file.clone();
        half[missing] = serde_json::Value::Null;
        if missing == "ownRecord" {
            half["developer"] = serde_json::Value::Null;
        }
        let half = serde_json::to_vec(&half)?;
        assert!(
            support::ensure_production_ready_for(&half).is_err(),
            "{missing}"
        );
    }
    Ok(())
}

/// A release of the own record with matching keys, unchanged support file, and
/// verified sources is offered immediately (no 24-hour wait).
#[test]
fn a_canonical_release_is_offered_immediately_once_verified() -> Result<()> {
    let s = stand();
    let v = dev_release(
        &s,
        &[
            ("Cargo.toml", b"[package]".as_slice()),
            (support::PATH, support::BYTES),
        ],
    );
    s.publish(R, 4, v, 1, 0);
    s.updater.check();
    let view = s.updater.versions().versions[0].clone();
    assert_eq!(view.offer, Some(Offer::Offered));
    assert_eq!(s.updater.status(), Status::Offered { installable: true });
    s.updater.install_checked(R)?;
    assert!(s.install().staged().is_some());
    Ok(())
}

/// A release whose sources hold another support file, or none, is refused;
/// the diff flags the change.
#[test]
fn the_developer_cannot_change_the_support_file() -> Result<()> {
    let s = stand();
    let altered = String::from_utf8(support::BYTES.to_vec())?.replace(TESTNET_RECORD, &"aa".repeat(32));
    assert_ne!(altered.as_bytes(), support::BYTES);
    for sources in [
        vec![(support::PATH, altered.as_bytes())],
        vec![("Cargo.toml", b"[package]".as_slice())],
    ] {
        let v = dev_release(&s, &sources);
        s.publish(R, 4, v, 1, HOLD);
        s.updater.check();
        let view = s.updater.versions().versions[0].clone();
        assert_eq!(view.offer, Some(Offer::SupportChanged));
        assert!(s.updater.install_checked(R).is_err());
    }
    let (_, flags) = analyse(
        &blobs(&[(support::PATH, support::BYTES)]),
        &blobs(&[(support::PATH, altered.as_bytes())]),
        &LAUNCHER,
    );
    assert_eq!(
        facts_of(&flags.list, "support"),
        [("changed", None, None, None)]
    );
    let flag = flags.list.iter().find(|f| f.kind == "support").unwrap();
    assert_eq!(flag.text, "Меняется файл поддержки разработчика");
    Ok(())
}

/// A release whose root nobody gave yet waits for its sources; that is no
/// problem of the release, and the page shows none.
#[test]
fn a_release_whose_root_did_not_come_waits_without_a_problem() -> Result<()> {
    let s = stand();
    let v = dev_release(&s, &[(support::PATH, support::BYTES)]);
    std::fs::remove_file(object_path(&s.objects(), &v))?;
    s.publish(R, 4, v, 1, HOLD);
    s.updater.check();
    let view = s.updater.versions().versions[0].clone();
    assert_eq!(view.offer, Some(Offer::NoSources));
    assert_eq!(view.problem, None);
    let conditions = view.conditions.context("conditions")?;
    assert!(conditions.keys_ok);
    assert_eq!(conditions.support_ok, None);
    assert!(!conditions.sources);
    Ok(())
}

/// The sources of a canonical release must be complete and verified before
/// it is offered.
#[test]
fn a_developer_release_needs_its_sources() -> Result<()> {
    let s = stand();
    let main: &[u8] = b"fn main() { /* the developer's sources */ }";
    let v = dev_release(
        &s,
        &[(support::PATH, support::BYTES), ("src/main.rs", main)],
    );
    let object = object_path(&s.objects(), blake3::hash(main).as_bytes());
    std::fs::remove_file(&object)?;
    s.publish(R, 4, v, 1, HOLD);
    s.updater.check();
    assert_eq!(
        s.updater.versions().versions[0].offer,
        Some(Offer::NoSources)
    );
    assert!(s.updater.install_checked(R).is_err());
    std::fs::write(&object, main)?;
    s.updater.check();
    assert_eq!(s.updater.versions().versions[0].offer, Some(Offer::Offered));
    Ok(())
}
