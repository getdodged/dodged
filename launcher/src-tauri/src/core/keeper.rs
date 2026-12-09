//! Background keeper for permissionless TON external messages:
//!
//! 1. Closes overdue `UsdRate` quote requests — anybody's, not only this
//!    account's — with `Flush`, an external message whose gas the request
//!    itself pays (§3.14): after `EARLY_TTL` when its votes already give a
//!    rate, else after `PENDING_TTL`.
//! 2. Writes the DHT bootstrap nodes of this wallet's live places on the
//!    `Board` (policy §5) with `SetNodes`, signed by the phrase's node key
//!    (`Propose.nodeKey`) whose gas the Board pays.
//! 3. Maintains this wallet's active 30-day `VipPass` escrow (`§3.13`):
//!    updates its bps payout plan via external `UpdatePlan` (signed by
//!    `vipKey`, no wallet key and no window) and triggers own `Distribute`
//!    immediately at `until`.
//! 4. When sharing mode is enabled, discovers other players' `VipPass` escrows
//!    decentralized from Treasury `Fee` history (`state/keeper.json`, zero
//!    central server) and triggers permissionless `Distribute` after the 24 h
//!    grace window (earning `keeperReward()` = `minPayout()`).
//!
//! A pass signs nothing with the wallet and shows no window. Everything it
//! reads is proven; a message that is not due is refused by the contract itself.

use crate::core::payment::seeder_wallet;
use crate::core::sdk_host::note_vip;
use crate::core::support::{
    known_vip, notify_vip_updated, observe_vip, sync_plan, try_own_distribute, KnownVip,
};
use crate::core::wallet_commands::{wallet, wallet_address};
use crate::delivery::Delivery;
use crate::ton_reads::{self, Freshness};
use dodged_ton::board::{Board, BoardState, Proposal};
use dodged_ton::providers::{Cursor, VipPass};
use dodged_ton::read::Fee;
use dodged_ton::Family;
use num_bigint::BigUint;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};
use tonlib_core::TonAddress;

/// Requests of the UsdRate flushed in one pass.
const MAX_CLOSED: usize = 16;
/// The nodes of a place are written anew when they are this old, seconds.
const NODES_AGE: u32 = 7 * 86_400;
/// Non-VIP accounts skip hourly `VipPass` reads for 24 h once proven closed.
const CLOSED_VIP_TTL: u64 = 86_400;

/// Stranger-VIP keeper discovery and distribution bounds (`state/keeper.json`).
const KEEPER_FILE: &str = "keeper.json";
const FEES_READ: usize = 256;
const MAX_TRACKED_PASSES: usize = 4_096;
const MAX_STRANGER_CHECKS: usize = 8;
/// Evict a permanently failing stranger pass after this many failed attempts (~8 d).
const MAX_STRANGER_STRIKES: u8 = 10;
/// Deterministic per-`(keeper, pass)` spread after the 24 h grace window (30 min)
/// so network keepers do not all broadcast `Distribute` in the same second.
const KEEPER_JITTER_SECS: u32 = 1_800;
/// Consecutive `rest` cursor read failures before dropping pruned old history.
static REST_FAILURES: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

const FIRST_PASS: Duration = Duration::from_secs(10);
const RETRY_PASS: Duration = Duration::from_secs(300);
const PASS_EVERY: Duration = Duration::from_secs(3_600);
/// The extra pass after a `Quote` of this account (or VIP expiry) comes this
/// long after the deadline so the block time has crossed it cleanly.
const AFTER_TTL: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExtraKind {
    Flush,
    Vip,
}

/// The extra passes asked for, by when; the keeper's thread waits on them.
static EXTRA: (Mutex<Vec<(Instant, ExtraKind)>>, Condvar) =
    (Mutex::new(Vec::new()), Condvar::new());
/// Set when a wallet is newly created/imported/confirmed so the keeper checks
/// Board places and VIP immediately without waiting an hour.
static WAKE_OWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Set when a game stops or VIP UI detects an ended escrow period so own VIP
/// plan/distribution runs promptly without waiting an hour.
static WAKE_VIP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a `Quote` of `payer` to `target` still waits on the UsdRate
/// `state`: a second one would be refused by the target (a paid license
/// gives a `Refund`, a taken place 438) and lose its gas and `rateFees()`.
pub(crate) fn quote_waiting(
    state: &dodged_ton::usd_rate::UsdRateState,
    payer: &TonAddress,
    target: &TonAddress,
) -> bool {
    (state.pending.iter()).any(|p| p.payer == *payer && p.target == *target)
}

/// The keeper's thread: the first pass shortly after start, then one an
/// hour (or after [`RETRY_PASS`] when a pass could not reach TON). `delivery`
/// names the DHT nodes for the Board and whether sharing mode is active.
pub(crate) fn run(delivery: Delivery) {
    std::thread::sleep(FIRST_PASS);
    loop {
        let wait = if pass(&delivery) {
            PASS_EVERY + crate::work::jitter(60)
        } else {
            RETRY_PASS
        };
        // Till the next pass, the extra ones a Quote, wallet change, or game stop asked for.
        let regular = Instant::now() + wait;
        while let Some(kind) = wait_wake(regular) {
            match kind {
                Wake::Flush => ton_reads::in_background(|| {
                    let _ = ton_reads::forget_head();
                    if let Err(error) = flush() {
                        eprintln!("the requests of the UsdRate are not flushed: {error:#}");
                    }
                }),
                Wake::Own => ton_reads::in_background(|| {
                    if let Err(error) = nodes(&delivery, true) {
                        eprintln!(
                            "the nodes of the places on the Board are not written: {error:#}"
                        );
                    }
                    if let Err(error) = own_vip(true) {
                        eprintln!("own VipPass sync failed: {error:#}");
                    }
                }),
                Wake::Vip(force_refresh) => ton_reads::in_background(|| {
                    if let Err(error) = own_vip(force_refresh) {
                        eprintln!("own VipPass sync failed: {error:#}");
                    }
                }),
            }
        }
    }
}

/// Wakes the keeper immediately to check this newly imported/confirmed
/// account's Board places and VIP pass without waiting for the hourly pass.
pub(super) fn wake_own() {
    WAKE_OWN.store(true, std::sync::atomic::Ordering::Release);
    let (extra, woken) = &EXTRA;
    if let Ok(_guard) = extra.lock() {
        woken.notify_all();
    }
}

