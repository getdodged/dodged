//! The testnet fixtures of the launcher record, and a stand on real testnet
//! (ignored).

use super::*;

const FIXTURE_CONTENT: &[u8] = include_bytes!("../testnet/content.json");

const FIXTURE_SOURCE: &[u8] = include_bytes!("../testnet/source.json");

const FIXTURE_MANIFEST: &[u8] = include_bytes!("../testnet/manifest.json");

/// The fixture files are a launcher release of record №7 with its sources.
#[test]
fn the_testnet_fixture_is_a_launcher_release_of_the_record() -> Result<()> {
    let key = GameKey::from_hex(TESTNET_RECORD).unwrap();
    let manifest = Manifest::decode(FIXTURE_MANIFEST)?;
    assert_eq!(manifest.kind, dodged_package::Kind::Launcher);
    manifest.check_record(&key.0)?;
    let sources = manifest.decode_source(FIXTURE_SOURCE)?;
    assert!(sources.file("dodged-fixture.rs").is_some());
    assert_eq!(
        blake3::hash(include_bytes!("../testnet/source/dodged-fixture.rs")).as_bytes(),
        &sources.files[0].blake3
    );
    let package = Package::new(manifest, FIXTURE_CONTENT)?;
    let exe = package
        .content
        .file(package.game().entrypoint.as_deref().unwrap())
        .unwrap();
    assert_eq!(
        (exe.size, exe.blake3),
        (
            FIXTURE_EXE.len() as u64,
            *blake3::hash(FIXTURE_EXE).as_bytes()
        )
    );
    Ok(())
}

/// The launcher fixture record in testnet, read with proofs, matches the
/// embedded `config/support-testnet.json` (`ownRecord` and `developer` keys).
/// `cargo test -p dodged testnet_launcher -- --ignored --nocapture`
#[test]
#[ignore = "real testnet: reads the launcher record fixture"]
fn testnet_launcher_versions_are_read_with_proofs() -> Result<()> {
    let record = GameKey::from_hex(TESTNET_RECORD).unwrap();
    let read = crate::ton_reads::release_record(record)?;
    let (root, activation) = read.current().context("a release")?;
    println!(
        "launcher record #{} release {:?} root {} activationAt {activation}, block {}, frozen {}",
        read.game_id,
        read.record.current.as_ref().map(|r| r.release_id),
        hex::encode(root),
        read.at,
        read.record.frozen
    );
    // №7 on the deployment of 17.11 (edition 14): №3 is a stray record U (docs/testnet-state.md).
    assert_eq!(read.game_id, 7);
    assert_eq!(&root, blake3::hash(FIXTURE_MANIFEST).as_bytes());

    assert_eq!(support::record(), Some(record), "ownRecord of support.json");
    let dev = support::developer().context("developer in support.json")?;
    let keys = &read.record.keys;
    println!(
        "record #{} publisher {} guardian {}; support.json developer {} / {}",
        read.game_id, keys.publisher, keys.guardian, dev.publisher, dev.guardian
    );
    assert_eq!(keys.publisher, dev.publisher, "developer publisher");
    assert_eq!(keys.guardian, dev.guardian, "developer guardian");
    let decision = offer(&read, &own_facts(&dev, None, unix_now())).unwrap();
    println!("canonical decision: {:?}", decision.offer);
    assert_eq!(decision.offer, Offer::Offered);
    Ok(())
}
