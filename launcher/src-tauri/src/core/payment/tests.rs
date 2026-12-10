//! Tests of `payment`: the window rules, the download report, the message
//! and the invoice checks of `pay_invoice` on `spec/vectors/ton/`; the
//! testnet stands of step L4 are `#[ignore]`.
use super::pay::*;
use super::payout::*;
use super::prompt::*;
use super::report::*;
use super::settings::*;
use crate::core::pause::tests::{wait, with_probe};
use crate::core::pause::NOT_HIDDEN;
use crate::core::sign::Outgoing;
use crate::core::wallet_commands::{address_shown, gram, GRAM};
use crate::freshness::unix_now;
use crate::ton_reads;
use dodged_ipc::DeliveredBy;
use dodged_sdk_proto::ids::GameKey;
use dodged_ton::body::Delivery;
use dodged_ton::fees::{Prices, PurchaseValue};
use dodged_ton::invoice::Invoice;
use dodged_ton::Constants;
use num_bigint::BigUint;
use serde_json::Value;
use std::time::{Duration, Instant};
use tonlib_core::cell::ArcCell;
use tonlib_core::TonAddress;

fn spec(name: &str) -> Value {
    let path = format!(
        "{}/../../spec/vectors/ton/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// The prices of `fees.json` (the Sandbox config; testnet has the same).
fn prices() -> Prices {
    Prices {
        flat_gas_limit: 100,
        flat_gas_price: 6667,
        gas_price: 4_369_067,
        lump_price: 66_667,
        bit_price: 4_369_067,
        cell_price: 436_906_667,
        bit_price_ps: 0,
        cell_price_ps: 135,
        storage: Vec::new(),
    }
}

fn account(byte: u8) -> TonAddress {
    TonAddress::new(0, tonlib_core::TonHash::from([byte; 32]))
}

/// `minPayout` at these prices: 150 × 66 667 nanoGRAM.
fn min() -> BigUint {
    prices().min_payout(constants())
}

fn facts(goods: Goods, amount: u128) -> Facts {
    Facts {
        game_id: 1,
        sale: account(0x39),
        payer: account(0x44),
        publisher: account(0x11),
        payout: account(0x33),
        goods,
        invoice: None,
        value: PurchaseValue::new(
            ton_reads::family(),
            &prices(),
            &amount.into(),
            &BigUint::ZERO,
        ),
        usd: None,
        min_payout: min(),
        query_id: 3,
        key: BigUint::ZERO,
        curators: Vec::new(),
        report: Vec::new(),
    }
}

/// A curator of the payment of full weight, as the showcase names it.
fn curator(byte: u8) -> Curator {
    weighed(byte, 10_000)
}

fn weighed(byte: u8, weight: u64) -> Curator {
    Curator {
        name: "Ночные игры".into(),
        payout: account(byte),
        weight,
    }
}

fn line(wallet: u8, size: u64) -> Delivery {
    Delivery {
        seeder: account(wallet),
        size,
    }
}

fn constants() -> &'static Constants {
    &ton_reads::family().constants
}

#[test]
fn one_window_per_game_and_a_pause_after_a_refusal() {
    let (a, b) = (GameKey([1; 32]), GameKey([2; 32]));
    let mut gates = Gates::default();
    let t0 = Instant::now();
    gates.enter(a, t0).unwrap();
    assert_eq!(gates.enter(a, t0), Err(Busy::Open), "one window per game");
    gates.enter(b, t0).unwrap();
    gates.leave(b, None);
    gates.enter(b, t0).unwrap();
    // A refusal: 30 s without a window for this game, others unaffected.
    gates.leave(a, Some(t0));
    let later = t0 + Duration::from_secs(10);
    assert_eq!(
        gates.enter(a, later),
        Err(Busy::Paused(Duration::from_secs(20)))
    );
    assert_eq!(gates.enter(a, t0 + REFUSAL_PAUSE), Ok(()));
    let failure = Failure::Busy(Busy::Paused(Duration::from_secs(20)));
    assert_eq!(failure.sdk_code(), dodged_sdk_proto::error::RATE_LIMITED);
    assert!(failure.message().contains("20 с"));
}

/// A payment window confirms in one click without manual typing; a refusal
/// builds and signs nothing.
#[test]
fn a_payment_refusal_builds_and_signs_nothing() {
    use crate::core::sign::{send_after_window, Window};
    let f = facts(Goods::License, 2 * GRAM);
    answer(false);
    let refused = send_after_window(Window::Payment(&f, None), || panic!("built"));
    assert!(matches!(refused, Ok(None)));
}

fn by(endpoint: u8, bytes: u64, wallet: Option<u8>) -> DeliveredBy {
    DeliveredBy {
        endpoint_id: [endpoint; 32],
        bytes,
        tip_wallet: wallet.map(|w| [w; 32]),
    }
}

fn wallet(byte: u8) -> String {
    hex::encode([byte; 32])
}

#[test]
fn the_journal_adds_verified_bytes_by_wallet() {
    let game = GameKey([9; 32]);
    let mut journal = Journal::default();
    // Two nodes of one wallet are one seeder; a node without a wallet has
    // nothing to be paid to; one lookup and no IP are enough.
    merge(
        &mut journal,
        game,
        &[by(1, 10, Some(7)), by(2, 5, Some(7)), by(3, 99, None)],
        100,
    );
    // Another release of the game later: the same entry, no split by release.
    merge(
        &mut journal,
        game,
        &[by(1, 15, Some(7)), by(4, 3, Some(8))],
        200,
    );
    let entry = &journal.games[&game];
    assert_eq!(entry.updated, 200);
    let bytes: Vec<(&str, u64)> = entry
        .seeders
        .iter()
        .map(|(w, s)| (w.as_str(), s.bytes))
        .collect();
    assert_eq!(bytes, [(wallet(7).as_str(), 30), (wallet(8).as_str(), 3)]);
    assert!(entry.seeders.values().all(|s| s.allowed.is_none()));
    // A delivery with verified bytes but no seeder wallet still updates `updated`
    // (for Tier-2 cold-start VIP) without adding walletless seeders; zero bytes
    // and empty deliveries touch nothing.
    merge(
        &mut journal,
        game,
        &[by(3, 99, None), by(5, 0, Some(9))],
        300,
    );
    merge(&mut journal, GameKey([8; 32]), &[], 400);
    merge(&mut journal, GameKey([8; 32]), &[by(5, 0, Some(9))], 400);
    assert_eq!(
        (journal.games.len(), journal.games[&game].updated, journal.games[&game].seeders.len()),
        (1, 300, 2)
    );

    // More wallets than are kept: the smallest go, the largest stay.
    let mut journal = Journal::default();
    let many: Vec<DeliveredBy> = (0..=SEEDERS_PER_GAME as u8)
        .map(|i| by(i, 1000 - u64::from(i), Some(i)))
        .collect();
    merge(&mut journal, game, &many, 1);
    let kept = &journal.games[&game].seeders;
    assert_eq!(kept.len(), SEEDERS_PER_GAME);
    assert!(kept.contains_key(&wallet(0)) && !kept.contains_key(&wallet(SEEDERS_PER_GAME as u8)));

    // More games than are kept: the oldest entry goes — not the smallest
    // key, and not the game just written.
    let mut journal = Journal::default();
    let key = |i: usize| {
        let mut key = [0u8; 32];
        key[..8].copy_from_slice(&(i as u64).to_be_bytes());
        GameKey(key)
    };
    for i in 0..GAMES {
        // Game 5 is the oldest; game 0 (the smallest key) is not.
        let at = if i == 5 { 1 } else { 10 + i as u64 };
        merge(&mut journal, key(i), &[by(1, 1, Some(7))], at);
    }
    merge(&mut journal, key(GAMES), &[by(1, 1, Some(7))], 5);
    assert_eq!(journal.games.len(), GAMES);
    assert!(
        !journal.games.contains_key(&key(5)),
        "the oldest is dropped"
    );
    assert!(journal.games.contains_key(&key(0)) && journal.games.contains_key(&key(GAMES)));
}

/// The journal of the previous format (releases with providers by
/// EndpointId) is not read: a new one starts in its place.
#[test]
fn a_journal_of_the_previous_format_starts_anew() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameKey([9; 32]);
    let old = serde_json::json!({ "games": { game.to_hex(): [{
        "root": "aa",
        "providers": [{ "endpoint": "01", "bytes": 5, "ip": "203.0.113.1", "tip": wallet(7), "lookups": 2 }],
    }] } });
    std::fs::write(journal_path(dir.path()), old.to_string()).unwrap();
    assert!(load_journal(dir.path()).games.is_empty());
    std::fs::write(journal_path(dir.path()), b"not json").unwrap();
    assert!(load_journal(dir.path()).games.is_empty());
    record_delivered(dir.path(), game, &[by(1, 10, Some(7))]);
    let journal = load_journal(dir.path());
    assert_eq!(journal.games[&game].seeders[&wallet(7)].bytes, 10);
    assert!(journal.games[&game].updated > 1_700_000_000);
}

