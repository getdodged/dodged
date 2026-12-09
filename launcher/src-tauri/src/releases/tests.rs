//! Tests of the release rules: the gate and frozen records, alarms, the
//! book of choices and the links signed elsewhere.
use super::*;
use dodged_ton::read::{PendingPrice, Release};
use num_bigint::BigUint;

const M: Hash = [7; 32];
const N: Hash = [8; 32];
const T0: u32 = 1_800_000_000;

fn id(n: u8) -> TonAddress {
    TonAddress::new(0, tonlib_core::TonHash::from([n; 32]))
}

pub(crate) fn record(manifest: Hash, release_id: u32, activation_at: u32) -> GameMutable {
    GameMutable {
        listed: true,
        frozen: false,
        price: BigUint::ZERO,
        price_usd: BigUint::ZERO,
        invoice_key: BigUint::ZERO,
        likes: 0,
        dislikes: 0,
        keys: dodged_ton::body::Keys {
            publisher: id(1),
            guardian: id(2),
            seller_payout: id(3),
        },
        // The UsdRate of the family: a price in dollars is paid through it.
        usd_rate: crate::ton_reads::family().usd_rate.address.clone(),
        current: Some(Release {
            manifest_hash: BigUint::from_bytes_be(&manifest),
            release_id,
            activation_at,
        }),
        pending_price: None,
    }
}

/// A proven read that names `release`: for tests of the download and
/// install paths.
pub(crate) fn settled(release: Release) -> Read {
    let at = release.activation_at;
    let mut record = record([0; 32], 0, 0);
    record.current = Some(release);
    Read {
        game_id: 5,
        record,
        at,
    }
}

fn read(record: GameMutable, at: u32) -> Read {
    Read {
        game_id: 1,
        record,
        at,
    }
}

/// Owner's decision 15.11: no hold. A fresh read that names the release
/// enables it at once, even one published a second ago; a frozen record
/// enables no new release, and an unfreeze starts no wait.
#[test]
fn a_release_is_enabled_at_once_unless_the_record_is_frozen() {
    let r = |at| read(record(M, 2, T0), at);
    assert_eq!(gate(Some(&r(T0)), &M), Gate::Enable);
    // A block time before activation (a stale or odd proof) changes nothing.
    assert_eq!(gate(Some(&r(T0 - 50)), &M), Gate::Enable);
    let mut frozen = r(T0 + 60);
    frozen.record.frozen = true;
    assert_eq!(gate(Some(&frozen), &M), Gate::Frozen);
    // An unfreeze sets `activationAt` to its block: still at once.
    let unfrozen_at = T0 + 86_400;
    let after = read(record(M, 2, unfrozen_at), unfrozen_at + 10);
    assert_eq!(gate(Some(&after), &M), Gate::Enable);
}

#[test]
fn only_a_read_that_names_this_release_counts() {
    assert_eq!(gate(None, &M), Gate::Unchecked);
    let other = read(record(N, 3, T0), T0);
    assert_eq!(gate(Some(&other), &M), Gate::Unchecked);
    let mut empty = record(M, 1, T0);
    empty.current = None;
    assert_eq!(gate(Some(&read(empty, T0)), &M), Gate::Unchecked);
}

#[test]
fn alarms_name_new_keys_and_new_terms_of_a_record_that_sells() {
    let mut a = record(M, 1, T0);
    a.price = BigUint::from(100u32);
    let old = Snapshot::of(&a);
    assert!(changes(&old, &old).is_empty());
    let mut b = a.clone();
    b.keys.publisher = id(9);
    b.keys.guardian = id(10);
    b.invoice_key = BigUint::from(5u32);
    b.pending_price = Some(PendingPrice {
        price: BigUint::from(200u32),
        price_usd: BigUint::ZERO,
        usd_rate: crate::ton_reads::family().usd_rate.address.clone(),
        activation_at: T0 + 86_400,
    });
    let alarms = changes(&old, &Snapshot::of(&b));
    assert_eq!(alarms.len(), 4, "{alarms:?}");
    assert!(matches!(&alarms[0], Alarm::Publisher { to, .. } if *to == id(9).to_hex()));
    assert!(matches!(&alarms[1], Alarm::Guardian { .. }));
    assert!(
        matches!(&alarms[2], Alarm::PendingPrice { starts_at, .. } if *starts_at == T0 + 86_400)
    );
    assert_eq!(alarms[3], Alarm::InvoiceKey);
    // A free record without invoices: new terms are no alarm, keys are.
    let free = Snapshot::of(&record(M, 1, T0));
    let mut priced = record(M, 1, T0);
    priced.pending_price = b.pending_price.clone();
    priced.invoice_key = BigUint::from(5u32);
    assert!(changes(&free, &Snapshot::of(&priced)).is_empty());
}

