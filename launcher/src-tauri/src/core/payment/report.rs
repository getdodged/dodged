//! The download report of a payment (protocol §3.5): the journal of the
//! wallets whose nodes sent verified bytes of a game, and the lines of the
//! report chosen from it. A wallet gets into a report only after a proven
//! read said it is no contract of the family; that is checked in the
//! background when the journal is written.

use super::payout::payout_ok;
use super::settings::seeder_wallet;
use crate::freshness::unix_now;
use crate::ton_reads;
use dodged_ipc::DeliveredBy;
use dodged_sdk_proto::ids::GameKey;
use dodged_ton::body::Delivery;
use dodged_ton::{split, Constants};
use num_bigint::BigUint;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tonlib_core::TonAddress;

/// Wallets kept per game (the largest) and games kept (the newest).
pub(super) const SEEDERS_PER_GAME: usize = 64;
pub(super) const GAMES: usize = 512;
/// How long a payment waits for the wallets not checked yet.
const CHECK_LIMIT: Duration = Duration::from_secs(2);
/// How long a cached `allowed == Some(true)` verdict stays valid before a
/// seeder address is re-verified on TON (guards against an undeployed address
/// later becoming a `VipPass` or other family contract).
const ALLOWED_TTL: u64 = 24 * 3600;

fn is_zero(v: &u64) -> bool {
    *v == 0
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Seeder {
    /// Lifetime verified bytes of the game its nodes sent.
    pub(super) bytes: u64,
    /// Cumulative `bytes` already settled by a finished VIP period.
    /// VIP weights only `vip_fresh_bytes() = bytes.saturating_sub(vip_settled)`;
    /// paid game purchases and SDK receipts still use lifetime `bytes`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(super) vip_settled: u64,
    /// The proven read: a payout to the wallet leaves the family. `None`
    /// until checked; only `Some(true)` gets into a report.
    pub(super) allowed: Option<bool>,
    /// Unix time when `allowed` was last verified on TON (0 = legacy entry).
    #[serde(default)]
    pub(super) checked_at: u64,
}

impl Seeder {
    pub(super) fn vip_fresh_bytes(&self) -> u64 {
        self.bytes.saturating_sub(self.vip_settled)
    }

    fn weight(&self, vip_only: bool) -> u64 {
        if vip_only {
            self.vip_fresh_bytes()
        } else {
            self.bytes
        }
    }

    fn verdict_fresh(&self, now: u64) -> bool {
        self.allowed == Some(true)
            && self.checked_at > 0
            && now.saturating_sub(self.checked_at) < ALLOWED_TTL
    }

    fn needs_check(&self, now: u64) -> bool {
        match self.allowed {
            None => true,
            Some(true) => !self.verdict_fresh(now),
            Some(false) => false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Game {
    /// Unix time of the last delivery.
    pub(super) updated: u64,
    /// By the wallet of the signed `DGWHO1` record (chain 0 account id, hex).
    pub(super) seeders: BTreeMap<String, Seeder>,
}

/// Snapshot of the latest broadcast `UpdatePlan`'s seeder byte counts for an
/// active VIP period. Once `until` passes (proven TON block time `at >= until`),
/// [`vip_finalize_expired`] promotes these counts into `Seeder.vip_settled`,
/// preventing the same downloaded bytes from being paid across multiple VIP
/// periods while preserving bytes delivered after that `UpdatePlan`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PendingVip {
    pub(super) until: u32,
    /// Cumulative `Seeder.bytes` snapshot per `(GameKey, wallet_hex)` for
    /// games whose seeders were included in that `UpdatePlan`.
    pub(super) games: BTreeMap<GameKey, BTreeMap<String, u64>>,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Journal {
    /// Identifies `(store_root, treasury)` this journal's `allowed` verdicts
    /// were checked against; a family change clears stale verdicts while
    /// keeping verified bytes and download times.
    #[serde(default)]
    pub(super) family: String,
    pub(super) games: BTreeMap<GameKey, Game>,
    /// Pending VIP period seeder snapshots keyed by payer chain-0 account id hex.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) pending_vip: BTreeMap<String, PendingVip>,
}

/// One verified VIP seeder candidate for a game: carries both unsettled
/// `fresh_bytes` (used for VIP weighting) and the cumulative `total_bytes`
/// snapshot at read time (recorded in `PendingVip` when the game is paid).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VipSeeder {
    pub(crate) address: TonAddress,
    pub(crate) fresh_bytes: u64,
    pub(crate) total_bytes: u64,
}

fn family_tag() -> String {
    let f = ton_reads::family();
    format!("{}:{}", f.store_root.to_hex(), f.treasury.to_hex())
}

fn normalize_family(journal: &mut Journal, tag: &str) {
    if journal.family != tag {
        for game in journal.games.values_mut() {
            for seeder in game.seeders.values_mut() {
                seeder.allowed = None;
                seeder.checked_at = 0;
            }
        }
        journal.pending_vip.clear();
        journal.family = tag.to_owned();
    }
}

/// One check of the journal's wallets at a time: a check is a row of reads
/// of TON, not a write of the journal.
static CHECK: Mutex<()> = Mutex::new(());

pub(super) fn journal_path(dir: &Path) -> PathBuf {
    dir.join("payment-providers.json")
}

/// How long rapid `record_delivered` bursts are coalesced before writing
/// `payment-providers.json` (reads, updates, and exit always flush first).
const DELIVERED_FLUSH_INTERVAL: Duration = Duration::from_secs(5);

type PendingBatch = Vec<(GameKey, Vec<DeliveredBy>, u64)>;

#[derive(Default)]
struct PendingDeliveries {
    /// Buffered `(game, delivered, unix_now)` entries per state directory.
    by_dir: BTreeMap<PathBuf, PendingBatch>,
    /// Whether a background flush thread is already running.
    flusher_running: bool,
}

static PENDING_DELIVERED: Mutex<PendingDeliveries> = Mutex::new(PendingDeliveries {
    by_dir: BTreeMap::new(),
    flusher_running: false,
});

/// Serializes journal writes/flushes so `load_journal`, `update`, and
/// `flush_delivered` always wait for any in-flight background flush to finish.
static FLUSH_LOCK: Mutex<()> = Mutex::new(());

fn requeue_batch(dir: &Path, mut batch: PendingBatch) {
    if batch.is_empty() || !dir.is_dir() {
        return;
    }
    let mut pending = PENDING_DELIVERED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = pending.by_dir.entry(dir.to_path_buf()).or_default();
    batch.append(entry);
    *entry = batch;
}

/// Applies buffered `record_delivered` updates for `dir` plus optional extra
/// `change` in ONE atomic JSON write under `FLUSH_LOCK`, re-queuing the batch
/// on transient I/O errors and scheduling background TON checks only AFTER the
/// journal is persisted.
fn persist_dir(dir: &Path, change: Option<Box<dyn FnOnce(&mut Journal) + '_>>) {
    let mut games_to_check = Vec::new();
    {
        let _flush = FLUSH_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let batch = {
            let mut pending = PENDING_DELIVERED
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            pending.by_dir.remove(dir).unwrap_or_default()
        };
        if batch.is_empty() && change.is_none() {
            return;
        }
        let tag = family_tag();
        let updated = dodged_core::update_json(&journal_path(dir), |journal: &mut Journal| {
            normalize_family(journal, &tag);
            for (game, delivered, now) in &batch {
                merge(journal, *game, delivered, *now);
            }
            if let Some(change) = change {
                change(journal);
            }
            Ok(())
        });
        match updated {
            Ok(()) => {
                for (game, _, _) in &batch {
                    if !games_to_check.contains(game) {
                        games_to_check.push(*game);
                    }
                }
            }
            Err(error) => {
                eprintln!("seeders journal: {error:#}");
                requeue_batch(dir, batch);
            }
        }
    }
    #[cfg(not(test))]
    if !games_to_check.is_empty() {
        schedule_checks(dir, &games_to_check);
    }
    #[cfg(test)]
    let _ = games_to_check;
}

/// Persists all buffered `Event::Delivered` credits immediately (called on
/// launcher shutdown so no credit is lost across restarts).
pub(crate) fn flush_delivered() {
    let dirs: Vec<PathBuf> = {
        let pending = PENDING_DELIVERED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pending.by_dir.keys().cloned().collect()
    };
    for dir in dirs {
        persist_dir(&dir, None);
    }
    // Wait for any in-flight flush on a directory already removed from `by_dir`.
    drop(FLUSH_LOCK.lock());
}

/// A missing file is an empty journal; so is one that does not read — the
/// journal of the previous format among them — and its bytes are kept beside
/// it as `.bad`.
pub(super) fn load_journal(dir: &Path) -> Journal {
    persist_dir(dir, None);
    let mut journal: Journal = dodged_core::load_json(&journal_path(dir)).unwrap_or_default();
    normalize_family(&mut journal, &family_tag());
    journal
}

/// Changes the journal in `dir`: merges any buffered deliveries and `change`
/// in one atomic write.
fn update(dir: &Path, change: impl FnOnce(&mut Journal)) {
    persist_dir(dir, Some(Box::new(change)));
}

/// Games whose new wallets wait for [`check_games`], and whether a thread
/// checks them: one thread at a time, not one per event (22.11, E4).
#[cfg(not(test))]
static CHECKS: Mutex<(std::collections::BTreeSet<GameKey>, bool)> =
    Mutex::new((std::collections::BTreeSet::new(), false));

#[cfg(not(test))]
fn schedule_checks(dir: &Path, games: &[GameKey]) {
    let mut checks = CHECKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    checks.0.extend(games.iter().copied());
    if !checks.1 {
        let dir = dir.to_owned();
        if std::thread::Builder::new()
            .name("dodged-seeder-checks".into())
            .spawn(move || loop {
                let next = {
                    let mut checks = CHECKS
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let next = checks.0.pop_first();
                    checks.1 = next.is_some();
                    next
                };
                match next {
                    Some(game) => {
                        ton_reads::in_background(|| check_games(&dir, &[game], None, false))
                    }
                    None => break,
                }
            })
            .is_ok()
        {
            checks.1 = true;
        }
    }
}

/// `Event::Delivered` of a download of `game`: who sent verified bytes, added
/// to the journal in `dir`; rapid bursts are coalesced in memory and flushed
/// every [`DELIVERED_FLUSH_INTERVAL`] (or immediately on read/update/exit),
/// after which new wallets are checked in the background.
pub(crate) fn record_delivered(dir: &Path, game: GameKey, delivered: &[DeliveredBy]) {
    if !delivered.iter().any(|by| by.bytes > 0) {
        return;
    }
    let now = unix_now();
    let mut sync_fallback = false;
    {
        let mut pending = PENDING_DELIVERED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pending
            .by_dir
            .entry(dir.to_path_buf())
            .or_default()
            .push((game, delivered.to_vec(), now));
        if !pending.flusher_running {
            match std::thread::Builder::new()
                .name("dodged-delivered-flush".into())
                .spawn(|| loop {
                    std::thread::sleep(DELIVERED_FLUSH_INTERVAL);
                    flush_delivered();
                    let mut pending = PENDING_DELIVERED
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if pending.by_dir.is_empty() {
                        pending.flusher_running = false;
                        break;
                    }
                }) {
                Ok(_) => pending.flusher_running = true,
                Err(_) => sync_fallback = true,
            }
        }
    }
    if sync_fallback {
        persist_dir(dir, None);
    }
}

/// Adds the bytes of `delivered` to the wallets of `game`. Any verified bytes
/// update `entry.updated` (so Tier-2 cold-start VIP still recognizes a free
/// game downloaded from seeders without a configured wallet); only providers
/// with a wallet are recorded for seeder payouts.
pub(super) fn merge(journal: &mut Journal, game: GameKey, delivered: &[DeliveredBy], now: u64) {
    if !delivered.iter().any(|by| by.bytes > 0) {
        return;
    }
    let entry = journal.games.entry(game).or_default();
    entry.updated = now;
    for by in delivered.iter().filter(|by| by.tip_wallet.is_some() && by.bytes > 0) {
        let wallet = hex::encode(by.tip_wallet.expect("filtered"));
        let seeder = entry.seeders.entry(wallet).or_default();
        seeder.bytes = seeder.bytes.saturating_add(by.bytes);
    }
    while entry.seeders.len() > SEEDERS_PER_GAME {
        let smallest = entry
            .seeders
            .iter()
            .min_by_key(|(_, s)| (s.vip_fresh_bytes(), s.bytes));
        let smallest = smallest
            .map(|(wallet, _)| wallet.clone())
            .expect("not empty");
        entry.seeders.remove(&smallest);
    }
    while journal.games.len() > GAMES {
        let oldest = journal.games.iter().min_by_key(|(_, g)| g.updated);
        let oldest = *oldest.expect("not empty").0;
        journal.games.remove(&oldest);
    }
}

fn wallet_id(wallet: &str) -> Option<[u8; 32]> {
    hex::decode(wallet).ok()?.try_into().ok()
}

/// Checks the wallets of `games` that have no fresh verdict yet, the largest
/// first, stopping once `deadline` (if set) is reached so a caller cannot
/// starve subsequent games holding [`CHECK`]. When `vip_only` is set, already-
/// settled seeders (`vip_fresh_bytes() == 0`) are skipped so old VIP periods
/// never waste TON RPCs or stall a new period. Three failures in a row are TON
/// being away: the check stops.
fn check_games(dir: &Path, games: &[GameKey], deadline: Option<Instant>, vip_only: bool) {
    let Ok(_one) = CHECK.lock() else { return };
    let now = unix_now();
    let journal = load_journal(dir);
    let mut unchecked: Vec<(GameKey, String, u64)> = Vec::new();
    for &game in games {
        if let Some(entry) = journal.games.get(&game) {
            for (wallet, s) in &entry.seeders {
                let weight = s.weight(vip_only);
                if weight > 0 && s.needs_check(now) {
                    unchecked.push((game, wallet.clone(), weight));
                }
            }
        }
    }
    unchecked.sort_by(|a, b| b.2.cmp(&a.2));
    let mut failed = 0;
    for (game, wallet, _) in unchecked {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return;
        }
        let Some(address) = wallet_id(&wallet).map(dodged_ton::chain0) else {
            continue;
        };
        match ton_reads::payout_allowed(&address) {
            Ok(allowed) => {
                failed = 0;
                let checked_at = unix_now();
                update(dir, |journal| {
                    let seeder = journal.games.get_mut(&game);
                    if let Some(seeder) = seeder.and_then(|g| g.seeders.get_mut(&wallet)) {
                        seeder.allowed = Some(allowed);
                        seeder.checked_at = checked_at;
                    }
                })
            }
            Err(error) => {
                eprintln!("seeders journal: {wallet} not checked: {error:#}");
                failed += 1;
                if failed == 3 {
                    return;
                }
            }
        }
    }
}

/// Own addresses excluded from seeder payouts: `payer`, this node's seeder
/// wallet (if distinct), and that seeder wallet's `VipPass`.
fn own_addresses(dir: &Path, payer: &TonAddress) -> Vec<TonAddress> {
    let mut own = vec![payer.clone()];
    if let Some(seeder_id) = seeder_wallet(dir) {
        let seeder = dodged_ton::chain0(seeder_id);
        if let Ok(pass) = ton_reads::family().vip_pass(&seeder) {
            own.push(pass);
        }
        own.push(seeder);
    }
    own
}

/// Loads the journal and, if any relevant seeder in `games` lacks a fresh
/// verdict, gives background TON checks up to `limit` under one shared deadline
/// before reloading. Returns `(journal, incomplete)` where `incomplete` is
/// `true` if any candidate seeder in `games` still needs a TON check.
fn refresh_checked(dir: &Path, games: &[GameKey], limit: Duration, vip_only: bool) -> (Journal, bool) {
    let journal = load_journal(dir);
    let now = unix_now();
    let any_unchecked = |j: &Journal, t: u64| {
        games.iter().any(|game| {
            j.games
                .get(game)
                .is_some_and(|g| g.seeders.values().any(|s| s.weight(vip_only) > 0 && s.needs_check(t)))
        })
    };
    if !any_unchecked(&journal, now) {
        return (journal, false);
    }
    let (done, wait) = std::sync::mpsc::channel();
    let state = dir.to_owned();
    let list = games.to_vec();
    let deadline = Instant::now() + limit;
    let background = ton_reads::is_background();
    std::thread::spawn(move || {
        if background {
            ton_reads::in_background(|| check_games(&state, &list, Some(deadline), vip_only));
        } else {
            check_games(&state, &list, Some(deadline), vip_only);
        }
        let _ = done.send(());
    });
    let _ = wait.recv_timeout(limit);
    let reloaded = load_journal(dir);
    let incomplete = any_unchecked(&reloaded, unix_now());
    (reloaded, incomplete)
}

/// Seeders of `game` with non-zero weight (`vip_fresh_bytes()` when `vip_only`,
/// lifetime `bytes` otherwise), a fresh `allowed` verdict, and passing local
/// [`payout_ok`] (never `payer`, `own`, `VipPass(payer)`, or a family singleton).
/// Returns `(account_id, weight, total_bytes)`.
fn eligible(
    game: &Game,
    payer: &TonAddress,
    own: &[TonAddress],
    now: u64,
    vip_only: bool,
) -> Vec<([u8; 32], u64, u64)> {
    game.seeders
        .iter()
        .filter_map(|(wallet, s)| {
            let weight = s.weight(vip_only);
            if weight == 0 || !s.verdict_fresh(now) {
                return None;
            }
            let id = wallet_id(wallet)?;
            let allowed = |_: &TonAddress| -> anyhow::Result<bool> { Ok(true) };
            payout_ok(&dodged_ton::chain0(id), Some(payer), own, allowed)
                .unwrap_or(false)
                .then_some((id, weight, s.bytes))
        })
        .collect()
}

/// The lines of the report out of the journal entry of a game: wallets that
/// pass [`eligible`] — then [`split::report`] for the part `seeders` (`T`) of
/// this payment and its smallest payout `min`.
pub(super) fn lines(
    game: &Game,
    payer: &TonAddress,
    own: &[TonAddress],
    c: &Constants,
    min: &BigUint,
    seeders: &BigUint,
) -> Vec<Delivery> {
    let candidates = eligible(game, payer, own, unix_now(), false)
        .into_iter()
        .map(|(id, bytes, _)| (id, bytes))
        .collect();
    split::report(c, min, seeders, candidates)
        .into_iter()
        .map(|(wallet, size)| Delivery {
            seeder: dodged_ton::chain0(wallet),
            size,
        })
        .collect()
}

/// The report of a payment for `game` by `payer` whose part of the seeders is
/// `seeders` and whose smallest payout is `min`. Wallets the background has
/// not checked yet get [`CHECK_LIMIT`]; one still unchecked after it is left
/// out.
pub(super) fn report(
    game: GameKey,
    payer: &TonAddress,
    dir: &Path,
    c: &Constants,
    min: &BigUint,
    seeders: &BigUint,
) -> Vec<Delivery> {
    if *seeders == BigUint::ZERO {
        return Vec::new();
    }
    let Some(entry) = refresh_checked(dir, &[game], CHECK_LIMIT, false)
        .0
        .games
        .remove(&game)
    else {
        return Vec::new();
    };
    let own = own_addresses(dir, payer);
    lines(&entry, payer, &own, c, min, seeders)
}

/// Promotes any `pending_vip` snapshot whose period ended (`until <= at` by
/// proven TON block time) into `Seeder.vip_settled` in-memory.
pub(super) fn finalize_expired(journal: &mut Journal, at: u32) {
    let expired: Vec<String> = journal
        .pending_vip
        .iter()
        .filter_map(|(payer, p)| (p.until <= at).then(|| payer.clone()))
        .collect();
    for payer in expired {
        if let Some(pending) = journal.pending_vip.remove(&payer) {
            for (game_key, wallets) in pending.games {
                if let Some(game) = journal.games.get_mut(&game_key) {
                    for (wallet, settled) in wallets {
                        if let Some(seeder) = game.seeders.get_mut(&wallet) {
                            seeder.vip_settled =
                                seeder.vip_settled.max(settled).min(seeder.bytes);
                        }
                    }
                }
            }
        }
    }
}

/// Persists [`finalize_expired`] when at least one pending VIP period ended by
/// proven TON block time `at`.
pub(crate) fn vip_finalize_expired(dir: &Path, at: u32) {
    let journal = load_journal(dir);
    if !journal.pending_vip.values().any(|p| p.until <= at) {
        return;
    }
    update(dir, |journal| finalize_expired(journal, at));
}

/// Records (or replaces) the pending VIP seeder byte snapshot for `payer`'s
/// active period `until` after `UpdatePlan` is accepted by TON. An empty
/// `games` map clears any previous pending snapshot for the same period.
pub(crate) fn vip_record_pending(
    dir: &Path,
    payer: &TonAddress,
    until: u32,
    games: BTreeMap<GameKey, BTreeMap<String, u64>>,
) {
    let key = hex::encode(payer.hash_part.as_slice());
    update(dir, |journal| {
        if games.is_empty() {
            if journal
                .pending_vip
                .get(&key)
                .is_some_and(|p| p.until == until)
            {
                journal.pending_vip.remove(&key);
            }
        } else {
            journal.pending_vip.insert(key, PendingVip { until, games });
        }
    });
}

/// Fast local digest of unsettled VIP seeder bytes for `games` (zero TON RPC).
/// Mixed into `sync_plan`'s cache key so newly downloaded updates trigger plan
/// recalculation even when playtime has not changed.
pub(crate) fn vip_fresh_digest(dir: &Path, games: &[GameKey]) -> [u8; 32] {
    let journal = load_journal(dir);
    let mut h = blake3::Hasher::new();
    for game in games {
        h.update(&game.0);
        if let Some(entry) = journal.games.get(game) {
            h.update(&entry.updated.to_le_bytes());
            for (wallet, seeder) in &entry.seeders {
                let fresh = seeder.vip_fresh_bytes();
                if fresh > 0 {
                    h.update(wallet.as_bytes());
                    h.update(&fresh.to_le_bytes());
                }
            }
        }
    }
    *h.finalize().as_bytes()
}

/// Verified unsettled seeders for a batch of `games` eligible for a VIP payout
/// from `payer`, checking unchecked wallets (only those with `fresh_bytes > 0`)
/// across ALL games under one shared deadline. Returns `(by_game, incomplete)`.
pub(crate) fn vip_seeders_batch(
    games: &[GameKey],
    payer: &TonAddress,
    dir: &Path,
) -> (BTreeMap<GameKey, Vec<VipSeeder>>, bool) {
    if games.is_empty() {
        return (BTreeMap::new(), false);
    }
    let limit = if ton_reads::is_background() {
        Duration::from_secs(15)
    } else {
        CHECK_LIMIT
    };
    let (journal, incomplete) = refresh_checked(dir, games, limit, true);
    let own = own_addresses(dir, payer);
    let now = unix_now();
    let mut by_game = BTreeMap::new();
    for &game in games {
        let Some(entry) = journal.games.get(&game) else {
            continue;
        };
        let mut out = eligible(entry, payer, &own, now, true);
        out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        by_game.insert(
            game,
            out.into_iter()
                .map(|(id, fresh_bytes, total_bytes)| VipSeeder {
                    address: dodged_ton::chain0(id),
                    fresh_bytes,
                    total_bytes,
                })
                .collect(),
        );
    }
    (by_game, incomplete)
}