#[test]
fn record_delivered_coalesces_bursts_and_flushes_on_read_and_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameKey([0x33; 32]);
    // Rapid burst stays buffered until read or explicit shutdown flush.
    record_delivered(dir.path(), game, &[by(1, 100, Some(0xaa))]);
    record_delivered(dir.path(), game, &[by(2, 250, Some(0xaa))]);
    assert!(
        !journal_path(dir.path()).exists(),
        "burst should coalesce in memory before flush"
    );
    // `load_journal` flushes and merges the full burst in one write.
    let loaded = load_journal(dir.path());
    assert_eq!(loaded.games[&game].seeders[&wallet(0xaa)].bytes, 350);
    assert!(journal_path(dir.path()).is_file());

    // Shutdown flush persists subsequent buffered deliveries to disk.
    record_delivered(dir.path(), game, &[by(3, 50, Some(0xbb))]);
    flush_delivered();
    let raw: serde_json::Value =
        serde_json::from_slice(&std::fs::read(journal_path(dir.path())).unwrap()).unwrap();
    assert_eq!(raw["games"][game.to_hex()]["seeders"][wallet(0xaa)]["bytes"], 350);
    assert_eq!(raw["games"][game.to_hex()]["seeders"][wallet(0xbb)]["bytes"], 50);
}

#[test]
fn vip_settlement_prevents_double_paying_and_keeps_post_plan_updates_and_paid_reports() {
    use std::collections::BTreeMap;

    let dir = tempfile::tempdir().unwrap();
    let game_a = GameKey([0xaa; 32]);
    let game_b = GameKey([0xbb; 32]);
    let payer = account(0x44);
    let now = unix_now();

    // Seed journal with matching family tag and pre-checked seeders for Game A
    // (20_000 bytes from s1, 10 bytes dust from s2) and Game B (50 bytes from s3),
    // plus an already-settled seeder s4 whose `checked_at == 0` (stale verdict):
    // s4 must NOT cause `incomplete` or trigger TON checks in `vip_seeders_batch`.
    let f = ton_reads::family();
    let mut j = Journal {
        family: format!("{}:{}", f.store_root.to_hex(), f.treasury.to_hex()),
        ..Journal::default()
    };
    let mut sa = BTreeMap::new();
    sa.insert(
        wallet(0xa1),
        Seeder { bytes: 20_000, vip_settled: 0, allowed: Some(true), checked_at: now },
    );
    sa.insert(
        wallet(0xa2),
        Seeder { bytes: 10, vip_settled: 0, allowed: Some(true), checked_at: now },
    );
    sa.insert(
        wallet(0xa4),
        Seeder { bytes: 5_000, vip_settled: 5_000, allowed: Some(true), checked_at: 0 },
    );
    j.games.insert(game_a, Game { updated: now, seeders: sa });
    let mut sb = BTreeMap::new();
    sb.insert(
        wallet(0xb1),
        Seeder { bytes: 50, vip_settled: 0, allowed: Some(true), checked_at: now },
    );
    j.games.insert(game_b, Game { updated: now, seeders: sb });
    dodged_core::atomic_json(&journal_path(dir.path()), &j).unwrap();

    // Backward compatibility: a legacy JSON without `vip_settled` or `pending_vip` loads cleanly.
    let legacy_dir = tempfile::tempdir().unwrap();
    let legacy_json = serde_json::json!({
        "family": j.family,
        "games": {
            game_a.to_hex(): {
                "updated": now,
                "seeders": {
                    wallet(0xa1): { "bytes": 1234, "allowed": true, "checked_at": now }
                }
            }
        }
    });
    std::fs::write(journal_path(legacy_dir.path()), legacy_json.to_string()).unwrap();
    let legacy_loaded = load_journal(legacy_dir.path());
    assert_eq!(legacy_loaded.games[&game_a].seeders[&wallet(0xa1)].vip_settled, 0);
    assert!(legacy_loaded.pending_vip.is_empty());

    let digest_before = vip_fresh_digest(dir.path(), &[game_a, game_b]);
    let (batch1, incomplete1) = vip_seeders_batch(&[game_a, game_b], &payer, dir.path());
    assert!(!incomplete1);
    assert_eq!(batch1[&game_a].len(), 2);
    assert_eq!(batch1[&game_a][0].fresh_bytes, 20_000);
    assert_eq!(batch1[&game_a][0].total_bytes, 20_000);
    assert_eq!(batch1[&game_b][0].fresh_bytes, 50);

    // Period 1 (until = 1_000) settles Game A's full snapshot (including its dust seeder),
    // while leaving Game B (which got 0 seeder lines) unsettled.
    let mut snap = BTreeMap::new();
    let mut a_snap = BTreeMap::new();
    a_snap.insert(wallet(0xa1), 20_000);
    a_snap.insert(wallet(0xa2), 10);
    snap.insert(game_a, a_snap);
    vip_record_pending(dir.path(), &payer, 1_000, snap);

    // While Period 1 is still active (at = 999 < 1_000), nothing is settled yet!
    vip_finalize_expired(dir.path(), 999);
    let (still_active, _) = vip_seeders_batch(&[game_a, game_b], &payer, dir.path());
    assert_eq!(still_active[&game_a][0].fresh_bytes, 20_000);

    // Even if s1 delivers a 3_000-byte update after UpdatePlan, Period 1's snapshot only
    // settles the 20_000 bytes that Period 1 actually paid for!
    record_delivered(dir.path(), game_a, &[by(1, 3_000, Some(0xa1))]);
    let digest_after_update = vip_fresh_digest(dir.path(), &[game_a, game_b]);
    assert_ne!(digest_before, digest_after_update);

    // Period 1 ends (at = 1_000): finalize settles 20_000 for s1 and 10 for s2, leaving
    // exactly 3_000 fresh bytes for s1, 0 for s2 (cannot hijack Month 2!), and 50 for Game B.
    vip_finalize_expired(dir.path(), 1_000);
    let (batch2, incomplete2) = vip_seeders_batch(&[game_a, game_b], &payer, dir.path());
    assert!(!incomplete2);
    assert_eq!(batch2[&game_a].len(), 1, "settled dust seeder s2 is excluded from Period 2");
    assert_eq!(batch2[&game_a][0].address, account(0xa1));
    assert_eq!(batch2[&game_a][0].fresh_bytes, 3_000);
    assert_eq!(batch2[&game_a][0].total_bytes, 23_000);
    assert_eq!(batch2[&game_b][0].fresh_bytes, 50, "unpaid Game B survives into Period 2");

    // Lifetime bytes for paid-game / SDK receipt reports remain intact (23_000, not 3_000)!
    let loaded = load_journal(dir.path());
    assert_eq!(loaded.games[&game_a].seeders[&wallet(0xa1)].bytes, 23_000);
    assert_eq!(loaded.games[&game_a].seeders[&wallet(0xa1)].vip_settled, 20_000);
    assert_eq!(loaded.games[&game_a].seeders[&wallet(0xa2)].vip_settled, 10);
    assert!(loaded.pending_vip.is_empty());

    // Eviction when > SEEDERS_PER_GAME prefers keeping fresh unsettled seeders over larger
    // already-settled legacy seeders.
    let mut full = Journal::default();
    for i in 0..SEEDERS_PER_GAME as u8 {
        let mut s = Seeder {
            bytes: 100_000 + u64::from(i),
            vip_settled: 100_000 + u64::from(i), // fully settled -> fresh = 0
            allowed: Some(true),
            checked_at: now,
        };
        if i == 0 {
            s.bytes = 100_000;
            s.vip_settled = 100_000;
        }
        full.games
            .entry(game_a)
            .or_default()
            .seeders
            .insert(wallet(i), s);
    }
    merge(&mut full, game_a, &[by(0xfe, 500, Some(0xfe))], now);
    let kept = &full.games[&game_a].seeders;
    assert_eq!(kept.len(), SEEDERS_PER_GAME);
    assert!(kept.contains_key(&wallet(0xfe)), "fresh seeder must not be evicted by settled ones");
    assert!(!kept.contains_key(&wallet(0)), "smallest settled seeder evicted first");
}

fn seeders(of: &[(u8, u64, Option<bool>)]) -> Game {
    let now = crate::freshness::unix_now();
    Game {
        updated: 1,
        seeders: of
            .iter()
            .map(|&(w, bytes, allowed)| {
                (
                    wallet(w),
                    Seeder {
                        bytes,
                        vip_settled: 0,
                        allowed,
                        checked_at: if allowed.is_some() { now } else { 0 },
                    },
                )
            })
            .collect(),
    }
}