/// Wakes the keeper to check this wallet's active/closing `VipPass` (after a
/// game stops or when the UI observes an ended escrow period).
pub(crate) fn wake_vip() {
    WAKE_VIP.store(true, std::sync::atomic::Ordering::Release);
    let (extra, woken) = &EXTRA;
    if let Ok(_guard) = extra.lock() {
        woken.notify_all();
    }
}

/// Schedules a forced-head `own_vip` check `secs` from now (e.g. after `BuyVip`
/// or `Distribute` broadcast so block inclusion is observed without polling).
pub(super) fn wake_vip_after(secs: u64) {
    extra_at(Instant::now() + Duration::from_secs(secs), ExtraKind::Vip);
}

/// After a `Quote` of this account went or may have gone (`sign::quoted`,
/// the one caller): one extra `Flush` pass when its request may first be
/// closed (`EARLY_TTL`, when its votes give a rate), so a source that stays
/// silent delays the payment by that and not by up to an hour more; a
/// request not due then gets one more at its time ([`own_left`]).
pub(super) fn flush_after_quote() {
    extra_at(
        extra_pass(Instant::now(), ton_reads::family().usd_rate.early_ttl),
        ExtraKind::Flush,
    );
}

/// Asks for an extra pass of `kind` at `at` (deduplicating nearby VIP alarms).
fn extra_at(at: Instant, kind: ExtraKind) {
    let (extra, woken) = &EXTRA;
    if let Ok(mut extra) = extra.lock() {
        if kind == ExtraKind::Vip
            && extra.iter().any(|(t, k)| {
                *k == ExtraKind::Vip
                    && t.saturating_duration_since(at)
                        .max(at.saturating_duration_since(*t))
                        < Duration::from_secs(60)
            })
        {
            return;
        }
        extra.push((at, kind));
        woken.notify_all();
    }
}

/// When the extra pass for a request `ttl` seconds from being due comes.
fn extra_pass(from: Instant, ttl: u32) -> Instant {
    from + Duration::from_secs(u64::from(ttl)) + AFTER_TTL
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wake {
    Flush,
    Own,
    /// `true` forces a fresh TON head (scheduled expiry / post-tx check).
    Vip(bool),
}

/// Sleeps till `regular`, a wallet/VIP wake, or an extra pass due before
/// `regular`; returns `None` when the regular pass is due.
fn wait_wake(regular: Instant) -> Option<Wake> {
    let (extra, woken) = &EXTRA;
    let Ok(mut guard) = extra.lock() else {
        std::thread::sleep(regular.saturating_duration_since(Instant::now()));
        return None;
    };
    loop {
        let now = Instant::now();
        if WAKE_OWN.swap(false, std::sync::atomic::Ordering::AcqRel) {
            return Some(Wake::Own);
        }
        // Never let repeated `WAKE_VIP` signals starve the regular hourly pass
        // (which itself runs `own_vip` alongside `flush`, `nodes`, and `strangers`).
        if now >= regular {
            WAKE_VIP.store(false, std::sync::atomic::Ordering::Release);
            return None;
        }
        if WAKE_VIP.swap(false, std::sync::atomic::Ordering::AcqRel) {
            return Some(Wake::Vip(false));
        }
        match next(&mut guard, now, regular) {
            Next::Extra(ExtraKind::Flush) => return Some(Wake::Flush),
            Next::Extra(ExtraKind::Vip) => return Some(Wake::Vip(true)),
            Next::Regular => return None,
            Next::Sleep(time) => match woken.wait_timeout(guard, time) {
                Ok((woke, _)) => guard = woke,
                Err(_) => return None,
            },
        }
    }
}

/// What the keeper's thread does at a moment.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    /// An extra pass: every one due by now is drained; Flush has priority if both due.
    Extra(ExtraKind),
    /// The regular pass.
    Regular,
    Sleep(Duration),
}

/// The next step at `now` with the extra passes `extra` asked for and the
/// regular pass at `regular`; an extra pass due after it waits for the
/// next round.
fn next(extra: &mut Vec<(Instant, ExtraKind)>, now: Instant, regular: Instant) -> Next {
    if extra.iter().any(|(at, _)| *at <= now) {
        let has_flush = extra
            .iter()
            .any(|(at, k)| *at <= now && *k == ExtraKind::Flush);
        let kind = if has_flush {
            ExtraKind::Flush
        } else {
            ExtraKind::Vip
        };
        extra.retain(|(at, k)| *at > now || *k != kind);
        return Next::Extra(kind);
    }
    if now >= regular {
        return Next::Regular;
    }
    let first = extra.iter().map(|(at, _)| *at).fold(regular, Instant::min);
    Next::Sleep(first - now)
}

/// One hourly pass: overdue `UsdRate` requests, DHT nodes of this wallet's
/// Board places, this wallet's own `VipPass`, and (when sharing mode is on)
/// stranger `VipPass` escrows past their 24 h grace window.
fn pass(delivery: &Delivery) -> bool {
    ton_reads::in_background(|| {
        // Prove one fresh head for the whole pass, running `flush()` first so
        // `Flush` always reads a brand-new head (policy §4). If any step
        // broadcasts an external message, `broadcast` drops the head on its own.
        let _ = ton_reads::forget_head();
        let mut ok = true;
        if let Err(error) = flush() {
            eprintln!("the requests of the UsdRate are not flushed: {error:#}");
            ok = false;
        }
        if let Err(error) = nodes(delivery, false) {
            eprintln!("the nodes of the places on the Board are not written: {error:#}");
        }
        if let Err(error) = own_vip(false) {
            eprintln!("own VipPass sync failed: {error:#}");
            ok = false;
        }
        if let Err(error) = strangers(delivery) {
            eprintln!("stranger VipPass keeper failed: {error:#}");
        }
        ok
    })
}