/// M-16: a record priced in $ keeps its pending price in $; its fallback in
/// GRAM follows the rate, and a new fallback alone is no alarm.
#[test]
fn a_pending_price_in_dollars_alarms_only_when_the_dollars_change() {
    let mut a = record(M, 1, T0);
    a.price = BigUint::from(100u32);
    a.price_usd = BigUint::from(500u32);
    let pending = |gram: u32, usd: u32| PendingPrice {
        price: BigUint::from(gram),
        price_usd: BigUint::from(usd),
        usd_rate: crate::ton_reads::family().usd_rate.address.clone(),
        activation_at: T0 + 86_400,
    };
    a.pending_price = Some(pending(200, 700));
    let old = Snapshot::of(&a);
    let mut b = a.clone();
    b.pending_price = Some(pending(250, 700));
    assert!(changes(&old, &Snapshot::of(&b)).is_empty());
    b.pending_price = Some(pending(250, 900));
    assert_eq!(
        changes(&old, &Snapshot::of(&b)),
        [Alarm::PendingPrice {
            price: "250".into(),
            price_usd: Some("900".into()),
            starts_at: T0 + 86_400,
        }]
    );
    // A book written before has no `pendingPriceUsd`: it reads as GRAM.
    let legacy: Snapshot = serde_json::from_str(
        r#"{"publisher":"","guardian":"","invoiceKey":"0","price":"1","pendingPrice":["2",5]}"#,
    )
    .unwrap();
    assert_eq!(legacy.pending(), Some((false, "2", 5)));
    // The same number in another unit is another price.
    b.pending_price = Some(pending(900, 0));
    let mut c = b.clone();
    c.pending_price = Some(pending(250, 900));
    assert_eq!(changes(&Snapshot::of(&b), &Snapshot::of(&c)).len(), 1);
}

#[test]
fn the_book_keeps_choices_and_alarms_and_the_first_read_is_the_baseline() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("releases.json");
    let game = GameKey([4; 32]);
    let mut book = Book::open(path.clone());
    book.note(game, read(record(M, 1, T0), T0))?;
    assert!(
        book.alarms(game).is_empty(),
        "the first read only sets the baseline"
    );
    let mut changed = record(M, 1, T0);
    changed.keys.guardian = id(11);
    book.note(game, read(changed.clone(), T0 + 5))?;
    book.note(game, read(changed.clone(), T0 + 6))?;
    assert_eq!(book.alarms(game).len(), 1);
    // Every release a read named current keeps its number: «История».
    changed.current = record(N, 2, T0 + 9).current;
    book.note(game, read(changed, T0 + 9))?;
    let named = |book: &Book| book.named(game).into_values().collect::<Vec<_>>();
    assert_eq!(named(&book), [(1, T0), (2, T0 + 9)]);
    book.decline(game, 2)?;
    book.journal_publish(game, M)?;
    drop(book);
    let mut book = Book::open(path);
    assert!(book.read(game).is_none(), "reads stay in memory");
    assert_eq!(book.choice(game).later, Some(2));
    assert_eq!(book.alarms(game).len(), 1);
    assert_eq!(book.published(game), vec![M]);
    assert_eq!(named(&book), [(1, T0), (2, T0 + 9)], "kept on disk");
    book.dismiss(game)?;
    assert!(book.alarms(game).is_empty());
    book.forget(game)?;
    assert_eq!(book.choice(game), Choice::default());
    Ok(())
}

/// net-correct-5: a read of an earlier block that finishes after a newer
/// one changes nothing: the record stays frozen, and no backward alarm.
#[test]
fn a_late_read_of_an_earlier_block_is_ignored() -> Result<()> {
    let game = GameKey([4; 32]);
    let mut book = Book::default();
    let mut frozen = record(M, 1, T0);
    frozen.frozen = true;
    frozen.keys.guardian = id(11);
    book.note(game, read(frozen, T0 + 200))?;
    book.note(game, read(record(M, 1, T0), T0 + 100))?;
    assert_eq!(gate(book.read(game), &M), Gate::Frozen);
    assert_eq!(book.read(game).map(|read| read.at), Some(T0 + 200));
    assert!(book.alarms(game).is_empty());
    Ok(())
}

#[test]
fn a_release_missing_from_the_publish_journal_is_foreign() {
    let r = read(record(N, 4, T0), T0);
    assert_eq!(foreign_release(&r, &[M]), Some(N));
    assert_eq!(foreign_release(&r, &[M, N]), None);
    // A record this launcher never published is not checked.
    assert_eq!(foreign_release(&r, &[]), None);
}

#[test]
fn links_carry_the_guard_body_for_the_guardians_device() -> Result<()> {
    let game = GameKey([4; 32]);
    let link = freeze_link(game, true)?;
    let (target, query) = link
        .strip_prefix("ton://transfer/")
        .unwrap()
        .split_once('?')
        .unwrap();
    assert_eq!(
        dodged_ton::parse_address(target)?,
        sale(game),
        "the link pays the record"
    );
    let bin = query.split("&bin=").nth(1).unwrap();
    use base64::Engine;
    let boc = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(bin)?;
    let cell = tonlib_core::cell::BagOfCells::parse(&boc)?.single_root()?;
    let mut p = cell.parser();
    assert_eq!(p.load_u32(32)?, dodged_ton::body::ops().guard);
    // queryId, no publisher, no guardian, no invoiceKey, frozen = true, no listed.
    p.load_u64(64)?;
    assert!(!p.load_bit()? && !p.load_bit()? && !p.load_bit()?);
    assert!(p.load_bit()? && p.load_bit()?);
    assert!(!p.load_bit()?);
    assert!(query.starts_with(&format!("amount={SERVICE_VALUE}")));
    Ok(())
}