#[test]
fn the_report_is_the_checked_seeders_without_own_wallets_and_dust() {
    const MIB: u64 = 1 << 20;
    let c = constants();
    let min = &min();
    assert_eq!(*min, BigUint::from(10_000_050u32));
    let payer = account(0x44);
    let own = [payer.clone(), account(0xee)];
    // T of 10 GRAM with one curator of full weight: 7.5 %.
    let t = BigUint::from(750_000_000u64);
    let game = seeders(&[
        (0xa1, 40 * MIB, Some(true)),
        (0xa2, 300 * MIB, None),        // not checked: never in a report
        (0xa3, 300 * MIB, Some(false)), // a contract of the family
        (0x44, 500 * MIB, Some(true)),  // the payer: 427 for the whole purchase
        (0xee, 500 * MIB, Some(true)),  // this node's own seeder wallet
        (0xa6, 70 * MIB, Some(true)),
        (0xa7, MIB / 2, Some(true)), // 0.0034 GRAM of 0.75: dust
    ]);
    // The payer's VipPass, which may not be deployed yet: `payout_ok` refuses it.
    let mut game = game;
    let now = crate::freshness::unix_now();
    // Legacy entry with `checked_at == 0` is treated as stale and omitted until re-checked.
    game.seeders.insert(
        wallet(0xa8),
        Seeder {
            bytes: 800 * MIB,
            vip_settled: 0,
            allowed: Some(true),
            checked_at: 0,
        },
    );
    let pass = ton_reads::family().vip_pass(&payer).unwrap();
    let seeder = Seeder {
        bytes: 900 * MIB,
        vip_settled: 0,
        allowed: Some(true),
        checked_at: now,
    };
    game.seeders
        .insert(hex::encode(pass.hash_part.as_slice()), seeder);
    // Family singletons (e.g. Treasury / StoreRoot) are also refused locally
    // by `payout_ok` even when the cached verdict claims `allowed: Some(true)`.
    let treasury = ton_reads::family().treasury.clone();
    game.seeders.insert(
        hex::encode(treasury.hash_part.as_slice()),
        Seeder {
            bytes: 950 * MIB,
            vip_settled: 0,
            allowed: Some(true),
            checked_at: now,
        },
    );
    let report = lines(&game, &payer, &own, c, min, &t);
    // Largest first; the dust line is dropped and the two share the whole T.
    assert_eq!(report, [line(0xa6, 70 * MIB), line(0xa1, 40 * MIB)]);
    let sizes: Vec<u64> = report.iter().map(|l| l.size).collect();
    let s = dodged_ton::split::split(c, min, &(10 * GRAM).into(), &[10_000], &sizes);
    assert_eq!(s.seeders, t);
    assert!(s.lines.iter().all(|part| part >= min));
    assert!(
        s.rest < BigUint::from(2u8),
        "only the rounding goes to the seller"
    );

    // One wallet is one line, whatever number of nodes sent for it.
    let mut journal = Journal::default();
    let g = GameKey([9; 32]);
    merge(
        &mut journal,
        g,
        &[
            by(1, 10 * MIB, Some(0xb1)),
            by(2, 20 * MIB, Some(0xb1)),
            by(3, 30 * MIB, Some(0xb2)),
        ],
        1,
    );
    let entry = journal.games.get_mut(&g).unwrap();
    entry.seeders.values_mut().for_each(|s| {
        s.allowed = Some(true);
        s.checked_at = now;
    });
    assert_eq!(
        lines(entry, &payer, &own[..1], c, min, &t),
        [line(0xb1, 30 * MIB), line(0xb2, 30 * MIB)]
    );

    // Dust is dropped one line at a time and counted anew: among eight lines
    // of 1 MiB one of 14 MiB next to 1000 MiB is dust (0.0103 of 0.75 GRAM
    // only once the small ones are gone).
    let mut of: Vec<(u8, u64, Option<bool>)> = (1..=7).map(|w| (w, MIB, Some(true))).collect();
    of.extend([(8, 14 * MIB, Some(true)), (9, 1000 * MIB, Some(true))]);
    assert_eq!(
        lines(&seeders(&of), &payer, &own[..1], c, min, &t),
        [line(9, 1000 * MIB), line(8, 14 * MIB)]
    );

    // Never more than MAX_SEEDERS lines: the eight largest of twelve.
    let of: Vec<(u8, u64, Option<bool>)> = (1..=12)
        .map(|w| (w, u64::from(w) * 100 * MIB, Some(true)))
        .collect();
    let report = lines(&seeders(&of), &payer, &own[..1], c, min, &t);
    assert_eq!(report.len(), c.max_seeders);
    assert_eq!(report.len(), 8);
    assert_eq!(report[0], line(12, 1200 * MIB));
    assert_eq!(report[7], line(5, 500 * MIB));
    // … and the payer is not among them even when it sent the most.
    let mut with_payer = of.clone();
    with_payer.push((0x44, 5000 * MIB, Some(true)));
    let report = lines(&seeders(&with_payer), &payer, &own[..1], c, min, &t);
    assert!(report.iter().all(|l| l.seeder != account(0x44)) && report.len() == 8);

    // Two equal seeders of a 0.1 GRAM license (T 0.015 GRAM): half of T is
    // below the smallest payout, so one line stays and takes the whole T.
    let t_small = BigUint::from(15_000_000u32);
    let equal = seeders(&[(0xb1, MIB, Some(true)), (0xb2, MIB, Some(true))]);
    assert_eq!(lines(&equal, &payer, &own[..1], c, min, &t_small), [line(0xb1, MIB)]);
    // A part below the smallest payout for everyone: no report at all.
    let small = min - 1u8;
    assert!(lines(&seeders(&of), &payer, &own[..1], c, min, &small).is_empty());
    assert!(lines(&Game::default(), &payer, &own[..1], c, min, &t).is_empty());
}

/// `payout_ok`, the one rule of a payout address: the account's own VipPass
/// and the addresses the caller names are refused before any read; the rest
/// is the proven read's, and its error stays an error.
#[test]
fn addresses_of_the_family_are_never_paid() {
    let family = ton_reads::family();
    let (payer, other) = (account(0x44), account(0x63));
    let pass = family.vip_pass(&payer).unwrap();
    let unread = |_: &TonAddress| -> anyhow::Result<bool> { panic!("read") };
    assert!(!payout_ok(&pass, Some(&payer), &[], unread).unwrap());
    assert!(!payout_ok(&account(0x02), None, &[account(0x02)], unread).unwrap());
    assert!(payout_ok(&other, Some(&payer), &[account(0x02)], |_| Ok(true)).unwrap());
    assert!(!payout_ok(&other, Some(&payer), &[], |_| Ok(false)).unwrap());
    assert!(payout_ok(&other, None, &[], |_| anyhow::bail!("нет связи")).is_err());
}

/// The weight of a curator: full (`curator_cap`, 5 % of the payment) up to 25
/// games shown, then less in proportion, never 0.
#[test]
fn a_curator_weighs_less_the_more_games_its_list_shows() {
    let unit = constants().curator_unit;
    assert_eq!(unit, 10_000);
    assert_eq!(curator_cap(unit), 6_666);
    let weights: Vec<u64> = [0, 1, 25, 26, 50, 250, 1_000_000, 2_000_000]
        .iter()
        .map(|n| weight(*n, unit))
        .collect();
    assert_eq!(weights, [6_666, 6_666, 6_666, 6_409, 3_333, 666, 1, 1]);
}

/// The curators of a payment: those that picked the game, each with the
/// payout address `accepted` gives (one refused is passed by), the heaviest
/// first, at most four, two of one address one line, combined weights scaled
/// to `curator_cap` (≤ 5 % total to curators, ≥ 10 % to seeders), none whose
/// part is dust.
#[test]
fn the_curators_are_the_heaviest_of_those_that_picked_the_game() {
    let c = constants();
    let cap = curator_cap(c.curator_unit);
    let min = &min();
    let ten = BigUint::from(10 * GRAM);
    let candidates = |list: &[(u8, usize)]| -> Vec<(GameKey, String, usize)> {
        list.iter().map(|(k, shown)| (GameKey([*k; 32]), format!("№{k}"), *shown)).collect()
    };
    let payout = |key: GameKey| Some(account(key.0[0] + 0x10));
    let names = |chosen: &[Curator]| chosen.iter().map(|c| (c.name.clone(), c.weight)).collect::<Vec<_>>();
    assert!(choose_curators(Vec::new(), c, min, &ten, payout).is_empty());
    let one = choose_curators(candidates(&[(1, 20)]), c, min, &ten, payout);
    assert_eq!((one[0].name.as_str(), &one[0].payout, one[0].weight), ("№1", &account(0x11), cap));
    // Verify the deployed 85 / 10 / 5 split math for 1, 2 and 4 full curators.
    for count in [1u8, 2, 4] {
        let list: Vec<(u8, usize)> = (1..=count).map(|k| (k, 10)).collect();
        let chosen = choose_curators(candidates(&list), c, min, &ten, payout);
        assert_eq!(chosen.len(), usize::from(count));
        let weights: Vec<u64> = chosen.iter().map(|line| line.weight).collect();
        assert!(weights.iter().sum::<u64>() <= cap);
        let s = dodged_ton::split::split(c, min, &ten, &weights, &[1]);
        let cur_sum: BigUint = s.curators.iter().sum();
        assert_eq!(s.seller, BigUint::from(85 * GRAM / 10));
        assert!(cur_sum <= BigUint::from(5 * GRAM / 10));
        assert!(cur_sum >= BigUint::from(499 * GRAM / 1000));
        assert!(s.seeders >= BigUint::from(GRAM));
    }
    // Six candidates: the four heaviest, scaled proportionally into `cap`.
    let six = candidates(&[(1, 1_000), (2, 10), (3, 50), (4, 20), (5, 5_000), (6, 25)]);
    let chosen = choose_curators(six, c, min, &ten, payout);
    let mut full: Vec<_> = names(&chosen)[..3].to_vec();
    full.sort();
    assert_eq!(full, [("№2".into(), 1_904), ("№4".into(), 1_904), ("№6".into(), 1_904)]);
    assert_eq!(names(&chosen)[3], ("№3".into(), 952));
    assert!(chosen.iter().map(|l| l.weight).sum::<u64>() <= cap);
    // Equal weights: every one is chosen sometimes, scaled so Σw ≤ cap.
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..200 {
        let chosen = choose_curators(candidates(&[(1, 1), (2, 1), (3, 1), (4, 1), (5, 1)]), c, min, &ten, payout);
        assert_eq!(chosen.len(), 4);
        assert!(chosen.iter().map(|l| l.weight).sum::<u64>() <= cap);
        seen.extend(chosen.into_iter().map(|c| c.name));
    }
    assert_eq!(seen.len(), 5, "{seen:?}");
    // A refused one is passed by; all refused, nobody.
    let only_two = |key: GameKey| (key.0[0] == 2).then(|| account(0x12));
    assert_eq!(names(&choose_curators(candidates(&[(1, 1), (2, 1), (3, 1)]), c, min, &ten, only_two)), [("№2".into(), cap)]);
    assert!(choose_curators(candidates(&[(1, 1), (3, 1)]), c, min, &ten, only_two).is_empty());
    // Two curators with one payout address: one line, the weights added up to `cap`.
    let same = |_: GameKey| Some(account(0x20));
    let chosen = choose_curators(candidates(&[(1, 250), (2, 500)]), c, min, &ten, same);
    assert_eq!((chosen.len(), chosen[0].weight), (1, 666 + 333));
    // A fifth curator with the payout address of a chosen one adds its
    // weight to that line: the cap of four is on lines, not on curators.
    let shared = |key: GameKey| Some(account(if key.0[0] == 5 { 0x11 } else { key.0[0] + 0x10 }));
    let five = candidates(&[(1, 50), (2, 1), (3, 1), (4, 1), (5, 100)]);
    let chosen = choose_curators(five, c, min, &ten, shared);
    assert_eq!(chosen.len(), 4);
    let first = chosen.iter().find(|line| line.payout == account(0x11)).unwrap();
    assert_eq!(first.weight, 1_333);
    assert!(chosen.iter().map(|l| l.weight).sum::<u64>() <= cap);
    // 0.45 GRAM: two full curators are paid ~0.01125 each, a third would be dust.
    let small = BigUint::from(45 * GRAM / 100);
    assert_eq!(choose_curators(candidates(&[(1, 1), (2, 1), (3, 1)]), c, min, &small, payout).len(), 2);
    // 0.15 GRAM: even one full curator at 5 % would be below minPayout (0.01).
    let tiny = BigUint::from(15 * GRAM / 100);
    assert!(choose_curators(candidates(&[(1, 1)]), c, min, &tiny, payout).is_empty());
}