/// Sends `Flush` for every request of the UsdRate that `Flush` may close
/// at a head proven now (a cached one may be up to `DISPLAY_AGE` old and
/// show nothing due), the oldest first, at most [`MAX_CLOSED`].
fn flush() -> anyhow::Result<()> {
    let family = ton_reads::family();
    let rate = &family.usd_rate;
    let read = ton_reads::usd_rate(Freshness::Action)?;
    for id in overdue(&read.value, read.gen_utime, rate) {
        let body = dodged_ton::usd_rate::flush(id)?;
        if let Err(error) = ton_reads::send_external(&rate.address, &body) {
            eprintln!("a request of the UsdRate is not flushed: {error:#}");
        }
    }
    let wallet = wallet_address();
    if let Some(left) = wallet.and_then(|w| own_left(&read.value, read.gen_utime, rate, &w)) {
        extra_at(extra_pass(Instant::now(), left), ExtraKind::Flush);
    }
    Ok(())
}

/// The ids of the requests of `state` that `Flush` may close at the block
/// time `at` (`UsdRateState::flushable`), the oldest first, at most
/// [`MAX_CLOSED`].
fn overdue(
    state: &dodged_ton::usd_rate::UsdRateState,
    at: u32,
    rate: &dodged_ton::usd_rate::UsdRate,
) -> Vec<u64> {
    let mut ids: Vec<u64> = state.flushable(rate, at).map(|p| p.id).collect();
    ids.sort_unstable();
    ids.truncate(MAX_CLOSED);
    ids
}

/// Seconds from the block time `at` till the first request of `payer` in
/// `state` that is not due yet may be closed; none: no such request.
fn own_left(
    state: &dodged_ton::usd_rate::UsdRateState,
    at: u32,
    rate: &dodged_ton::usd_rate::UsdRate,
    payer: &TonAddress,
) -> Option<u32> {
    (state.pending.iter())
        .filter(|p| p.payer == *payer)
        .map(|p| p.flushable_from(rate))
        .filter(|due| *due > u64::from(at))
        .map(|due| u32::try_from(due - u64::from(at)).unwrap_or(u32::MAX))
        .min()
}

/// Maintains this wallet's own `VipPass`:
/// - Zero TON RPCs for 24 h once proven closed (`KnownVip::Closed`).
/// - If an open escrow period reached `until`, broadcasts own `Distribute`
///   immediately (zero keeper fee paid to strangers).
/// - If active and within 1 h of `until`, schedules an exact wake at
///   `until + 30 s`.
/// - Otherwise runs `support::sync_plan` (which pre-filters local playtime
///   before doing any extra TON RPCs).
fn own_vip(force_refresh: bool) -> anyhow::Result<()> {
    let Some(payer) = wallet_address() else {
        return Ok(());
    };
    if !force_refresh {
        if let Some(KnownVip::Closed { checked_at, .. }) = known_vip(&payer) {
            if checked_at.elapsed() < Duration::from_secs(CLOSED_VIP_TTL) {
                return Ok(());
            }
        }
    } else {
        let _ = ton_reads::forget_head();
    }

    let family = ton_reads::family();
    let (pass, at) = ton_reads::vip_pass_at(&payer, Freshness::Action)?;
    let changed = observe_vip(&payer, &pass, at);
    let active_until = pass
        .as_active()
        .filter(|p| p.open_at(at))
        .map_or(0, |p| p.until);
    note_vip(payer.clone(), active_until);
    if changed {
        notify_vip_updated();
    }

    let Some(per) = pass.as_active().and_then(|p| p.period.as_ref()) else {
        if matches!(known_vip(&payer), Some(KnownVip::PendingTx { .. })) {
            wake_vip_after(30);
        }
        return Ok(());
    };
    let pass_addr = family.vip_pass(&payer)?;
    if per.escrow > BigUint::ZERO && at >= per.until {
        match try_own_distribute(&pass_addr, &payer, per.until) {
            Ok(delay) => {
                // Schedule one follow-up check after block confirmation (without
                // emitting a premature `dodged-vip` that would spin the UI).
                wake_vip_after(delay.as_secs().max(30));
                return Ok(());
            }
            Err(err) => {
                wake_vip_after(60);
                return Err(err);
            }
        }
    }
    if at >= per.until && matches!(known_vip(&payer), Some(KnownVip::PendingTx { .. })) {
        wake_vip_after(30);
        return Ok(());
    }
    if at < per.until {
        let left = per.until.saturating_sub(at);
        if left <= 3_720 {
            extra_at(extra_pass(Instant::now(), left), ExtraKind::Vip);
        }
        let state = dodged_core::Paths::state_dir()?;
        if let Some(next_check_at) = sync_plan(&state, &payer, &pass_addr, per, at, family)? {
            if next_check_at > at && next_check_at < per.until {
                let wait = next_check_at.saturating_sub(at);
                if wait <= 3_720 {
                    extra_at(extra_pass(Instant::now(), wait), ExtraKind::Vip);
                }
            }
        }
    }
    Ok(())
}

/// Persistent state of decentralized stranger-VIP discovery (`state/keeper.json`).
/// Keyed on BOTH `treasury` and `vip_code` hash so a network switch or
/// companion `VipPass` upgrade resets cleanly without stale addresses.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct KeeperState {
    #[serde(default)]
    treasury: String,
    #[serde(default)]
    vip_code: String,
    #[serde(default)]
    cursor: Cursor,
    #[serde(default)]
    due: BTreeMap<String, DuePass>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct DuePass {
    until: u32,
    #[serde(default)]
    next_retry_at: u32,
    #[serde(default)]
    strikes: u8,
}

fn vip_code_hex(family: &Family) -> String {
    hex::encode(family.vip.code.cell_hash().as_slice())
}

fn load_keeper_state(path: &Path, family: &Family) -> KeeperState {
    let treasury = family.treasury.to_hex();
    let vip_code = vip_code_hex(family);
    dodged_core::load_json::<KeeperState>(path)
        .filter(|s| s.treasury == treasury && s.vip_code == vip_code)
        .unwrap_or(KeeperState {
            treasury,
            vip_code,
            cursor: Cursor::default(),
            due: BTreeMap::new(),
        })
}