#[test]
fn the_wizard_changes_the_publisher_before_it_unfreezes() -> Result<()> {
    let game = GameKey([4; 32]);
    let r = read(record(M, 2, T0), T0);
    let same = WizardStep::Freeze {
        publisher: id(1).to_hex(),
    };
    assert!(wizard_link(game, &same, &r, None, true).is_err());
    let new = WizardStep::Freeze {
        publisher: id(9).to_hex(),
    };
    assert!(wizard_link(game, &new, &r, None, true)?.starts_with("ton://transfer/"));
    let mut frozen = r.clone();
    frozen.record.frozen = true;
    let before = id(1).to_hex();
    assert!(wizard_link(game, &WizardStep::Unfreeze, &frozen, None, true).is_err());
    assert!(wizard_link(game, &WizardStep::Unfreeze, &frozen, Some(&before), true).is_err());
    frozen.record.keys.publisher = id(9);
    assert!(wizard_link(game, &WizardStep::Unfreeze, &frozen, Some(&before), true).is_ok());
    let publish = WizardStep::Publish {
        manifest: hex::encode(M),
    };
    assert!(wizard_link(game, &publish, &frozen, None, true).is_ok());
    Ok(())
}

/// Owner's decision 11.11: a newer release is only offered. The offer names
/// the release and its time, is «Обновить» at once and remembers «Не сейчас»
/// for that release alone.
#[test]
fn a_newer_release_is_offered_and_a_declined_one_stays_quiet() {
    let none = Choice::default();
    let old = read(record(N, 3, T0), T0 + 86_400);
    let offered = offer(&old, (&M, 2), &none).unwrap();
    assert_eq!(
        (offered.release_id, offered.published_at, &offered.gate),
        (3, T0, &Gate::Enable)
    );
    assert!(offered.message.is_none() && !offered.declined);
    // A release published a minute ago is offered the same way.
    let fresh = offer(&read(record(N, 3, T0), T0 + 60), (&M, 2), &none).unwrap();
    assert_eq!(fresh.gate, Gate::Enable);
    assert!(fresh.message.is_none());
    // A frozen record offers nothing to install.
    let mut frozen = old.clone();
    frozen.record.frozen = true;
    assert_eq!(offer(&frozen, (&M, 2), &none).unwrap().gate, Gate::Frozen);
    // «Не сейчас» is for one release: the next one is offered again.
    let later = Choice {
        later: Some(3),
        ..Choice::default()
    };
    assert!(offer(&old, (&M, 2), &later).unwrap().declined);
    let next = read(record([9; 32], 4, T0), T0 + 86_400);
    assert!(!offer(&next, (&M, 2), &later).unwrap().declined);
    // The installed release, the same manifest published again and an older
    // number are no update.
    assert_eq!(offer(&old, (&N, 3), &none), None);
    assert_eq!(offer(&old, (&N, 2), &none), None);
    assert_eq!(offer(&old, (&M, 3), &none), None);
    let mut empty = old.clone();
    empty.record.current = None;
    assert_eq!(offer(&empty, (&M, 2), &none), None);
}

/// A choices file of an earlier build is read: the former pin («Не
/// обновлять») and the former consent before the end of the hold
/// (`accepted`) are dropped, «Не сейчас» stays.
#[test]
fn a_choices_file_of_an_earlier_build_is_read() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("releases.json");
    let game = GameKey([4; 32]);
    let mut book = Book::open(path.clone());
    book.decline(game, 3)?;
    drop(book);
    let saved = std::fs::read_to_string(&path)?;
    assert!(saved.contains(r#""later":3"#), "{saved}");
    let accepted = format!(
        r#""accepted":{{"manifest":"{}","activationAt":7}},"later":3,"pinned":true"#,
        hex::encode(M)
    );
    std::fs::write(&path, saved.replace(r#""later":3"#, &accepted))?;
    let book = Book::open(path);
    assert_eq!(book.choice(game).later, Some(3));
    Ok(())
}

/// The address of a record as people see it (`ton_reads::address_shown`,
/// bounceable) is the friendly form of its GameSale.
#[test]
fn the_copied_address_of_a_record_is_its_friendly_ton_address() {
    let key: [u8; 32] =
        hex::decode("7dc396dc2268aef43a0d5399df256bb184ca10569ce228fb4187cd13599f72b8")
            .unwrap()
            .try_into()
            .unwrap();
    let sale = sale(GameKey(key));
    assert_eq!(
        sale.to_base64_url_flags(false, true),
        "kQB9w5bcImiu9DoNU5nfJWuxhMoQVpziKPtBh80TWZ9yuNnF"
    );
    assert!(sale.to_base64_url_flags(false, false).starts_with("EQ"));
}