#[test]
fn the_window_names_game_payout_goods_amount_and_who_gets_what() {
    let network = "Оплата в сети TON.";
    // A small license, no curator, no seeder known: the network share has no
    // taker and goes to the developer; a game payment pays the Treasury
    // nothing.
    let f = facts(Goods::License, GRAM / 10);
    let p = prompt(&f, constants(), true);
    for part in [
        network,
        "Игра на паузе, её окна скрыты",
        "Игра №1",
        &format!("Издатель: {}", address_shown(&account(0x11), false)),
        &format!("Адрес выплат: {}", address_shown(&account(0x33), false)),
        "Товар: лицензия игры",
        "Сумма: 0,1 GRAM. Из неё:",
        "  • разработчику — 0,085 GRAM",
        "  • раздающие этой игры неизвестны — их часть (0,015 GRAM) получит разработчик",
        // 0.1 + purchase budget + the rent ahead of a record (§3.9):
        // the license as any receipt, what the record does not lack comes back.
        "К отправке: 0,112076336 GRAM — сумма и запас сети 0,012076336 GRAM (лишнее вернётся)",
    ] {
        assert!(p.contains(part), "{part}\n---\n{}", p);
    }
    assert!(address_shown(&account(0x33), false).len() >= 12);
    for absent in ["ригласивш", "куратору", "Куратор", "смогут связать", "резерв", "казн"] {
        assert!(!p.contains(absent), "{absent}\n---\n{}", p);
    }
    // The launcher's own purchase: no game to pause.
    assert!(!prompt(&f, constants(), false).contains("на паузе"));

    // Two curators (full and half weight) and a report of two seeders
    // (3 : 1): 85 % + 5 % + 2.5 % + 7.5 %.
    let mut f = facts(Goods::License, 10 * GRAM);
    f.curators = vec![curator(0x62), weighed(0x64, 10_000)];
    f.curators[1].name = "Моды".into();
    f.report = vec![line(0x51, 3_000_000), line(0x52, 1_000_000)];
    let p = prompt(&f, constants(), false);
    let short = |byte: u8| {
        let shown = address_shown(&account(byte), false);
        format!("{}…{}", &shown[..4], &shown[shown.len() - 4..])
    };
    for part in [
        "Сумма: 10 GRAM. Из неё:",
        "  • разработчику — 8,5 GRAM",
        &format!("  • куратору «Ночные игры» ({}) — 0,375 GRAM", short(0x62)),
        &format!("  • куратору «Моды» ({}) — 0,375 GRAM", short(0x64)),
        "  • раздающим (получателей: 2) — 0,75 GRAM",
        "Раздающие, получившие долю, смогут связать ваш IP с вашим кошельком.",
        "Кураторы увидят ваш кошелёк.",
    ] {
        assert!(p.contains(part), "{part}\n---\n{}", p);
    }
    assert!(!p.contains("неизвестны") && !p.contains("ригласивш"));

    // A light curator alone (a list of 1 000 games): a tenth of 7.5 %, the
    // rest of the network share stays with the seeders.
    let mut f = facts(Goods::License, 10 * GRAM);
    f.curators = vec![weighed(0x62, 1_000)];
    f.report = vec![line(0x51, 1)];
    let p = prompt(&f, constants(), false);
    for part in [
        "— 0,075 GRAM",
        "  • раздающим (получателей: 1) — 1,425 GRAM",
        "Куратор увидит ваш кошелёк.",
    ] {
        assert!(p.contains(part), "{part}\n---\n{}", p);
    }

    // No curator: the seeders get the whole 15 %.
    let mut f = facts(Goods::License, 10 * GRAM);
    f.report = vec![line(0x51, 1), line(0x52, 1), line(0x53, 1)];
    let p = prompt(&f, constants(), false);
    for part in [
        "  • разработчику — 8,5 GRAM",
        "  • раздающим (получателей: 3) — 1,5 GRAM",
    ] {
        assert!(p.contains(part), "{part}\n---\n{}", p);
    }
    assert!(!p.contains("уратор"));
    // Thirds do not divide: of S 8.500000009 and T 1.500000001 the rounding
    // (1 nanoGRAM) goes to the developer, and the window counts it there.
    f.value.amount = (10 * GRAM + 10).into();
    let p = prompt(&f, constants(), false);
    assert!(
        p.contains("  • разработчику — 8,50000001 GRAM"),
        "{}",
        p
    );
    assert!(p.contains("получателей: 3) — 1,5 GRAM"), "{}", p);

    // A curator, no seeder known: nothing about an IP.
    let mut f = facts(Goods::License, 10 * GRAM);
    f.curators = vec![curator(0x62)];
    let p = prompt(&f, constants(), false);
    for part in [
        "  • разработчику — 8,5 GRAM",
        "— 0,75 GRAM",
        "  • раздающие этой игры неизвестны — их часть (0,75 GRAM) получит разработчик",
    ] {
        assert!(p.contains(part), "{part}\n---\n{}", p);
    }
    assert!(!p.contains("смогут связать"));

    // Invoices: the signed title, or the item number.
    let invoice = |item: u64, title: Option<&str>| Invoice {
        sale: account(0x39),
        item: item.into(),
        amount: (2 * GRAM).into(),
        payer: None,
        valid_until: 0,
        repeatable: false,
        title: title.map(String::from),
    };
    let f = facts(Goods::Invoice(invoice(7, Some("Меч рассвета"))), 2 * GRAM);
    let p = prompt(&f, constants(), true);
    assert!(p.contains("Товар: «Меч рассвета» (подписано разработчиком)"));
    assert!(
        p.contains("К отправке: 2,012076336 GRAM — сумма и запас сети"),
        "{}",
        p
    );
    let f = facts(Goods::Invoice(invoice(7, None)), 2 * GRAM);
    assert!(prompt(&f, constants(), true).contains("Товар №7"));
}