/// Records `(pass, until)` from proven Treasury `Fee` transfers whose
/// `game_id > 0` matches `VipPass(chain0(key)) == fee.from`.
fn apply_fee_discovery(
    state: &mut KeeperState,
    family: &Family,
    fees: &[ton_reads::IncomingFee],
    now: u32,
) -> bool {
    let mut changed = false;
    for incoming in fees {
        let fee = Fee {
            query_id: 0,
            game_id: incoming.game_id,
            key: incoming.key.clone(),
        };
        let Some((pass, until)) = fee.vip_escrow(family, &incoming.from) else {
            continue;
        };
        let key = pass.to_hex();
        match state.due.get_mut(&key) {
            Some(entry) if until > entry.until => {
                entry.until = until;
                entry.next_retry_at = 0;
                entry.strikes = 0;
                changed = true;
            }
            Some(_) => {}
            None => {
                state.due.insert(
                    key,
                    DuePass {
                        until,
                        next_retry_at: 0,
                        strikes: 0,
                    },
                );
                changed = true;
            }
        }
    }
    let before = state.due.len();
    state.due.retain(|_, e| e.strikes < MAX_STRANGER_STRIKES);
    if state.due.len() != before {
        changed = true;
    }
    // Evict stale/long-expired passes first, then highest strikes, then the
    // furthest-future `until` so soonest-maturing passes are never starved by
    // newly opened 30-day VIP periods.
    let stale_cutoff = now.saturating_sub(family.vip.term);
    while state.due.len() > MAX_TRACKED_PASSES {
        let drop_key = state
            .due
            .iter()
            .max_by_key(|(_, e)| {
                let long_expired = e.until < stale_cutoff;
                (long_expired, e.strikes, e.until)
            })
            .map(|(k, _)| k.clone());
        if let Some(k) = drop_key {
            state.due.remove(&k);
            changed = true;
        } else {
            break;
        }
    }
    changed
}

/// Deterministic per-`(keeper, pass)` jitter in `0..KEEPER_JITTER_SECS` so
/// network keepers spread out smoothly after the 24 h grace window.
fn keeper_jitter(keeper: &TonAddress, pass_hex: &str) -> u32 {
    let mut h = blake3::Hasher::new();
    h.update(b"DODGED.keeper.jitter.v1");
    h.update(keeper.hash_part.as_slice());
    h.update(pass_hex.as_bytes());
    let out = h.finalize();
    let n = u32::from_le_bytes(out.as_bytes()[..4].try_into().expect("4 bytes"));
    n % KEEPER_JITTER_SECS
}

/// Exponential per-entry backoff (`1 h -> 4 h -> 24 h`) so a stuck pass can
/// never starve other ready passes from the per-pass check budget.
fn retry_delay(strikes: u8) -> u32 {
    match strikes {
        0 | 1 => 3_600,
        2 => 4 * 3_600,
        _ => 86_400,
    }
}

/// Selects up to `max` tracked passes whose grace + deterministic jitter +
/// retry backoff have all elapsed at `at`, prioritizing fresh (`strikes == 0`)
/// passes first and oldest `until` within each strike tier, skipping `keeper`
/// itself (exit 427) and terminally failed passes.
fn select_ready_passes(
    state: &KeeperState,
    keeper: &TonAddress,
    at: u32,
    grace: u32,
    max: usize,
) -> Vec<(String, u32)> {
    let keeper_hex = keeper.to_hex();
    let mut ready: Vec<(u8, u32, String)> = state
        .due
        .iter()
        .filter_map(|(pass_hex, entry)| {
            if entry.strikes >= MAX_STRANGER_STRIKES || *pass_hex == keeper_hex {
                return None;
            }
            let jitter = keeper_jitter(keeper, pass_hex);
            let eligible_at = entry
                .until
                .saturating_add(grace)
                .saturating_add(jitter)
                .max(entry.next_retry_at);
            (at >= eligible_at).then(|| (entry.strikes, entry.until, pass_hex.clone()))
        })
        .collect();
    ready.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2)));
    ready.truncate(max);
    ready.into_iter().map(|(_, until, hex)| (hex, until)).collect()
}

/// Decentralized stranger-VIP keeper (only runs when sharing mode is enabled
/// AND the user configured a public seeder payout wallet in Settings, matching
/// policy §4 and preserving main-wallet privacy):
/// 1. Scans new Treasury `Fee` transactions via `providers::Cursor` (0 tx RPCs
///    when Treasury is idle). Discovery failures never halt Phase 1/2 for
///    already-tracked passes.
/// 2. Batches all `vip_pass_by_address` verifications (including balance vs
///    `distributeExecFees` and rollover grace+jitter) on ONE proven head BEFORE
///    any `send_external`.
/// 3. Broadcasts permissionless `Distribute(&keeper_wallet)` for confirmed
///    overdue escrows, earning `keeperReward()` = `minPayout()` on the seeder
///    wallet.
fn strangers(delivery: &Delivery) -> anyhow::Result<()> {
    if !delivery.sharing_requested() {
        return Ok(());
    }
    let state_dir = dodged_core::Paths::state_dir()?;
    let Some(keeper_id) = seeder_wallet(&state_dir) else {
        return Ok(());
    };
    let keeper_wallet = dodged_ton::chain0(keeper_id);
    let path = state_dir.join(KEEPER_FILE);
    let family = ton_reads::family();
    let mut ks = load_keeper_state(&path, family);
    let prev_cursor = ks.cursor;
    let mut dirty = false;

    let at = match ton_reads::incoming_fees(&family.treasury, ks.cursor, FEES_READ) {
        Ok((next_cursor, shard_at, fees)) => {
            REST_FAILURES.store(0, std::sync::atomic::Ordering::Release);
            ks.cursor = next_cursor;
            dirty |= ks.cursor != prev_cursor;
            dirty |= apply_fee_discovery(&mut ks, family, &fees, shard_at);
            shard_at
        }
        Err(error) => {
            eprintln!("keeper Treasury Fee discovery failed: {error:#}");
            if let Some(rest) = ks.cursor.rest {
                let fails = REST_FAILURES.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
                if fails >= 2 {
                    // Pruned old history on non-archive liteservers: advance past
                    // unreachable `rest` rather than stalling discovery for 24 h.
                    REST_FAILURES.store(0, std::sync::atomic::Ordering::Release);
                    ks.cursor = Cursor {
                        after: rest.newest,
                        rest: None,
                    };
                    dirty = true;
                }
            }
            u32::try_from(crate::freshness::unix_now()).unwrap_or(u32::MAX)
        }
    };

    let ready = select_ready_passes(
        &ks,
        &keeper_wallet,
        at,
        family.vip.keeper_grace,
        MAX_STRANGER_CHECKS,
    );
    let exec_fees = if ready.is_empty() {
        None
    } else {
        ton_reads::prices()
            .ok()
            .map(|p| dodged_ton::fees::distribute_exec_fees(family, &p))
    };

    // Phase 1: batch all account proofs on ONE head before broadcasting any external.
    let mut to_distribute: Vec<(String, TonAddress)> = Vec::new();
    for (pass_hex, tracked_until) in ready {
        let Ok(pass_addr) = dodged_ton::parse_address(&pass_hex) else {
            ks.due.remove(&pass_hex);
            dirty = true;
            continue;
        };
        if pass_addr == keeper_wallet {
            ks.due.remove(&pass_hex);
            dirty = true;
            continue;
        }
        match ton_reads::vip_pass_by_address(&pass_addr, Freshness::Action) {
            Ok((VipPass::Active(st), balance, read_at)) => match st.period {
                Some(per) if per.escrow > BigUint::ZERO => {
                    let jitter = keeper_jitter(&keeper_wallet, &pass_hex);
                    let eligible_at = per
                        .until
                        .saturating_add(family.vip.keeper_grace)
                        .saturating_add(jitter);
                    if read_at >= eligible_at {
                        if exec_fees.as_ref().is_some_and(|need| balance < *need) {
                            // Underfunded pass (would exit 444 before accept): back off
                            // without wasting broadcast RPCs, and evict after cap.
                            if let Some(e) = ks.due.get_mut(&pass_hex) {
                                e.strikes = e.strikes.saturating_add(1);
                                if e.strikes >= MAX_STRANGER_STRIKES {
                                    ks.due.remove(&pass_hex);
                                } else {
                                    e.next_retry_at = read_at.saturating_add(retry_delay(e.strikes));
                                }
                                dirty = true;
                            }
                        } else {
                            to_distribute.push((pass_hex, pass_addr));
                        }
                    } else if per.until > tracked_until {
                        // Rolled over to a newer period whose Fee wasn't observed yet.
                        if let Some(e) = ks.due.get_mut(&pass_hex) {
                            e.until = per.until;
                            e.strikes = 0;
                            e.next_retry_at = 0;
                            dirty = true;
                        }
                    } else if let Some(e) = ks.due.get_mut(&pass_hex) {
                        e.next_retry_at = eligible_at;
                        dirty = true;
                    }
                }
                Some(_) | None => {
                    ks.due.remove(&pass_hex);
                    dirty = true;
                }
            },
            Ok((VipPass::Absent | VipPass::Frozen, _, _)) => {
                ks.due.remove(&pass_hex);
                dirty = true;
            }
            Err(error) => {
                eprintln!("keeper vip_pass read {pass_hex}: {error:#}");
                if let Some(e) = ks.due.get_mut(&pass_hex) {
                    e.strikes = e.strikes.saturating_add(1);
                    if e.strikes >= MAX_STRANGER_STRIKES {
                        ks.due.remove(&pass_hex);
                    } else {
                        e.next_retry_at = at.saturating_add(retry_delay(e.strikes));
                    }
                    dirty = true;
                }
            }
        }
    }

    // Phase 2: broadcast permissionless `Distribute(&keeper_wallet)` for confirmed ready passes.
    if !to_distribute.is_empty() {
        let body = dodged_ton::vip::distribute(&keeper_wallet)?;
        for (pass_hex, pass_addr) in to_distribute {
            if let Err(error) = ton_reads::send_external(&pass_addr, &body) {
                eprintln!("keeper Distribute {pass_hex}: {error:#}");
            }
            if let Some(e) = ks.due.get_mut(&pass_hex) {
                e.strikes = e.strikes.saturating_add(1);
                if e.strikes >= MAX_STRANGER_STRIKES {
                    ks.due.remove(&pass_hex);
                } else {
                    e.next_retry_at = at.saturating_add(retry_delay(e.strikes));
                }
                dirty = true;
            }
        }
    }

    if dirty {
        dodged_core::atomic_json(&path, &ks)?;
    }
    Ok(())
}

/// The node key of this account's wallet (`Propose.nodeKey`): it writes
/// the DHT nodes of the wallet's places on the Board. `None` without an
/// account or before its backup is confirmed.
pub(crate) fn nodes_key() -> Option<[u8; 32]> {
    wallet_address()?;
    wallet()?.nodes_public_key().ok()
}

/// Writes the DHT nodes of every live place of this wallet on the Board —
/// the places that name its node key — when they are due ([`nodes_due`]).
fn nodes(delivery: &Delivery, fresh_head: bool) -> anyhow::Result<()> {
    let (Some(_), Some(store)) = (wallet_address(), wallet()) else {
        return Ok(());
    };
    let key = store.nodes_public_key()?;
    if !may_hold_a_place(ton_reads::last_board(), &key) {
        return Ok(());
    }
    if fresh_head {
        let _ = ton_reads::forget_head();
    }
    let board = &ton_reads::family().board;
    let (state, at) = ton_reads::board_at(Freshness::Action)?;
    for place in own_places(state, at, &key, board) {
        let (candidates, silent) = delivery
            .board_nodes(&place.nodes)
            .map_err(anyhow::Error::msg)?;
        if !nodes_due(&place, at, silent) {
            continue;
        }
        let signer = store.nodes_signer()?;
        let Some(body) = set_nodes(board, &place, at, &candidates, |hash| {
            signer.sign_entry(hash)
        })?
        else {
            continue;
        };
        if let Err(error) = ton_reads::send_external(&board.address, &body) {
            eprintln!("the nodes of a place on the Board are not written: {error:#}");
        }
    }
    Ok(())
}

/// Whether the wallet of node key `key` may hold a place on the Board, by
/// `last`, the last read of the Board and its block time.
fn may_hold_a_place(last: Option<(BoardState, u32)>, key: &[u8; 32]) -> bool {
    last.is_none_or(|(state, at)| (state.live(at).proposals.iter()).any(|p| p.node_key == *key))
}