/// A license priced in dollars: the window says the estimate in GRAM and the
/// price in dollars, the ceiling, the fallback and the sum with the fees of
/// the rate; the message is a `Quote` to the UsdRate whose `Purchase` names
/// the ceiling as `expectedPrice`, and the window names exactly it.
#[test]
fn a_price_in_dollars_goes_through_the_rate_with_a_ceiling() {
    use super::prompt::Usd;
    // Estimate 1 GRAM, fallback 0.8 GRAM: the ceiling is 1.1 GRAM (below 1.6).
    let mut f = facts(Goods::License, GRAM);
    let (est, fallback) = (BigUint::from(GRAM), BigUint::from(8 * GRAM / 10));
    assert_eq!(dodged_ton::usd_rate::ceiling(&est, &fallback), BigUint::from(11 * GRAM / 10));
    // Far above the fallback the ceiling is twice the fallback.
    assert_eq!(dodged_ton::usd_rate::ceiling(&(&est * 5u8), &fallback), &fallback * 2u8);
    let rate = ton_reads::family().usd_rate.address.clone();
    f.usd = Some(Usd {
        price_usd: BigUint::from(5_000_000u32),
        fallback: fallback.clone(),
        cap: dodged_ton::usd_rate::ceiling(&est, &fallback),
        fees: BigUint::from(4_000_000u32),
        usd_rate: rate.clone(),
        old_rate: None,
    });
    let p = prompt(&f, constants(), false);
    assert!(!p.contains("Курс сети от"), "{}", p);
    for part in [
        "Оплатить ≈ 1 GRAM (5 $)",
        "Сумма: ≈ 1 GRAM. Из неё:",
        "Спишется по курсу сети в момент оплаты, не больше 1,1 GRAM; лишнее вернётся.",
        "Без курса сети — 0,8 GRAM.",
        // 1.1 + purchase budget + the rent ahead of a record + 0.004 rate fee.
        "К отправке: 1,116076336 GRAM — не больше 1,1 GRAM, запас сети 0,012076336 GRAM и сбор курса сети 0,004 GRAM (лишнее вернётся)",
    ] {
        assert!(p.contains(part), "{part}\n---\n{}", p);
    }
    let sent = message(&f, constants()).unwrap();
    assert_eq!(sent.dest, rate);
    assert_eq!(sent.value_nanoton, 1_116_076_336);
    assert!(names(&f, &sent));
    let body = sent.body.clone();
    let quoted = super::prompt::purchase(&f, constants()).unwrap();
    assert_eq!(body, dodged_ton::usd_rate::quote(&f.sale, &quoted).unwrap());
    let what = dodged_ton::body::What::Access {
        expected_price: BigUint::from(11 * GRAM / 10),
    };
    let refs = dodged_ton::body::Refs {
        report: Vec::new(),
        curators: Vec::new(),
    };
    assert_eq!(quoted, dodged_ton::body::purchase(f.query_id, &what, &refs).unwrap());
    // A fallback above the ceiling cannot be paid: the window says so.
    f.usd.as_mut().unwrap().fallback = BigUint::from(2 * GRAM);
    let p = prompt(&f, constants(), false);
    assert!(
        p.contains("Без курса сети — 2 GRAM: это больше 1,1 GRAM, оплата не пройдёт и деньги вернутся."),
        "{}",
        p
    );
    // A rate older than a day at its block: the window names its date under the headline.
    f.usd.as_mut().unwrap().old_rate = Some(1_794_787_200); // 16.11.2026
    let p = prompt(&f, constants(), false);
    let network = "Оплата в сети TON.\nКурс сети от 16.11.2026.\n";
    assert!(p.contains(network), "{}", p);
    assert!(names(&f, &message(&f, constants()).unwrap()), "the message is the same");
}

fn cell(v: &Value) -> ArcCell {
    dodged_ton::cell_from_b64(v["boc"].as_str().unwrap()).unwrap()
}

fn body_hash(m: &Outgoing) -> String {
    hex::encode(m.body.cell_hash().as_slice())
}

#[test]
fn the_message_carries_the_exact_value_the_curators_and_the_report() {
    let messages = spec("messages.json");
    let vector = |name: &str| {
        messages["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["case"] == name)
            .unwrap_or_else(|| panic!("no vector {name}"))
            .clone()
    };
    let case = |name: &str| vector(name)["hash"].as_str().unwrap().to_owned();
    let query = |name: &str| vector(name)["fields"]["queryId"].as_str().unwrap().parse::<u64>().unwrap();
    let c = constants();
    // A report of one seeder.
    let mut f = facts(Goods::License, 10 * GRAM);
    f.query_id = query("Purchase (Access, report)");
    f.report = vec![line(0x51, 1_000_003)];
    let m = message(&f, c).unwrap();
    assert_eq!(body_hash(&m), case("Purchase (Access, report)"));
    // The exact value: P + purchase budget (fees.json) + the rent ahead of a
    // record (`fees.json`, `rentAhead.record`); a message to a contract comes
    // back when refused.
    assert_eq!(m.value_nanoton, 10_012_076_336);
    assert!(m.bounce);
    assert_eq!(m.dest, account(0x39));
    // No seeder known, one curator: `Refs` with the curator only.
    (f.query_id, f.report) = (query("Purchase (Access, curators)"), Vec::new());
    f.curators = vec![curator(0x62)];
    let m = message(&f, c).unwrap();
    assert_eq!(body_hash(&m), case("Purchase (Access, curators)"));
    // Nobody: no `Refs`.
    (f.query_id, f.curators) = (query("Purchase (Access)"), Vec::new());
    let m = message(&f, c).unwrap();
    assert_eq!(body_hash(&m), case("Purchase (Access)"));

    // An invoice with four curators and a full report of eight lines.
    let v = vector("Purchase (ByInvoice, report + curators)");
    let by_invoice = &v["fields"]["what"]["ByInvoice"];
    let signature: [u8; 64] = hex::decode(by_invoice["signature"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let invoice = cell(&v).reference(0).unwrap().clone();
    let mut f = facts(Goods::License, 10 * GRAM);
    f.query_id = query("Purchase (ByInvoice, report + curators)");
    f.curators = vec![weighed(0x61, 10_000), weighed(0x62, 5_000), weighed(0x63, 3_333), weighed(0x77, 2_500)];
    f.report = (1..=8u8)
        .map(|i| line(0x50 + i, u64::from(i) * 1_000_003))
        .collect();
    f.invoice = Some((invoice, signature));
    let m = message(&f, c).unwrap();
    assert_eq!(body_hash(&m), v["hash"].as_str().unwrap());
    assert_eq!(m.value_nanoton, 10_012_076_336, "as for the license");

    // What GameSale refuses with the whole purchase is not built: the payer
    // in the report or as a curator (427), nine lines or 0 bytes, five
    // curators or a weight of 0 or above the unit (429).
    let good = f.clone();
    f.report[3] = line(0x44, 5);
    assert!(message(&f, c).unwrap_err().contains("Плательщик"));
    f = good.clone();
    f.curators[2] = curator(0x44);
    assert!(message(&f, c).unwrap_err().contains("Плательщик"));
    f = good.clone();
    f.report.push(line(0x59, 5));
    assert!(message(&f, c).is_err());
    f = good.clone();
    f.report[0].size = 0;
    assert!(message(&f, c).is_err());
    f = good.clone();
    f.curators.push(curator(0x78));
    assert!(message(&f, c).is_err());
    for weight in [0, 10_001] {
        f = good.clone();
        f.curators[0].weight = weight;
        assert!(message(&f, c).is_err(), "{weight}");
    }

    // An invoice of `invoice.json`: its Purchase body and its value.
    let invoices = spec("invoice.json");
    let paid = &invoices["paid"][0];
    let mut f = facts(Goods::License, 2 * GRAM);
    f.query_id = paid["queryId"].as_str().unwrap().parse().unwrap();
    let signature: [u8; 64] = hex::decode(paid["signature"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    f.invoice = Some((cell(&paid["invoice"]), signature));
    let m = message(&f, c).unwrap();
    assert_eq!(body_hash(&m), paid["purchase"]["hash"].as_str().unwrap());
    assert_eq!(m.value_nanoton, 2_012_076_336);
}

/// `pay_invoice` (§7.3) on `spec/vectors/ton/invoice.json`: the checks with
/// the channel's record, its proven `invoiceKey`, the time and the payer;
/// every invoice the contract refuses is `BAD_ARGS` before any window.
#[test]
fn invoice_vectors_pass_the_checks_of_pay_invoice() {
    let v = spec("invoice.json");
    let now: u32 = v["now"].as_u64().unwrap() as u32;
    let key =
        BigUint::parse_bytes(v["testKey"]["publicKey"].as_str().unwrap().as_bytes(), 16).unwrap();
    let address = |v: &Value| TonAddress::from_hex_str(v.as_str().unwrap()).unwrap();
    let signature = |v: &Value| -> [u8; 64] {
        hex::decode(v["signature"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap()
    };
    let sale = address(&v["sale"]);
    let mut licenses = 0;
    for case in v["paid"].as_array().unwrap() {
        let name = case["case"].as_str().unwrap();
        let payer = address(&case["payer"]);
        let invoice = check_invoice(
            &cell(&case["invoice"]),
            &signature(case),
            &sale,
            &key,
            &payer,
            now,
        )
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let query: u64 = case["queryId"].as_str().unwrap().parse().unwrap();
        let receipt_key = invoice.key(query).unwrap();
        assert_eq!(
            format!("{receipt_key:064x}"),
            case["key"].as_str().unwrap(),
            "{name}"
        );
        assert_eq!(
            crate::core::sdk_host::key_bytes(&receipt_key)
                .map(hex::encode)
                .as_deref(),
            case["key"].as_str(),
            "{name}: the key pay_invoice answers"
        );
    }
    for case in v["refused"].as_array().unwrap() {
        let name = case["case"].as_str().unwrap();
        let (record, invoice_key) = match case["record"].as_str().unwrap() {
            "invoicesOff" => (address(&v["invoicesOff"]), BigUint::ZERO),
            _ => (sale.clone(), key.clone()),
        };
        let failure = check_invoice(
            &cell(&case["invoice"]),
            &signature(case),
            &record,
            &invoice_key,
            &address(&case["payer"]),
            now,
        )
        .unwrap_err();
        assert_eq!(
            failure.sdk_code(),
            dodged_sdk_proto::error::BAD_ARGS,
            "{name}"
        );
        // 428: a hot invoice key does not sell the license.
        if case["exitCode"] == 428 {
            licenses += 1;
            assert!(
                failure
                    .message()
                    .contains("лицензия продаётся только по цене игры"),
                "{name}: {}",
                failure.message()
            );
        }
    }
    assert_eq!(licenses, 1, "the vector of an invoice with item 0");
}

/// The text rule (§1.5) for `meta.title`: a signed title with a hidden
/// character is refused, not cleaned.
#[test]
fn a_signed_title_with_a_hidden_character_is_refused() {
    use ed25519_dalek::{Signer, SigningKey};
    let signer = SigningKey::from_bytes(&[7; 32]); // the PUBLIC test key of invoice.json
    let invoice_key = BigUint::from_bytes_be(signer.verifying_key().as_bytes());
    let sale = account(0x39);
    let payer = account(0x44);
    for (title, ok) in [
        ("Меч", true),
        ("Меч\u{202e}ьлетсыв", false),
        ("a\u{200b}b", false),
    ] {
        let cell = test_invoice(&sale, 7, GRAM, None, 1_900_000_600, Some(title));
        let signature = signer.sign(cell.cell_hash().as_slice()).to_bytes();
        let result = check_invoice(
            &cell,
            &signature,
            &sale,
            &invoice_key,
            &payer,
            1_900_000_000,
        );
        assert_eq!(result.is_ok(), ok, "{title:?}: {result:?}");
        if ok {
            assert_eq!(result.unwrap().title.as_deref(), Some(title));
        }
    }
    // A link in the title: the invoice stands, the window names the item.
    let cell = test_invoice(&sale, 7, GRAM, None, 1_900_000_600, Some("Меч: example.com"));
    let signature = signer.sign(cell.cell_hash().as_slice()).to_bytes();
    let invoice = check_invoice(&cell, &signature, &sale, &invoice_key, &payer, 1_900_000_000);
    assert_eq!(invoice.expect("a link in the title").title, None);
}

/// An `Invoice` cell (§3.3) for the tests and the testnet stand.
pub(crate) fn test_invoice(
    sale: &TonAddress,
    item: u64,
    amount: u128,
    payer: Option<&TonAddress>,
    valid_until: u32,
    title: Option<&str>,
) -> ArcCell {
    use tonlib_core::cell::CellBuilder;
    let meta = title.map(|t| {
        let mut b = CellBuilder::new();
        b.store_slice(t.as_bytes()).unwrap();
        std::sync::Arc::new(b.build().unwrap())
    });
    let mut b = CellBuilder::new();
    b.store_u32(32, 0x47504932).unwrap();
    b.store_address(sale).unwrap();
    b.store_uint(256, &BigUint::from(item)).unwrap();
    b.store_coins(&BigUint::from(amount)).unwrap();
    match payer {
        Some(payer) => b.store_address(payer).unwrap(),
        None => b.store_u8(2, 0).unwrap(),
    };
    b.store_u32(32, valid_until).unwrap();
    b.store_bit(false).unwrap();
    b.store_ref_cell_optional(meta.as_ref()).unwrap();
    std::sync::Arc::new(b.build().unwrap())
}

/// The player's answer to the payment windows of this test's thread.
fn answer(yes: bool) {
    crate::core::sign::TEST_ANSWER.set(Some(Box::new(move |_| yes.then_some(()))));
}

#[test]
fn nothing_is_sent_before_the_window_is_confirmed() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameKey([0x31; 32]);
    let mut f = facts(Goods::License, GRAM / 10);
    answer(false);
    let refused = pay_with(game, None, || Ok(f.clone()));
    assert_eq!(refused.unwrap_err(), Failure::Refused);
    assert_eq!(
        Failure::Refused.sdk_code(),
        dodged_sdk_proto::error::NO_CONSENT
    );
    // 30 s without a window for this game; no reads either.
    crate::core::sign::TEST_ANSWER.set(Some(Box::new(|_| panic!("window"))));
    let paused = pay_with(game, None, || panic!("read"));
    assert!(matches!(
        paused.unwrap_err(),
        Failure::Busy(Busy::Paused(_))
    ));

    // Confirmed: one message of the exact value goes to the signature. This
    // test has no wallet, so it stops there: nothing is sent, and the
    // settings stay as they were.
    let other = GameKey([0x32; 32]);
    let settings = Settings {
        seeder_wallet: Some(account(0x5a).to_hex()),
    };
    save_settings(dir.path(), &settings).unwrap();
    f.curators = vec![curator(0x62)];
    assert_eq!(message(&f, constants()).unwrap().value_nanoton, 112_076_336);
    answer(true);
    let unsigned = pay_with(other, None, || Ok(f.clone()));
    assert!(matches!(unsigned.unwrap_err(), Failure::Unavailable(why) if why.contains("Кошелёк")));
    assert_eq!(load_settings(dir.path()), settings);

    // An invoice that expires while the window is open is not sent.
    let mut f = facts(
        Goods::Invoice(Invoice {
            sale: account(0x39),
            item: 7u32.into(),
            amount: GRAM.into(),
            payer: None,
            valid_until: 1,
            repeatable: false,
            title: None,
        }),
        GRAM,
    );
    f.invoice = None;
    answer(true);
    let late = pay_with(GameKey([0x33; 32]), None, || Ok(f.clone()));
    assert!(matches!(late.unwrap_err(), Failure::Invalid(_)));
}

/// `payment.json` of a version that asked about the network share or kept
/// an inviter is read: those are dropped, the seeder wallet stays.
#[test]
fn settings_of_an_earlier_version_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let old = serde_json::json!({
        "networkShare": "seeder",
        "referrer": account(0x63).to_hex(),
        "tipWallet": account(0x5a).to_hex(),
    });
    std::fs::write(dir.path().join("payment.json"), old.to_string()).unwrap();
    let settings = load_settings(dir.path());
    assert_eq!(seeder_wallet(dir.path()), Some([0x5a; 32]));
    save_settings(dir.path(), &settings).unwrap();
    let saved = std::fs::read_to_string(dir.path().join("payment.json")).unwrap();
    assert!(!saved.contains("networkShare") && !saved.contains("referrer"));
    // The wallet is written under its name of today.
    assert!(saved.contains("seederWallet") && !saved.contains("tipWallet"));
}

/// A damaged `payment.json` is not lost silently:
/// it reads as empty settings and its bytes stay beside it as `.bad`. So
/// does a damaged journal of seeders.
#[test]
fn settings_that_are_damaged_are_kept_as_bad() {
    let dir = tempfile::tempdir().unwrap();
    let damaged = br#"{"referrer":"0:63"#;
    std::fs::write(dir.path().join("payment.json"), damaged).unwrap();
    assert_eq!(load_settings(dir.path()), Settings::default());
    let kept = std::fs::read(dir.path().join("payment.json.bad")).unwrap();
    assert_eq!(kept, damaged);
    std::fs::write(journal_path(dir.path()), b"not json").unwrap();
    assert!(load_journal(dir.path()).games.is_empty());
    assert!(dir.path().join("payment-providers.json.bad").exists());
}

/// S3: a game that does not let its windows be hidden (it processes no
/// messages) gets no payment window — the payment fails with a text for the
/// game, nothing is asked or read from the wallet — and the game is not left
/// suspended.
#[test]
fn a_game_whose_windows_stay_gets_no_payment_window() {
    with_probe(true, |probe| {
        let process = probe.game();
        assert!(process.pause().is_none(), "its window stays on the screen");
        let before = probe.ticks();
        wait("the game runs again", &|| probe.ticks() > before + 5);

        let f = facts(Goods::License, GRAM / 10);
        crate::core::sign::TEST_ANSWER.set(Some(Box::new(|_| panic!("a window was shown"))));
        let failed = pay_with(GameKey([0x34; 32]), Some(&process), || Ok(f));
        let failure = failed.unwrap_err();
        assert_eq!(failure, Failure::Unavailable(NOT_HIDDEN.into()));
        assert_eq!(failure.sdk_code(), dodged_sdk_proto::error::UNAVAILABLE);
        assert!(failure.message().contains("окна игры не удалось скрыть"));
        let before = probe.ticks();
        wait("the game runs after the refusal", &|| {
            probe.ticks() > before + 5
        });
        // It waits like a refused game: no reads and no window for 30 s.
        let again = pay_with(GameKey([0x34; 32]), Some(&process), || panic!("read"));
        assert!(matches!(again.unwrap_err(), Failure::Busy(Busy::Paused(_))));
    });
}

/// A reason the player can fix (not enough GRAM, the record off sale, no
/// network) is told to the player by the launcher when a game asked for the
/// payment — the game gets a code only — and the game then waits as after a
/// refused window. The launcher's own purchase gets the text back: its page
/// shows it, and no window opens.
#[test]
fn a_fixable_reason_of_a_games_payment_is_shown_by_the_launcher() {
    let why = "Недостаточно GRAM: нужно 1 и комиссия кошелька, на счёте 0.";
    let fails = || Err(Failure::Player(why.into()));
    crate::core::sign::TEST_ANSWER.set(Some(Box::new(|_| panic!("a window was shown"))));
    let own = pay_with(GameKey([0x35; 32]), None, fails);
    assert_eq!(own.unwrap_err(), Failure::Player(why.into()));
    with_probe(false, |probe| {
        let process = probe.game();
        let shown = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = shown.clone();
        crate::core::sign::TEST_ANSWER.set(Some(Box::new(move |text| {
            seen.borrow_mut().push(text.to_owned());
            Some(())
        })));
        let game = GameKey([0x36; 32]);
        let failed = pay_with(game, Some(&process), fails).unwrap_err();
        assert_eq!(failed.sdk_code(), dodged_sdk_proto::error::UNAVAILABLE);
        assert_eq!(failed.message(), why);
        assert_eq!(*shown.borrow(), [why]);
        // No second notice at once: the game waits like a refused one.
        let again = pay_with(game, Some(&process), || panic!("read"));
        assert!(matches!(again.unwrap_err(), Failure::Busy(Busy::Paused(_))));
        assert_eq!(shown.borrow().len(), 1);
    });
}

// ---- testnet stands of step L4 (`#[ignore]`, real test GRAM) ----
// Game A of `contracts/.deploy/open-1-testnet.json` (`gameId` 1, 0.1 GRAM)
// has the PUBLIC test invoice key of `spec/vectors/ton/invoice.json` (seed
// `07…07`): anyone can sign invoices for it, which is what a stand needs.

use crate::core::wallet_commands::tests::{e2e_wallet, e2e_wallet_in};
use crate::ton_reads::tests::{explorer, last_transactions, wait_for};

/// The stand answers the payment windows of its thread: it prints the text
/// and confirms (an amount above the threshold counts as typed).
fn stand_answers() {
    crate::core::sign::TEST_ANSWER.set(Some(Box::new(|text| {
        println!("---- payment window ----\n{text}\n------------------------");
        Some(())
    })));
}

fn change(before: u128, after: u128) -> String {
    if after >= before {
        format!("+{}", gram(after - before))
    } else {
        format!("-{}", gram(before - after))
    }
}

struct NoTickets;
impl dodged_sdk_proto::Broker for NoTickets {
    fn persona(&mut self) -> Result<dodged_sdk_proto::Persona, u64> {
        Err(dodged_sdk_proto::error::UNAVAILABLE)
    }
    fn auth_ticket(&mut self, _: &[u8; 32], _: &[u8; 32], _: &[u8; 32]) -> Result<Vec<u8>, u64> {
        Err(dodged_sdk_proto::error::NO_ACCESS)
    }
}

/// `pay_invoice` through a real SDK channel: a 0.02 GRAM invoice of game A
/// signed with the public test key, for the e2e wallet only; the window (the
/// stand's) confirms; `check_receipt` until the receipt is proven paid.
/// `cargo test -p dodged testnet_l4_invoice -- --ignored --nocapture`
#[test]
#[ignore = "real testnet: pays a 0.02 GRAM invoice of game A through pay_invoice"]
fn testnet_l4_invoice_through_pay_invoice() -> anyhow::Result<()> {
    use dodged_sdk_proto::{get_b, get_u, method, Client, Map, Value};
    use ed25519_dalek::{Signer, SigningKey};
    let game = ton_reads::game_key_by_id(1)?;
    // 0.02 GRAM, its budget and the rent ahead of the record (≈ 0.076).
    let payer = e2e_wallet(GRAM / 10)?;
    let sale = TonAddress::new(0, tonlib_core::TonHash::from(game.0));
    let seller = ton_reads::configured(game, ton_reads::Freshness::Action)?
        .record
        .keys
        .seller_payout;
    let seller0 = ton_reads::proven_balance(&seller)?;
    let payer0 = ton_reads::proven_balance(&payer)?;
    let now = unix_now();
    let item = 0x4c34_0000_0000 + now; // a new item each run
    let amount = GRAM / 50;
    let valid = now as u32 + 900;
    let cell = test_invoice(
        &sale,
        item,
        amount,
        Some(&payer),
        valid,
        Some("Тестовый товар L4"),
    );
    let signature = SigningKey::from_bytes(&[7; 32])
        .sign(cell.cell_hash().as_slice())
        .to_bytes();
    let dir = tempfile::tempdir()?;
    // The channel: `serve` on its thread over two pipes; this thread is the game.
    let (game_read, launcher_write) = std::io::pipe()?;
    let (launcher_read, game_write) = std::io::pipe()?;
    let state = dir.path().to_owned();
    let owner = Some(payer.clone());
    let served = std::thread::spawn(move || {
        // The channel's thread is the one that shows the window.
        stand_answers();
        let journal = crate::core::sdk_host::Journal::new(None);
        let mut broker =
            crate::core::sdk_host::GameBroker::new(NoTickets, game, owner, None, &state, &journal);
        let mut limits = dodged_sdk_proto::Limits::default();
        dodged_sdk_proto::serve(
            launcher_read,
            launcher_write,
            &game.0,
            &mut broker,
            &mut limits,
        )
    });
    let mut client = Client::connect(game_read, game_write)?;
    assert_eq!(client.game_key(), Some(game.0));
    assert_eq!(
        get_u(&client.welcome, 2),
        Some(
            dodged_sdk_proto::FEATURES
                | dodged_sdk_proto::PAYMENT_FEATURES
                | dodged_sdk_proto::VIP_FEATURE
        ),
        "Welcome names the payment methods"
    );
    let started = Instant::now();
    // The nonce is the game's: it saved it before the call.
    let nonce = now ^ 0x4c34_0000_0000_0000;
    let pay = Map::from([
        (1, Value::B(dodged_ton::to_boc(&cell)?)),
        (2, Value::B(signature.to_vec())),
        (3, Value::U(nonce)),
    ]);
    let key = match client.call(method::PAY_INVOICE, pay.clone())? {
        Ok(map) => {
            assert_eq!(get_u(&map, 2), Some(nonce), "{{2: nonce}} is the game's");
            get_b(&map, 1).expect("{1: receiptKey}").to_vec()
        }
        Err(code) => anyhow::bail!("pay_invoice: error {code}"),
    };
    println!(
        "pay_invoice -> key {} in {:.1} s",
        hex::encode(&key),
        started.elapsed().as_secs_f64()
    );
    assert_eq!(
        BigUint::from_bytes_be(&key),
        BigUint::from(item),
        "a one-time invoice: key = item"
    );
    wait_for("check_receipt: paid", || {
        match client.call(
            method::CHECK_RECEIPT,
            Map::from([(1, Value::B(key.clone()))]),
        )? {
            Ok(map) => Ok(map.get(&1) == Some(&Value::Bool(true))),
            Err(code) => anyhow::bail!("check_receipt: error {code}"),
        }
    })?;
    // The same call again, as after a lost reply: the receipt is paid, so
    // the key comes back at once — no window, nothing sent.
    let again = Instant::now();
    let repeated = client.call(method::PAY_INVOICE, pay)?;
    let repeated =
        repeated.map_err(|code| anyhow::anyhow!("repeated pay_invoice: error {code}"))?;
    assert_eq!(get_b(&repeated, 1), Some(&key[..]));
    assert_eq!(get_u(&repeated, 2), Some(nonce));
    println!(
        "paid already -> the key in {:.1} s",
        again.elapsed().as_secs_f64()
    );
    // An invoice of another record than the channel's: BAD_ARGS, no window.
    let other = test_invoice(&account(0x5a), item, amount, Some(&payer), valid, None);
    let other_sig = SigningKey::from_bytes(&[7; 32])
        .sign(other.cell_hash().as_slice())
        .to_bytes();
    let refused = client.call(
        method::PAY_INVOICE,
        Map::from([
            (1, Value::B(dodged_ton::to_boc(&other)?)),
            (2, Value::B(other_sig.to_vec())),
        ]),
    )?;
    assert_eq!(refused, Err(dodged_sdk_proto::error::BAD_ARGS));
    drop(client);
    served.join().unwrap()?;
    let receipt = ton_reads::family().receipt(&sale, &payer, &BigUint::from(item))?;
    println!("receipt {}", explorer(&receipt));
    for link in last_transactions(&payer, 2)? {
        println!("payer transaction {link}");
    }
    let (seller1, payer1) = (
        ton_reads::proven_balance(&seller)?,
        ton_reads::proven_balance(&payer)?,
    );
    println!(
        "payer {} -> {} ({}), seller {}",
        gram(payer0),
        gram(payer1),
        change(payer0, payer1),
        change(seller0, seller1)
    );
    // Without a report and a curator the seller takes S and what nobody
    // took of the network share: the whole payment.
    let c = constants();
    let min = ton_reads::prices()?.min_payout(c);
    let s = dodged_ton::split::split(c, &min, &amount.into(), &[], &[]);
    let expected = nano(&(&s.seller + &s.rest));
    assert_eq!(expected, amount);
    // … less the storage debt of the seller's wallet.
    let got = seller1 - seller0;
    assert!(
        got <= expected && expected - got < GRAM / 1000,
        "seller {}",
        gram(got)
    );
    // The exact value was sent, so the only change is the unspent budget.
    let value = PurchaseValue::new(
        ton_reads::family(),
        &ton_reads::prices()?,
        &amount.into(),
        &BigUint::ZERO,
    );
    assert!(payer0 - payer1 > amount && payer0 - payer1 < nano(&value.total()));
    Ok(())
}

/// `Purchase(Access)` of game A by a new wallet with a download report of
/// one seeder of the journal: the exact value, `S` and the seeder's share
/// (§3.5) on chain as `split` counts them at the proven prices; no profile
/// is deployed by a purchase.
/// The wallet is `%TEMP%\dodged-e2e-wallet-l4`; the first run names it to fund.
/// `cargo test -p dodged testnet_l4_access -- --ignored --nocapture`
#[test]
#[ignore = "real testnet: buys game A (0.1 GRAM) with a report"]
fn testnet_l4_access_with_a_report() -> anyhow::Result<()> {
    const TIP: &str = "0:18f7dd97d3a83379df4f18d429cc77ccd7d3fccf3fbb4bc3501dee2cc93a035c";
    let game = ton_reads::game_key_by_id(1)?;
    let dir = std::env::temp_dir().join("dodged-e2e-wallet-l4");
    // 0.1 GRAM, its budget and the rent ahead of the record (≈ 0.156).
    let buyer = e2e_wallet_in(&dir, GRAM / 5)?;
    let sale = TonAddress::new(0, tonlib_core::TonHash::from(game.0));
    let tip = TonAddress::from_hex_str(TIP)?;
    let seller = ton_reads::configured(game, ton_reads::Freshness::Action)?
        .record
        .keys
        .seller_payout;
    if ton_reads::license(game, &buyer)?.paid {
        println!("the license of A is paid already: no new purchase");
    } else {
        let parties = [&buyer, &seller, &tip];
        let before: Vec<u128> = parties
            .iter()
            .map(|a| ton_reads::proven_balance(a))
            .collect::<anyhow::Result<_>>()?;
        let state = tempfile::tempdir()?;
        // A seeder of A in the journal: 100 MiB for its wallet. The payment
        // checks the wallet itself (a proven read) before it reports it.
        let mut journal = Journal::default();
        let by = DeliveredBy {
            endpoint_id: [0x7e; 32],
            bytes: 100 << 20,
            tip_wallet: Some(tip.hash_part.as_slice().try_into()?),
        };
        merge(&mut journal, game, &[by], unix_now());
        dodged_core::atomic_json(&journal_path(state.path()), &journal)?;
        stand_answers();
        let paid = pay_in(game, Pay::License, None, state.path())
            .map_err(|e| anyhow::anyhow!(e.message()))?;
        println!("Purchase(Access) {}", paid.hash);
        wait_for(
            "license paid",
            || Ok(ton_reads::license(game, &buyer)?.paid),
        )?;
        std::thread::sleep(Duration::from_secs(20)); // the shares land
        let after: Vec<u128> = parties
            .iter()
            .map(|a| ton_reads::proven_balance(a))
            .collect::<anyhow::Result<_>>()?;
        for (name, (a, b)) in ["buyer", "seller", "seeder"]
            .iter()
            .zip(before.iter().zip(&after))
        {
            println!("{name}: {} -> {} ({})", gram(*a), gram(*b), change(*a, *b));
        }
        // The split of the price at the proven prices, one line in the
        // report: S 0.085 to the seller, the seeder takes the whole 0.015.
        let c = constants();
        let prices = ton_reads::prices()?;
        let min = prices.min_payout(c);
        let (_, price) = ton_reads::listed(game, dodged_ton::lite::pool::Freshness::Action)?;
        let s = dodged_ton::split::split(c, &min, &price, &[], &[100 << 20]);
        println!("split at minPayout {}: {s:?}", gram(nano(&min)));
        let got = |i: usize| after[i].saturating_sub(before[i]);
        // A share as it arrived: less the storage debt of the wallet.
        let arrived = |i: usize, share: &BigUint| {
            let share = nano(share);
            got(i) <= share && share - got(i) < GRAM / 1000
        };
        assert!(arrived(1, &(&s.seller + &s.rest)), "seller: S and the rest");
        assert!(
            s.lines[0] >= min && arrived(2, &s.lines[0]),
            "seeder: its line"
        );
        // The exact value was sent: the buyer spends the price and a part of
        // the budget; the unspent budget came back with the one `Excess`.
        let value = PurchaseValue::new(ton_reads::family(), &prices, &price, &BigUint::ZERO);
        let spent = before[0] - after[0];
        assert!(
            spent > nano(&price) && spent < nano(&value.total()),
            "spent {}",
            gram(spent)
        );
        let pass = ton_reads::vip_pass_at(&buyer, ton_reads::Freshness::Action)?.0;
        assert!(
            matches!(pass, dodged_ton::providers::VipPass::Absent),
            "a purchase deploys no VipPass"
        );
    }
    println!("buyer {}", explorer(&buyer));
    println!(
        "license {}",
        explorer(&ton_reads::family().receipt(&sale, &buyer, &BigUint::ZERO)?)
    );
    for link in last_transactions(&buyer, 3)? {
        println!("buyer transaction {link}");
    }
    Ok(())
}

/// `Purchase(Access)` of record U, priced in dollars, by a new wallet: the
/// Purchase goes in a `Quote` to the UsdRate with the ceiling as
/// `expectedPrice`; the record charges `usdToGram` at the rate of `Priced`,
/// never above the ceiling, the change comes back and the license is paid.
/// Record U is the newest one priced in dollars (`e2e-testnet.mjs`).
/// The wallet is `%TEMP%\dodged-e2e-wallet-usd`; the first run names it to fund.
/// `cargo test -p dodged testnet_usd_access -- --ignored --nocapture`
#[test]
#[ignore = "real testnet: buys record U (a price in dollars) through the UsdRate"]
fn testnet_usd_access_through_the_rate_within_the_ceiling() -> anyhow::Result<()> {
    let count = ton_reads::game_count()?;
    let usd = |id: u64| -> anyhow::Result<Option<GameKey>> {
        let game = ton_reads::game_key_by_id(id)?;
        let Ok(read) = ton_reads::configured(game, ton_reads::Freshness::Display) else {
            return Ok(None);
        };
        let priced = *read.record.effective_price_usd(read.at) != BigUint::ZERO;
        Ok((priced && read.record.listed && read.record.current.is_some()).then_some(game))
    };
    let mut found = None;
    for id in (0..count).rev() {
        if let Some(game) = usd(id)? {
            found = Some((id, game));
            break;
        }
    }
    let (id, game) = found.ok_or_else(|| anyhow::anyhow!("no record priced in dollars"))?;
    let dir = std::env::temp_dir().join("dodged-e2e-wallet-usd");
    let buyer = e2e_wallet_in(&dir, GRAM / 4)?;
    let sale = TonAddress::new(0, tonlib_core::TonHash::from(game.0));
    let read = ton_reads::configured(game, ton_reads::Freshness::Action)?;
    let (record, at) = (read.record, read.at);
    let rate = ton_reads::usd_rate(ton_reads::Freshness::Action)?.value.last_rate;
    let fallback = record.effective_price(at).clone();
    let est = record.price_at(at, &rate);
    let cap = dodged_ton::usd_rate::ceiling(&est, &fallback);
    println!(
        "record №{id}: {} micro-USD₮, fallback {}, lastRate {rate}: ≈ {}, ceiling {}",
        record.effective_price_usd(at),
        gram(nano(&fallback)),
        gram(nano(&est)),
        gram(nano(&cap))
    );
    if ton_reads::license(game, &buyer)?.paid {
        println!("the license of U is paid already: no new purchase");
    } else {
        let parties = [&buyer, &record.keys.seller_payout];
        let before: Vec<u128> = parties
            .iter()
            .map(|a| ton_reads::proven_balance(a))
            .collect::<anyhow::Result<_>>()?;
        let state = tempfile::tempdir()?;
        stand_answers();
        let paid = pay_in(game, Pay::License, None, state.path())
            .map_err(|e| anyhow::anyhow!(e.message()))?;
        println!("Quote(Purchase(Access)) {}", paid.hash);
        wait_for(
            "license paid",
            || Ok(ton_reads::license(game, &buyer)?.paid),
        )?;
        std::thread::sleep(Duration::from_secs(20)); // the change lands
        let after: Vec<u128> = parties
            .iter()
            .map(|a| ton_reads::proven_balance(a))
            .collect::<anyhow::Result<_>>()?;
        for (name, (a, b)) in ["buyer", "seller"].iter().zip(before.iter().zip(&after)) {
            println!("{name}: {} -> {} ({})", gram(*a), gram(*b), change(*a, *b));
        }
        // The buyer spent the price at the rate of the moment and a part of
        // the fees: never more than the ceiling and the fees, and the change
        // came back (less than all that was sent left).
        let spent = before[0] - after[0];
        let prices = ton_reads::prices()?;
        let fees = PurchaseValue::new(ton_reads::family(), &prices, &cap, &BigUint::ZERO).gas;
        let quote = dodged_ton::fees::rate_fees(ton_reads::family(), &prices);
        let sent = nano(&(&cap + &fees + &quote));
        assert!(
            spent < sent + GRAM / 100,
            "spent {} of {} sent",
            gram(spent),
            gram(sent)
        );
        // The seller took S of a price within the corridor of the fallback.
        let got = after[1].saturating_sub(before[1]);
        assert!(
            got > 0 && BigUint::from(got) <= cap,
            "seller {}",
            gram(got)
        );
        // At least S (85 %) of half the fallback, less the storage debt.
        assert!(BigUint::from(got + GRAM / 1000) >= &fallback * 85u8 / 200u8);
    }
    println!("buyer {}", explorer(&buyer));
    println!(
        "license {}",
        explorer(&ton_reads::family().receipt(&sale, &buyer, &BigUint::ZERO)?)
    );
    for link in last_transactions(&buyer, 3)? {
        println!("buyer transaction {link}");
    }
    Ok(())
}

/// The checks of a curator's payout address: not the payer, not its own
/// record, not what the proven read refuses; a failed check skips it.
#[test]
fn curators_are_refused_by_the_payout_rules() {
    let (payer, key) = (account(0x44), GameKey([0x70; 32]));
    let sale = crate::releases::sale(key);
    let unread = |_: &TonAddress| -> anyhow::Result<bool> { panic!("read") };
    assert_eq!(
        curator_accepted(account(0x62), key, &payer, |_| Ok(true)),
        Some(account(0x62))
    );
    assert_eq!(curator_accepted(sale, key, &payer, unread), None);
    assert_eq!(curator_accepted(payer.clone(), key, &payer, unread), None);
    assert_eq!(
        curator_accepted(account(0x62), key, &payer, |_| Ok(false)),
        None
    );
    assert_eq!(
        curator_accepted(account(0x62), key, &payer, |_| anyhow::bail!("нет связи")),
        None
    );
}