/// The places of `state` live at the block time `at` that name the node key
/// `key` and whose last `SetNodes` was a day ago or more.
fn own_places(state: BoardState, at: u32, key: &[u8; 32], board: &Board) -> Vec<Proposal> {
    (state.live(at).proposals.into_iter())
        .filter(|place| place.node_key == *key && day_passed(place, at, board))
        .collect()
}

/// The Board takes `SetNodes` of `place` at the block time `at`: a day
/// (`NODES_INTERVAL`) has passed since its last one.
fn day_passed(place: &Proposal, at: u32, board: &Board) -> bool {
    place.nodes_at == 0 || at >= place.nodes_at.saturating_add(board.nodes_interval)
}

/// The nodes of `place` are written anew at `at`: the list is empty, a week
/// old, or `silent` of it — half or more — did not answer within the hour.
fn nodes_due(place: &Proposal, at: u32, silent: usize) -> bool {
    place.nodes.is_empty()
        || at >= place.nodes_at.saturating_add(NODES_AGE)
        || 2 * silent >= place.nodes.len()
}

/// The body of `SetNodes` for `place` at the block time `at`.
fn set_nodes(
    board: &Board,
    place: &Proposal,
    at: u32,
    candidates: &[SocketAddr],
    sign: impl Fn(&[u8; 32]) -> [u8; 64],
) -> anyhow::Result<Option<tonlib_core::cell::ArcCell>> {
    let nodes = dodged_net::place_nodes(candidates.iter().copied(), board.nodes_per_place);
    if nodes.is_empty() {
        return Ok(None);
    }
    let seq = place
        .nodes_seq
        .checked_add(1)
        .ok_or_else(|| anyhow::anyhow!("nodesSeq"))?;
    let valid_until = at.saturating_add(board.nodes_window);
    let entry =
        dodged_ton::board::nodes_entry(&board.address, &place.record, seq, valid_until, &nodes)?;
    let hash: [u8; 32] = entry.cell_hash().as_slice().try_into()?;
    Ok(Some(dodged_ton::board::set_nodes(&sign(&hash), &entry)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(byte: u8) -> TonAddress {
        TonAddress::new(0, tonlib_core::TonHash::from([byte; 32]))
    }

    const DAY: u32 = 86_400;

    /// Every request of the UsdRate that waited `PENDING_TTL` is flushed,
    /// whoever paid it, the oldest first, and one whose votes already give a
    /// rate after `EARLY_TTL`; a younger one waits.
    #[test]
    fn requests_of_the_rate_are_flushed_after_their_ttl() {
        use dodged_ton::usd_rate::{Pending, UsdRateState};
        let rate = &ton_reads::family().usd_rate;
        assert_eq!((rate.early_ttl, rate.pending_ttl), (60, 600));
        let body = dodged_ton::usd_rate::flush(0).unwrap();
        let request = |id: u64, at: u32| Pending {
            id,
            payer: account(id as u8),
            target: account(0x39),
            value: BigUint::from(1_000_000u32),
            at,
            nonce: 7,
            got: 0b001,
            votes: [950_000_000, 0, 0],
            body: body.clone(),
        };
        let mut state = UsdRateState {
            sources: [account(0x70), account(0x71), account(0x72)],
            min_depth: BigUint::ZERO,
            asked: 3,
            waiting: 3,
            last_rate: BigUint::ZERO,
            last_at: 0,
            pending: vec![request(3, 5_000), request(1, 1_000), request(2, 2_000)],
        };
        assert_eq!(overdue(&state, 1_600, rate), vec![1]);
        assert_eq!(overdue(&state, 2_600, rate), vec![1, 2]);
        assert_eq!(overdue(&state, 5_600, rate), vec![1, 2, 3]);
        assert!(overdue(&state, 1_599, rate).is_empty());
        state.pending[0].votes[1] = 950_100_000;
        assert_eq!(overdue(&state, 5_060, rate), vec![1, 2, 3]);
        assert_eq!(overdue(&state, 5_059, rate), vec![1, 2]);
        state.pending = (0..MAX_CLOSED as u64 + 4).map(|id| request(id, 0)).collect();
        let ids = overdue(&state, 600, rate);
        assert_eq!(ids, (0..MAX_CLOSED as u64).collect::<Vec<_>>());
    }

    #[test]
    fn a_quote_of_this_account_is_flushed_by_an_extra_pass_at_its_ttl() {
        use dodged_ton::usd_rate::{Pending, UsdRateState};
        let rate = &ton_reads::family().usd_rate;
        let (start, ttl) = (Instant::now(), rate.early_ttl);
        let regular = start + PASS_EVERY;
        let mut extra = vec![(extra_pass(start, ttl), ExtraKind::Flush)];
        let (due, second) = (Duration::from_secs(90), Duration::from_secs(1));
        assert_eq!(next(&mut extra, start, regular), Next::Sleep(due));
        assert_eq!(
            next(&mut extra, start + due - second, regular),
            Next::Sleep(second)
        );
        assert_eq!(
            next(&mut extra, start + due, regular),
            Next::Extra(ExtraKind::Flush)
        );
        assert!(extra.is_empty(), "one extra pass");
        assert_eq!(
            next(&mut extra, start + due, regular),
            Next::Sleep(PASS_EVERY - due)
        );
        assert_eq!(next(&mut extra, regular, regular), Next::Regular);
        let mut state = UsdRateState {
            sources: [account(0x70), account(0x71), account(0x72)],
            min_depth: BigUint::ZERO,
            asked: 1,
            waiting: 1,
            last_rate: BigUint::ZERO,
            last_at: 0,
            pending: vec![Pending {
                id: 1,
                payer: account(0x44),
                target: account(0x39),
                value: BigUint::from(1_000_000u32),
                at: 1_000,
                nonce: 7,
                got: 0b011,
                votes: [950_000_000, 950_100_000, 0],
                body: dodged_ton::usd_rate::flush(0).unwrap(),
            }],
        };
        assert_eq!(overdue(&state, 1_000 + 90, rate), vec![1]);
        assert_eq!(own_left(&state, 1_000 + 90, rate, &account(0x44)), None);
        let late = 1_000 + 60 - 20;
        assert!(overdue(&state, late, rate).is_empty());
        assert_eq!(own_left(&state, late, rate, &account(0x44)), Some(20));
        assert_eq!(own_left(&state, late, rate, &account(0x45)), None);
        state.pending[0].votes[1] = 0;
        assert!(overdue(&state, 1_000 + 90, rate).is_empty());
        assert_eq!(own_left(&state, 1_000 + 90, rate, &account(0x44)), Some(510));
        assert_eq!(overdue(&state, 1_000 + 600, rate), vec![1]);
        assert!(quote_waiting(&state, &account(0x44), &account(0x39)));
        assert!(!quote_waiting(&state, &account(0x44), &account(0x3a)));
        assert!(!quote_waiting(&state, &account(0x45), &account(0x39)));
        let mut again = vec![(extra_pass(start + due, 20), ExtraKind::Vip)];
        let rerun = start + due + Duration::from_secs(50);
        assert_eq!(next(&mut again, rerun, regular), Next::Extra(ExtraKind::Vip));
        let mut later = vec![(regular + second, ExtraKind::Flush)];
        assert_eq!(next(&mut later, start, regular), Next::Sleep(PASS_EVERY));
        assert_eq!(next(&mut later, regular, regular), Next::Regular);
        assert_eq!(later.len(), 1);
    }

    #[test]
    fn stranger_keeper_discovers_authentic_fees_respects_grace_jitter_and_backoff() {
        let family = ton_reads::family();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(KEEPER_FILE);

        let buyer1 = account(0x11);
        let buyer2 = account(0x22);
        let keeper = account(0x77);
        let pass1 = family.vip_pass(&buyer1).unwrap();
        let pass2 = family.vip_pass(&buyer2).unwrap();
        let until1 = 1_900_000_000u32;
        let until2 = until1 + 100;

        let mut ks = load_keeper_state(&path, family);
        let fees = vec![
            // Authentic escrow BuyVip Fee from pass1.
            ton_reads::IncomingFee {
                lt: 10,
                time: until1 - 30 * DAY,
                amount: 1_000_000_000,
                game_id: u64::from(until1),
                key: BigUint::from_bytes_be(buyer1.hash_part.as_slice()),
                from: pass1.clone(),
            },
            // Spoofed Fee from wrong sender -> MUST be rejected!
            ton_reads::IncomingFee {
                lt: 11,
                time: until1 - 30 * DAY,
                amount: 1_000_000_000,
                game_id: u64::from(until2),
                key: BigUint::from_bytes_be(buyer2.hash_part.as_slice()),
                from: account(0x99),
            },
            // 100 % Treasury BuyVip (game_id == 0, no escrow) -> ignored!
            ton_reads::IncomingFee {
                lt: 12,
                time: until1 - 30 * DAY,
                amount: 1_000_000_000,
                game_id: 0,
                key: BigUint::from_bytes_be(buyer2.hash_part.as_slice()),
                from: pass2.clone(),
            },
        ];
        assert!(apply_fee_discovery(&mut ks, family, &fees, until1 - 30 * DAY));
        assert_eq!(ks.due.len(), 1);
        assert_eq!(ks.due[&pass1.to_hex()].until, until1);

        let grace = family.vip.keeper_grace;
        let j1 = keeper_jitter(&keeper, &pass1.to_hex());
        assert!(j1 < KEEPER_JITTER_SECS);
        // Not ready before until + grace + jitter.
        assert!(select_ready_passes(&ks, &keeper, until1 + grace + j1 - 1, grace, 8).is_empty());
        // Ready at exact until + grace + jitter.
        let ready = select_ready_passes(&ks, &keeper, until1 + grace + j1, grace, 8);
        assert_eq!(ready, vec![(pass1.to_hex(), until1)]);

        // Fresh passes (strikes == 0) MUST sort ahead of retrying passes (strikes > 0),
        // and passes at MAX_STRANGER_STRIKES or matching keeper itself are skipped.
        ks.due.insert(
            pass2.to_hex(),
            DuePass {
                until: until1 + 50,
                next_retry_at: 0,
                strikes: 0,
            },
        );
        ks.due.get_mut(&pass1.to_hex()).unwrap().strikes = 2;
        ks.due.insert(
            keeper.to_hex(),
            DuePass {
                until: until1 - 10,
                next_retry_at: 0,
                strikes: 0,
            },
        );
        let j2 = keeper_jitter(&keeper, &pass2.to_hex());
        let ordered = select_ready_passes(
            &ks,
            &keeper,
            until1 + 50 + grace + j1.max(j2),
            grace,
            8,
        );
        assert_eq!(
            ordered,
            vec![(pass2.to_hex(), until1 + 50), (pass1.to_hex(), until1)]
        );
        ks.due.remove(&pass2.to_hex());
        ks.due.remove(&keeper.to_hex());
        ks.due.get_mut(&pass1.to_hex()).unwrap().strikes = 0;

        // Exponential backoff prevents stuck-pass starvation.
        assert_eq!((retry_delay(1), retry_delay(2), retry_delay(3)), (3_600, 14_400, 86_400));
        ks.due.get_mut(&pass1.to_hex()).unwrap().next_retry_at = until1 + grace + j1 + 3_600;
        assert!(select_ready_passes(&ks, &keeper, until1 + grace + j1 + 3_599, grace, 8).is_empty());

        // Persisted state reloads when (treasury, vip_code) match, resets if vip_code changes.
        dodged_core::atomic_json(&path, &ks).unwrap();
        assert_eq!(load_keeper_state(&path, family).due.len(), 1);
        let mut stale = ks.clone();
        stale.vip_code = "00".repeat(32);
        dodged_core::atomic_json(&path, &stale).unwrap();
        assert!(load_keeper_state(&path, family).due.is_empty());
    }

    /// A place of this wallet whose nodes were written at `nodes_at`.
    fn place(nodes_at: u32, nodes: &[&str]) -> Proposal {
        Proposal {
            record: [0xa1; 32],
            expires_at: u32::MAX,
            paid: BigUint::ZERO,
            node_key: [0xd5; 32],
            nodes_seq: 4,
            nodes_at,
            nodes: nodes.iter().map(|n| n.parse().unwrap()).collect(),
        }
    }

    #[test]
    fn the_nodes_of_a_place_are_written_when_due_and_not_sooner_than_a_day() {
        let board = &ton_reads::family().board;
        let at = 2_000_000_000u32;
        let two = ["1.1.1.1:1", "2.2.2.2:1"];
        let fresh = place(0, &[]);
        assert!(day_passed(&fresh, at, board) && nodes_due(&fresh, at, 0));
        let today = place(at - DAY + 1, &two);
        assert!(!day_passed(&today, at, board));
        assert!(day_passed(&place(at - DAY, &two), at, board));
        let written = place(at - 2 * DAY, &two);
        assert!(!nodes_due(&written, at, 0));
        assert!(nodes_due(&written, at, 1), "one of two is half");
        assert!(nodes_due(&place(at - 7 * DAY, &two), at, 0), "a week old");
        assert!(!nodes_due(&place(at - 7 * DAY + 1, &two), at, 0));
        let four = place(
            at - 2 * DAY,
            &["1.1.1.1:1", "2.2.2.2:1", "3.3.3.3:1", "4.4.4.4:1"],
        );
        assert!(!nodes_due(&four, at, 1) && nodes_due(&four, at, 2));

        let mut other = place(0, &[]);
        other.node_key = [0x51; 32];
        let mut ran_out = place(0, &[]);
        ran_out.expires_at = at;
        let state = BoardState {
            treasury: ton_reads::family().treasury.clone(),
            prices: board.prices.clone(),
            proposals: vec![other, ran_out, today.clone(), written.clone()],
        };
        assert_eq!(own_places(state.clone(), at, &[0xd5; 32], board), [written]);
        assert!(
            own_places(state.clone(), at, &[0x77; 32], board).is_empty(),
            "no place, nothing"
        );

        assert!(may_hold_a_place(None, &[0x77; 32]), "nothing read yet");
        assert!(may_hold_a_place(Some((state.clone(), at)), &[0xd5; 32]));
        assert!(
            !may_hold_a_place(Some((state.clone(), at)), &[0x77; 32]),
            "no place of this key"
        );
        let only_ran_out = BoardState {
            proposals: vec![ran_out_of(&state)],
            ..state
        };
        assert!(
            !may_hold_a_place(Some((only_ran_out, at)), &[0xd5; 32]),
            "its place ran out by the read"
        );
    }

    fn ran_out_of(state: &BoardState) -> Proposal {
        let mut place = state.proposals[2].clone();
        place.expires_at = 1;
        place
    }

    #[test]
    fn set_nodes_keeps_only_global_candidates_one_per_network() {
        use ed25519_dalek::Signer;
        let board = &ton_reads::family().board;
        let key = ed25519_dalek::SigningKey::from_bytes(&[0x15; 32]);
        let sign = |hash: &[u8; 32]| key.sign(hash).to_bytes();
        let at = 2_000_000_000u32;
        let named: Vec<SocketAddr> = vec![
            "192.168.1.1:1".parse().unwrap(),
            "8.8.8.8:1".parse().unwrap(),
        ];
        let body = set_nodes(board, &place(0, &[]), at, &named, sign)
            .unwrap()
            .unwrap();
        let list = body.reference(0).unwrap().reference(0).unwrap();
        let mut parser = list.parser();
        assert!(!parser.load_bit().unwrap(), "IPv4");
        let ip = u32::from(std::net::Ipv4Addr::new(8, 8, 8, 8));
        assert_eq!(parser.load_u32(32).unwrap(), ip);
        assert_eq!(parser.load_u32(16).unwrap(), 1);
        assert_eq!(list.bit_len(), 49, "only 8.8.8.8");
        let none: Vec<SocketAddr> =
            vec!["10.0.0.1:1".parse().unwrap(), "8.8.8.8:0".parse().unwrap()];
        let body = set_nodes(board, &place(0, &[]), at, &none, sign).unwrap();
        assert!(body.is_none());
    }

    #[test]
    fn set_nodes_of_the_keeper_is_the_body_of_the_vector() {
        use ed25519_dalek::Signer;
        let vector: serde_json::Value =
            serde_json::from_str(include_str!("../../../../spec/vectors/ton/board.json")).unwrap();
        let case = &vector["setNodes"][0];
        assert_eq!(case["exitCode"], 0);
        let entry = &case["entry"];
        let board = &ton_reads::family().board;
        assert_eq!(entry["board"], board.address.to_hex());
        let key = ed25519_dalek::SigningKey::from_bytes(&[0x15; 32]);
        assert_eq!(case["nodeKey"], hex::encode(key.verifying_key().to_bytes()));
        let at = u32::try_from(case["now"].as_u64().unwrap()).unwrap();
        let candidates: Vec<SocketAddr> = (entry["nodes"].as_array().unwrap().iter())
            .map(|n| {
                SocketAddr::new(
                    n["ip"].as_str().unwrap().parse().unwrap(),
                    n["port"].as_u64().unwrap() as u16,
                )
            })
            .collect();
        let mut first = place(0, &[]);
        first.record = hex::decode(entry["place"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        first.nodes_seq = u32::try_from(entry["seq"].as_u64().unwrap()).unwrap() - 1;
        let sign = |hash: &[u8; 32]| key.sign(hash).to_bytes();
        let body = set_nodes(board, &first, at, &candidates, sign)
            .unwrap()
            .unwrap();
        assert_eq!(
            hex::encode(body.cell_hash().as_slice()),
            case["body"]["hash"]
        );
        assert_eq!(entry["validUntil"].as_u64(), Some(u64::from(at + 3_600)));

        assert!(set_nodes(board, &first, at, &[], sign).unwrap().is_none());
        let six: Vec<SocketAddr> = (1..=6u8)
            .map(|i| SocketAddr::from(([1, 1, i, 1], 1)))
            .collect();
        let body = set_nodes(board, &first, at, &six, sign).unwrap().unwrap();
        let entry = body.reference(0).unwrap();
        let mut parser = entry.parser();
        parser.load_address().unwrap();
        parser.load_bits(256).unwrap();
        assert_eq!(parser.load_u32(32).unwrap(), first.nodes_seq + 1);
        assert_eq!(parser.load_u32(32).unwrap(), at + 3_600);
        assert_eq!(
            entry.reference(0).unwrap().bit_len(),
            4 * 49,
            "four addresses"
        );
    }
}
