//! «VIP» (policy §4; `contracts/src/vip-pass.tolk`): 30-day locked escrow with
//! silent background plan updates and permissionless end-of-month distribution:
//!
//! 1. `BuyVip { queryId, amount, treasuryBps, vipKey }` from the player's
//!    wallet to its standalone companion `VipPass` sends Treasury its upfront
//!    share ([`VIP_SPLIT`], 70 %; on-chain floor `>= 15 %`) via `Fee` and locks
//!    the remaining escrow (30 %) + gas reserve for `VIP_TERM` (30 days).
//! 2. During the 30-day period, the background keeper checks local playtime in
//!    `[until - VIP_TERM, until)` (`dodged_core::played::between`) and signs
//!    external `UpdatePlan` messages with `WalletStore::vip_signer()` (`vipKey`,
//!    no wallet key and no window), updating the bps weights of free-game
//!    authors (role 6, 24 % of VIP = 80 % of escrow) and BLAKE3-verified
//!    seeders (role 7, 6 % of VIP = 20 % of escrow).
//! 3. Once `now >= until`, the player's launcher — or any network keeper after
//!    the 24 h grace window — broadcasts permissionless `Distribute`, paying
//!    each `Share`, sending any unallocated remainder to Treasury as plain
//!    top-up, returning unused gas reserve to the player via `Excess`, and
//!    resetting `period = null`.
//!
//! Changing [`VIP_SPLIT`] in this file requires no contract redeploy. Nothing
//! renews by itself.

use super::payment::{
    payout_ok, vip_finalize_expired, vip_fresh_digest, vip_record_pending, vip_seeders_batch,
    VipSeeder,
};
use super::sdk_host::{forget_vip, note_vip};
use super::sign::{send_after_window, Outgoing, Window};
use super::wallet_commands::{
    address_shown, covers_with_fee, dollars, dollars_within, gram, gram_of_dollars, rate_line,
    wallet, wallet_address, MAX_PAYMENT, USD, WALLET_FEE,
};
use crate::ton_reads::{self, Freshness};
use crate::work::text;
use dodged_sdk_proto::ids::GameKey;
use dodged_ton::lite::pool::ReadError;
use dodged_ton::providers::VipPass;
use dodged_ton::read::{GameMutable, VipPeriod, ROLE_VIP, ROLE_VIP_CURATOR, ROLE_VIP_SEEDER};
use dodged_ton::vip::VipPlanLine;
use dodged_ton::Family;
use num_bigint::BigUint;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tonlib_core::TonAddress;

/// Configurable launcher-level VIP split in basis points (10 000 = 100 %).
/// Must sum to 10 000 and satisfy `treasury_bps >= family.vip.min_treasury_bps`
/// (1 500 = 15 % floor enforced on-chain).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VipSplit {
    pub treasury_bps: u32,
    pub author_bps: u32,
    pub seeder_bps: u32,
    pub curator_bps: u32,
}

/// Default VIP split without a bound referrer — edit this single constant and
/// rebuild the launcher to change shares anytime without touching contracts.
pub(crate) const VIP_SPLIT: VipSplit = VipSplit {
    treasury_bps: 7_000, // 70 % казна сразу
    author_bps: 2_400,   // 24 % авторам бесплатных игр (80 % эскроу)
    seeder_bps: 600,     //  6 % раздающим этих игр (20 % эскроу)
    curator_bps: 0,      //  0 % (при наличии рефовода 10 % из казны идут по роли 8)
};

/// Share of VIP redirected from Treasury to the bound inviter (`ROLE_VIP_CURATOR`,
/// role 8, `game_id = 0` in `VipPass` escrow): 10 % (`70 % -> 60 %` Treasury).
pub(crate) const VIP_REFERRAL_BPS: u32 = 1_000;

/// Effective VIP split given whether a valid inviter is active for the payment.
pub(crate) fn vip_split_for(has_referrer: bool) -> VipSplit {
    if has_referrer {
        VipSplit {
            treasury_bps: VIP_SPLIT.treasury_bps - VIP_REFERRAL_BPS,
            author_bps: VIP_SPLIT.author_bps,
            seeder_bps: VIP_SPLIT.seeder_bps,
            curator_bps: VIP_SPLIT.curator_bps + VIP_REFERRAL_BPS,
        }
    } else {
        VIP_SPLIT
    }
}

/// The smallest sum of one payment, micro-USD₮: 10 $ (the largest is
/// [`MAX_PAYMENT`]). The player chooses it in dollars; the window and the
/// message carry its GRAM at `lastRate` of the UsdRate. `buyVipFees`,
/// `escrowReserve` and any rent owed by `VipPass` are added on top
/// (`buy_vip_value`); unused reserve returns as `Excess` on `Distribute`.
const MIN_SUM: u128 = 10 * USD;
/// A game played less than this during the period is not counted: it was only looked at.
const MIN_PLAY: u64 = 600;
/// Maximum number of free games included in one VIP plan (4 authors + up to
/// 20 seeders fits cleanly inside `MAX_VIP_PAYOUTS = 24`).
const MAX_GAMES: usize = 4;
/// Maximum candidate games verified on-chain per plan sync.
const MAX_CANDIDATES: usize = 16;

/// Cooldown and material-change thresholds for `UpdatePlan` pacing (fits a full
/// 30-day period comfortably within `MAX_VIP_UPDATES = 12`).
const PLAN_FINAL_WINDOW: u32 = 12 * 3_600;
const PLAN_FINAL_GAP: u32 = 30 * 60;
const PLAN_NEW_GAME_GAP: u32 = 12 * 3_600;
const PLAN_NORMAL_GAP: u32 = 48 * 3_600;
const PLAN_LATE_GAP: u32 = 5 * 86_400;
const PLAN_MIN_SHIFT_BPS: u32 = 500; // 5 % shift in escrow weights

/// Process-wide guard ensuring at most one `support_pay` runs at a time so
/// concurrent clicks cannot pop two confirmation windows.
static PAY_OPEN: AtomicBool = AtomicBool::new(false);

struct PayGuard;

impl PayGuard {
    fn enter() -> Result<Self, String> {
        PAY_OPEN
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self)
            .map_err(|_| "Оплата VIP уже открыта.".to_owned())
    }
}

impl Drop for PayGuard {
    fn drop(&mut self) {
        PAY_OPEN.store(false, Ordering::Release);
    }
}

static ON_VIP_UPDATED: std::sync::OnceLock<std::sync::Arc<dyn Fn() + Send + Sync>> =
    std::sync::OnceLock::new();

/// Registers a callback invoked when VIP status or wallet changes
/// (`main` dispatches `dodged-vip`).
pub(crate) fn on_vip_updated(notify: impl Fn() + Send + Sync + 'static) {
    let _ = ON_VIP_UPDATED.set(std::sync::Arc::new(notify));
}

pub(super) fn notify_vip_updated() {
    if let Some(notify) = ON_VIP_UPDATED.get() {
        notify();
    }
}

/// Process-wide in-memory cache of the current wallet's last proven `VipPass`
/// state so non-VIP accounts perform zero hourly TON RPCs (24 h monotonic TTL),
/// in-flight `BuyVip` transactions never get prematurely locked into 24 h
/// `Closed` suppression, and active passes skip redundant `GameSale`/`Prices`
/// reads when local playtime has not changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum KnownVip {
    Closed {
        wallet: TonAddress,
        checked_at: Instant,
    },
    PendingTx {
        wallet: TonAddress,
        expires_at: Instant,
    },
    Open {
        wallet: TonAddress,
        until: u32,
        seq: u32,
        checked_playtime: Option<[u8; 32]>,
        next_check_at: u32,
    },
}

static KNOWN_VIP: Mutex<Option<KnownVip>> = Mutex::new(None);
/// Shared per-`(pass_addr, until)` backoff for own `Distribute` broadcasts
/// (`30 s -> 60 s -> 300 s -> 3600 s`) so `keeper::own_vip` and `support::pay`
/// can never spin on an unconfirmed or failing `Distribute`.
static OWN_DISTRIBUTE_RETRY: Mutex<Option<(TonAddress, u32, u8, Instant)>> = Mutex::new(None);

const PENDING_TX_WINDOW: Duration = Duration::from_secs(300);

/// Updates [`KNOWN_VIP`] from any proven `VipPass` read (`support_status`,
/// `pay`, `sdk_host::vip`, `keeper::own_vip`). Returns `true` when the
/// user-visible status transitioned (open <-> closed or `until` changed).
pub(super) fn observe_vip(wallet: &TonAddress, pass: &VipPass, at: u32) -> bool {
    let Ok(mut guard) = KNOWN_VIP.lock() else {
        return false;
    };
    let open = pass
        .as_active()
        .and_then(|p| p.period.as_ref())
        .filter(|per| per.escrow > BigUint::ZERO || at < per.until);
    match open {
        Some(per) => {
            let (same_period, checked_playtime, next_check_at) = match guard.as_ref() {
                Some(KnownVip::Open {
                    wallet: w,
                    until,
                    seq,
                    checked_playtime,
                    next_check_at,
                }) if w == wallet && *until == per.until => {
                    if *seq == per.seq {
                        (true, *checked_playtime, *next_check_at)
                    } else {
                        (true, None, 0)
                    }
                }
                _ => (false, None, 0),
            };
            *guard = Some(KnownVip::Open {
                wallet: wallet.clone(),
                until: per.until,
                seq: per.seq,
                checked_playtime,
                next_check_at,
            });
            !same_period
        }
        None => {
            // While a `BuyVip` / `Distribute` tx is in flight, refuse to enter
            // 24 h `Closed` suppression on pre-confirmation reads.
            if let Some(KnownVip::PendingTx {
                wallet: w,
                expires_at,
            }) = guard.as_ref()
            {
                if w == wallet && Instant::now() < *expires_at {
                    return false;
                }
            }
            let was_open = matches!(
                guard.as_ref(),
                Some(KnownVip::Open { wallet: w, .. } | KnownVip::PendingTx { wallet: w, .. })
                    if w == wallet
            );
            *guard = Some(KnownVip::Closed {
                wallet: wallet.clone(),
                checked_at: Instant::now(),
            });
            was_open
        }
    }
}

pub(super) fn mark_pending_vip_tx(wallet: &TonAddress) {
    if let Ok(mut guard) = KNOWN_VIP.lock() {
        *guard = Some(KnownVip::PendingTx {
            wallet: wallet.clone(),
            expires_at: Instant::now() + PENDING_TX_WINDOW,
        });
    }
}

pub(super) fn known_vip(wallet: &TonAddress) -> Option<KnownVip> {
    let guard = KNOWN_VIP.lock().ok()?;
    match guard.as_ref()? {
        k @ KnownVip::Closed { wallet: w, .. } if w == wallet => Some(k.clone()),
        k @ KnownVip::PendingTx { wallet: w, .. } if w == wallet => Some(k.clone()),
        k @ KnownVip::Open { wallet: w, .. } if w == wallet => Some(k.clone()),
        _ => None,
    }
}

pub(super) fn forget_known_vip() {
    if let Ok(mut guard) = KNOWN_VIP.lock() {
        *guard = None;
    }
    if let Ok(mut retry) = OWN_DISTRIBUTE_RETRY.lock() {
        *retry = None;
    }
}

fn own_distribute_delay(strikes: u8) -> Duration {
    match strikes {
        0 | 1 => Duration::from_secs(30),
        2 => Duration::from_secs(60),
        3 => Duration::from_secs(300),
        _ => Duration::from_secs(3_600),
    }
}

/// Broadcasts own `Distribute(&payer)` with shared per-`(pass_addr, until)`
/// backoff (`30 s -> 60 s -> 300 s -> 3600 s`) so neither `keeper::own_vip` nor
/// interactive `support::pay` can spam `send_external`. Returns `Ok(delay)`
/// indicating how long until the next check/retry should run.
pub(super) fn try_own_distribute(
    pass_addr: &TonAddress,
    payer: &TonAddress,
    until: u32,
) -> anyhow::Result<Duration> {
    let now = Instant::now();
    let strikes = {
        let guard = OWN_DISTRIBUTE_RETRY
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((addr, u, strikes, next_at)) = guard.as_ref() {
            if addr == pass_addr && *u == until {
                if now < *next_at {
                    return Ok(next_at.saturating_duration_since(now));
                }
                *strikes
            } else {
                0
            }
        } else {
            0
        }
    };
    let next_strikes = strikes.saturating_add(1);
    let delay = own_distribute_delay(next_strikes);
    let body = dodged_ton::vip::distribute(payer)?;
    let res = ton_reads::send_external(pass_addr, &body);
    {
        let mut guard = OWN_DISTRIBUTE_RETRY
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some((pass_addr.clone(), until, next_strikes, Instant::now() + delay));
    }
    res?;
    Ok(delay)
}

fn remember_playtime_checked(
    wallet: &TonAddress,
    until: u32,
    seq: u32,
    hash: [u8; 32],
    next_check_at: u32,
) {
    if let Ok(mut guard) = KNOWN_VIP.lock() {
        *guard = Some(KnownVip::Open {
            wallet: wallet.clone(),
            until,
            seq,
            checked_playtime: Some(hash),
            next_check_at,
        });
    }
}

/// «VIP» as the profile dialog shows it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Support {
    /// Unix time the active VIP runs to, from TON (`now < until`); `None` when
    /// inactive or while an ended period is awaiting `Distribute`.
    until: Option<u64>,
    /// Unix end time of any open escrow period — set both while active
    /// (`until == Some(t)`) AND while closing (`until == None && end == Some(t)`
    /// with `pot > 0`).
    end: Option<u64>,
    /// Escrowed TON waiting for end-of-month distribution, nanoGRAM decimal
    /// string (`"0"` when no escrow period is open).
    pot: String,
    /// Local games played `>= MIN_PLAY` during the open period
    /// (`[end - VIP_TERM, end)`), longest first; empty when no period is open.
    played: Vec<Played>,
    /// Active split policy (`vip_split_for`), in basis points.
    split: VipSplit,
    /// Friendly TON address (`UQ…`) of the inviter active for this period / next buy.
    referrer: Option<String>,
    /// 5-digit referral code of the bound inviter, if any.
    inviter_code: Option<String>,
    days: u64,
    max_games: usize,
    /// The smallest payment, micro-USD₮.
    min: String,
    /// Why TON was not read (or [`FROZEN_PASS`]).
    error: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Played {
    game_key: String,
    seconds: u64,
}

fn status(
    state: &Path,
    chain: Result<Option<(VipPass, u32)>, String>,
    now: u64,
    family: &Family,
    referrer: Option<&TonAddress>,
) -> Support {
    let vip = &family.vip;
    let inviter_code = referrer
        .and_then(|_| super::referral::bound_inviter_code(state, wallet_address().as_ref(), family));
    let (chain, mut error) = match chain {
        Ok(chain) => (chain, None),
        Err(error) => (None, Some(error)),
    };
    let at_u64 = chain.as_ref().map_or(now, |(_, at)| u64::from(*at));
    let at_u32 = u32::try_from(at_u64).unwrap_or(u32::MAX);
    let pass = chain.as_ref().map(|(pass, _)| pass);
    if let Some(VipPass::Frozen) = pass {
        error = Some(FROZEN_PASS.to_owned());
    }
    let period = pass
        .and_then(VipPass::as_active)
        .and_then(|p| p.period.as_ref());
    let (until, end, pot, played) = match period {
        Some(per) if at_u32 < per.until => {
            let start = u64::from(per.until.saturating_sub(vip.term));
            let played = dodged_core::played::between(state, start, u64::from(per.until))
                .into_iter()
                .filter(|(_, seconds)| *seconds >= MIN_PLAY)
                .map(|(game_key, seconds)| Played { game_key, seconds })
                .collect();
            (
                Some(u64::from(per.until)),
                Some(u64::from(per.until)),
                per.escrow.to_string(),
                played,
            )
        }
        Some(per) if per.escrow > BigUint::ZERO => {
            let start = u64::from(per.until.saturating_sub(vip.term));
            let played = dodged_core::played::between(state, start, u64::from(per.until))
                .into_iter()
                .filter(|(_, seconds)| *seconds >= MIN_PLAY)
                .map(|(game_key, seconds)| Played { game_key, seconds })
                .collect();
            (None, Some(u64::from(per.until)), per.escrow.to_string(), played)
        }
        _ => (None, None, "0".to_owned(), Vec::new()),
    };
    Support {
        until,
        end,
        pot,
        played,
        split: vip_split_for(referrer.is_some()),
        referrer: referrer.map(|addr| address_shown(addr, false)),
        inviter_code,
        days: u64::from(vip.term) / 86_400,
        max_games: MAX_GAMES,
        min: MIN_SUM.to_string(),
        error,
    }
}

fn read_status() -> anyhow::Result<Support> {
    let state = dodged_core::Paths::state_dir()?;
    let family = ton_reads::family();
    let _ = ton_reads::forget_head_older_than(Duration::from_secs(5));
    let now = crate::freshness::unix_now();
    let wallet = wallet_address();
    let chain = match &wallet {
        Some(wallet) => match ton_reads::vip_pass_at(wallet, Freshness::Action) {
            Ok((pass, at)) => {
                let changed = observe_vip(wallet, &pass, at);
                let active_until = pass
                    .as_active()
                    .filter(|p| p.open_at(at))
                    .map_or(0, |p| p.until);
                note_vip(wallet.clone(), active_until);
                let needs_initial_plan = changed
                    && pass
                        .as_active()
                        .and_then(|p| p.period.as_ref())
                        .is_some_and(|per| {
                            at < per.until && per.escrow > BigUint::ZERO && per.plan.is_empty()
                        });
                if pass.as_active().is_some_and(|p| p.distributable_at(at)) || needs_initial_plan {
                    super::keeper::wake_vip();
                }
                Ok(Some((pass, at)))
            }
            Err(err) => Err(text(err)),
        },
        None => Ok(None),
    };
    let open_period_start = chain
        .as_ref()
        .ok()
        .and_then(|o| o.as_ref())
        .and_then(|(pass, at)| {
            let per = pass.as_active()?.period.as_ref()?;
            (*at < per.until || per.escrow > BigUint::ZERO)
                .then(|| u64::from(per.until.saturating_sub(family.vip.term)))
        });
    let referrer = match (&wallet, open_period_start) {
        (Some(payer), Some(start)) => super::referral::period_referrer(&state, payer, start, family),
        _ => super::referral::bound_referrer(&state, wallet.as_ref(), family),
    };
    Ok(status(&state, chain, now, family, referrer.as_ref()))
}

/// «VIP» of this account: the `VipPass` read with proofs at a fresh head and
/// this launcher's local playtime for the active period. TON errors are
/// reported in `error`.
#[tauri::command]
pub async fn support_status() -> Result<Support, String> {
    crate::work::blocking(read_status).await
}

/// «VIP на 30 дней» for `amount` dollars (`MIN_SUM`..=`MAX_PAYMENT`), paid in
/// GRAM at `lastRate` via `BuyVip` (70 % Treasury upfront + 30 % 30-day locked
/// escrow, or 60 % Treasury + 40 % escrow with a bound inviter). Nothing is
/// sent before the native confirmation window.
#[tauri::command]
pub async fn support_pay(amount: String) -> Result<Support, String> {
    crate::work::blocking(move || pay(offered(&amount)?)).await
}

/// `amount` as typed by the window, micro-USD₮, within
/// [`MIN_SUM`]..=[`MAX_PAYMENT`].
fn offered(amount: &str) -> Result<u128, String> {
    dollars_within(
        amount,
        MIN_SUM,
        MAX_PAYMENT,
        "Сумма VIP — от 10 $.",
        "Сумма VIP — до 100 000 $.",
    )
}

const ALREADY_ACTIVE: &str = "VIP уже активен до конца текущего периода.";
const CLOSING_PERIOD: &str =
    "Предыдущий период VIP завершается и распределяется. Подождите 10–15 секунд и повторите.";
const FROZEN_PASS: &str = "Контракт VIP заморожен: сначала разморозьте его пополнением.";

/// Whether a proven `GameSale` record is eligible for VIP support right now:
/// listed, not frozen, currently free, and has no pending price increase.
fn free_for_vip(record: &GameMutable, at: u32) -> bool {
    record.listed
        && !record.frozen
        && !record.needs_license(at)
        && record
            .pending_price
            .as_ref()
            .is_none_or(|p| p.price == BigUint::ZERO && p.price_usd == BigUint::ZERO)
}

/// Verified input of one qualifying free game for [`plan_vip_bps`].
#[derive(Clone, Debug)]
struct GameInput {
    game_key: GameKey,
    game_id: u64,
    weight: u64,
    /// Eligible `seller_payout` (already checked by `payout_ok`), or `None`
    /// when excluded (e.g. player is the game's own author or contract address).
    author: Option<TonAddress>,
    /// Eligible unsettled `(address, fresh_bytes, total_bytes)` seeders sorted
    /// largest `fresh_bytes` first.
    seeders: Vec<VipSeeder>,
}

/// Largest-remainder (Hamilton) integer apportionment of `total_bps` across
/// `weights`. Guarantees `sum(out) == total_bps` whenever `total_bps > 0` and
/// at least one weight is positive, while zero-weight entries always receive 0.
fn allocate_bps(total_bps: u16, weights: &[u128]) -> Vec<u16> {
    let total_weight: u128 = weights.iter().copied().sum();
    if total_bps == 0 || total_weight == 0 || weights.is_empty() {
        return vec![0; weights.len()];
    }
    let total = u128::from(total_bps);
    let mut out = vec![0u16; weights.len()];
    let mut remainders: Vec<(usize, u128, u128)> = Vec::with_capacity(weights.len());
    let mut assigned: u16 = 0;
    for (idx, &w) in weights.iter().enumerate() {
        if w == 0 {
            continue;
        }
        let num = total * w;
        let base = (num / total_weight) as u16;
        let rem = num % total_weight;
        out[idx] = base;
        assigned += base;
        remainders.push((idx, rem, w));
    }
    let leftover = usize::from(total_bps.saturating_sub(assigned));
    remainders.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });
    for (idx, _, _) in remainders.into_iter().take(leftover) {
        out[idx] += 1;
    }
    out
}

/// Splits `pool_bps` across all qualifying games' unsettled seeders globally
/// by verified `fresh_bytes` (largest first, capped at `max_lines`), using
/// Hamilton apportionment so `sum(bps) == pool_bps` exactly and iteratively
/// dropping the smallest entry while any surviving line would fall below
/// `min_payout`.
fn split_seeders_bps(
    escrow: &BigUint,
    pool_bps: u16,
    min_payout: &BigUint,
    games: &[&GameInput],
    max_lines: usize,
) -> Vec<VipPlanLine> {
    if pool_bps == 0 || max_lines == 0 {
        return Vec::new();
    }
    let pool_payout = (escrow * u32::from(pool_bps)) / 10_000u32;
    if pool_payout < *min_payout {
        return Vec::new();
    }
    let mut kept: Vec<(u64, TonAddress, u64)> = games
        .iter()
        .flat_map(|g| {
            g.seeders
                .iter()
                .filter(|s| s.fresh_bytes > 0)
                .map(move |s| (g.game_id, s.address.clone(), s.fresh_bytes))
        })
        .collect();
    kept.sort_by(|a, b| {
        b.2.cmp(&a.2)
            .then_with(|| a.0.cmp(&b.0))
            .then_with(|| a.1.hash_part.cmp(&b.1.hash_part))
    });
    kept.truncate(max_lines);
    while !kept.is_empty() {
        let weights: Vec<u128> = kept.iter().map(|(_, _, bytes)| u128::from(*bytes)).collect();
        let shares = allocate_bps(pool_bps, &weights);
        let all_ok = shares
            .iter()
            .all(|&bps| bps > 0 && (escrow * u32::from(bps)) / 10_000u32 >= *min_payout);
        if all_ok {
            return kept
                .into_iter()
                .zip(shares)
                .map(|((game_id, dest, _), bps)| VipPlanLine {
                    dest,
                    bps,
                    game_id,
                    role: ROLE_VIP_SEEDER,
                })
                .collect();
        }
        kept.pop();
    }
    Vec::new()
}

/// Splits `pool_bps` across `games` by playtime weight using Hamilton
/// apportionment. Games with `author == None` (e.g. self-authored) stay in the
/// denominator so their playtime share remains unallocated (flowing to
/// Treasury) and never inflates other recipients. Any eligible author falling
/// below `min_payout` is pruned and re-apportioned among the survivors.
fn split_authors_bps(
    escrow: &BigUint,
    pool_bps: u16,
    min_payout: &BigUint,
    games: &[&GameInput],
) -> Vec<VipPlanLine> {
    if pool_bps == 0 || games.is_empty() {
        return Vec::new();
    }
    let mut kept: Vec<&GameInput> = games.to_vec();
    loop {
        if !kept.iter().any(|g| g.author.is_some()) {
            return Vec::new();
        }
        let weights: Vec<u128> = kept.iter().map(|g| u128::from(g.weight)).collect();
        let shares = allocate_bps(pool_bps, &weights);
        let dust_idx = kept
            .iter()
            .zip(&shares)
            .enumerate()
            .filter(|(_, (g, &bps))| {
                g.author.is_some()
                    && (bps == 0 || (escrow * u32::from(bps)) / 10_000u32 < *min_payout)
            })
            .min_by_key(|(idx, (g, &bps))| (bps, g.weight, std::cmp::Reverse(*idx)))
            .map(|(idx, _)| idx);
        match dust_idx {
            Some(idx) => {
                kept.remove(idx);
            }
            None => {
                return kept
                    .into_iter()
                    .zip(shares)
                    .filter_map(|(g, bps)| {
                        let dest = g.author.as_ref()?;
                        (bps > 0).then(|| VipPlanLine {
                            dest: dest.clone(),
                            bps,
                            game_id: g.game_id,
                            role: ROLE_VIP,
                        })
                    })
                    .collect();
            }
        }
    }
}

/// Pure bps VIP plan builder for background `UpdatePlan`: maps verified free
/// games played during the period to basis-point weights (`sum <= 10_000`) of
/// the locked `escrow` pot.
///
/// Key invariants guaranteed for all inputs:
/// - `lines.len() <= max_payouts` (24)
/// - `lines.iter().all(|l| l.bps > 0)` and `sum(l.bps) <= 10_000`
/// - `sum(l.bps) == 10_000` exactly whenever all played games have eligible
///   authors and `curator_bps == 0` (no floor-rounding leakage to Treasury)
/// - every line pays `escrow * bps / 10_000 >= min_payout`
/// - author pool (`80 %` of escrow) is weighted strictly by playtime across
///   qualifying free games
/// - seeder pool (`20 %` of escrow) is weighted globally by unsettled verified
///   bytes across those same qualifying played free games
/// - when no eligible unsettled seeders exist, the seeder pool cascades to
///   eligible authors by playtime (and self-authored slices stay unallocated
///   for Treasury).
fn plan_vip_bps(
    escrow: &BigUint,
    min_payout: &BigUint,
    split: VipSplit,
    max_payouts: usize,
    games: &[GameInput],
    referrer: Option<&TonAddress>,
) -> Vec<VipPlanLine> {
    let bps_sum = split.treasury_bps + split.author_bps + split.seeder_bps + split.curator_bps;
    let non_treasury_bps = split.author_bps + split.seeder_bps + split.curator_bps;

    if bps_sum != 10_000
        || non_treasury_bps == 0
        || *escrow == BigUint::ZERO
        || max_payouts == 0
    {
        return Vec::new();
    }

    let pools = allocate_bps(
        10_000,
        &[
            u128::from(split.author_bps),
            u128::from(split.seeder_bps),
            u128::from(split.curator_bps),
        ],
    );
    let base_author_bps = pools[0];
    let base_seeder_bps = pools[1];
    let base_ref_bps = pools[2];

    let ref_line = referrer.and_then(|dest| {
        (base_ref_bps > 0 && (escrow * u32::from(base_ref_bps)) / 10_000u32 >= *min_payout).then(
            || VipPlanLine {
                dest: dest.clone(),
                bps: base_ref_bps,
                game_id: 0,
                role: ROLE_VIP_CURATOR,
            },
        )
    });
    let game_slots = max_payouts.saturating_sub(usize::from(ref_line.is_some()));
    let active_games: Vec<&GameInput> = games
        .iter()
        .filter(|g| g.weight > 0)
        .take(MAX_GAMES.min(game_slots))
        .collect();

    let mut lines = Vec::new();
    if !active_games.is_empty() && game_slots > 0 {
        let author_slots = active_games
            .iter()
            .filter(|g| g.author.is_some() && base_author_bps > 0)
            .count();
        let seeder_slots = game_slots.saturating_sub(author_slots);

        let seeder_lines = split_seeders_bps(
            escrow,
            base_seeder_bps,
            min_payout,
            &active_games,
            seeder_slots,
        );
        let author_pool_bps = if seeder_lines.is_empty() && base_author_bps > 0 {
            base_author_bps.saturating_add(base_seeder_bps)
        } else {
            base_author_bps
        };
        lines = split_authors_bps(escrow, author_pool_bps, min_payout, &active_games);
        lines.extend(seeder_lines);
    }
    if let Some(line) = ref_line {
        lines.push(line);
    }
    debug_assert!(lines.len() <= max_payouts);
    lines
}

/// Decision of [`plan_pacing`] on whether to broadcast `UpdatePlan` right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlanAction {
    /// Already synced, empty, expired, or out of updates: nothing to send.
    Skip,
    /// Broadcast `UpdatePlan` immediately.
    Send,
    /// Plan changed meaningfully, but cooldown holds until this Unix timestamp.
    WaitUntil(u32),
}

/// Total L1 bps shift (`sum(|old - new|) / 2`, or max diff) and whether a new
/// `game_id` entered the plan compared to the currently stored on-chain plan.
fn plan_diff(current: &[VipPlanLine], next: &[VipPlanLine]) -> (u32, bool) {
    let mut old_map: BTreeMap<(Vec<u8>, u64, u8), u16> = BTreeMap::new();
    let mut old_games: std::collections::BTreeSet<u64> = std::collections::BTreeSet::new();
    for line in current {
        old_games.insert(line.game_id);
        *old_map
            .entry((line.dest.hash_part.as_slice().to_vec(), line.game_id, line.role))
            .or_default() += line.bps;
    }
    let mut new_map: BTreeMap<(Vec<u8>, u64, u8), u16> = BTreeMap::new();
    let mut new_game = false;
    for line in next {
        if !old_games.contains(&line.game_id) {
            new_game = true;
        }
        *new_map
            .entry((line.dest.hash_part.as_slice().to_vec(), line.game_id, line.role))
            .or_default() += line.bps;
    }
    let mut abs_sum: u32 = 0;
    for (k, &v) in &old_map {
        let nv = new_map.get(k).copied().unwrap_or(0);
        abs_sum += u32::from(v.abs_diff(nv));
    }
    for (k, &v) in &new_map {
        if !old_map.contains_key(k) {
            abs_sum += u32::from(v);
        }
    }
    (abs_sum.div_ceil(2), new_game)
}

/// Smart pacing rule fitting a 30-day VIP period into `max_updates` (12):
/// - First non-empty plan (`period.plan.is_empty()`) goes immediately.
/// - Final 12 h before `until`: updates after 30 min gap so last-day play lands.
/// - Final slot (`seq + 1 == max_updates`) is reserved strictly for the final 12 h.
/// - New free game added: updates after 12 h gap (last 2 slots gated to final 3 d).
/// - Otherwise: updates when weight shift `>= 500 bps` (5 %) after 48 h gap
///   (last 2 slots gated to final 3 d).
/// - All `WaitUntil` deadlines are clamped to the start of the final 12 h window
///   so late-month shifts are never suppressed by an overshooting cooldown.
fn plan_pacing(
    period: &VipPeriod,
    new_plan: &[VipPlanLine],
    at: u32,
    max_updates: u32,
) -> PlanAction {
    if period.seq >= max_updates
        || at >= period.until
        || period.escrow == BigUint::ZERO
        || period.plan == new_plan
    {
        return PlanAction::Skip;
    }
    if period.plan.is_empty() {
        return if new_plan.is_empty() {
            PlanAction::Skip
        } else {
            PlanAction::Send
        };
    }
    let left = period.until.saturating_sub(at);
    let since_last = at.saturating_sub(period.plan_at);
    let final_start = period.until.saturating_sub(PLAN_FINAL_WINDOW);
    let final_ready = final_start.max(period.plan_at.saturating_add(PLAN_FINAL_GAP));
    if left <= PLAN_FINAL_WINDOW {
        return if since_last >= PLAN_FINAL_GAP {
            PlanAction::Send
        } else {
            PlanAction::WaitUntil(period.plan_at.saturating_add(PLAN_FINAL_GAP))
        };
    }
    // Always reserve the very last slot for the final 12 h window.
    if period.seq.saturating_add(1) >= max_updates {
        return PlanAction::WaitUntil(final_ready);
    }
    let (shift_bps, new_game) = plan_diff(&period.plan, new_plan);
    let low_slots = period.seq >= max_updates.saturating_sub(2);
    if low_slots && left > 3 * 86_400 {
        let late_start = period.until.saturating_sub(3 * 86_400);
        return PlanAction::WaitUntil(late_start.min(final_ready));
    }
    if new_game {
        return if since_last >= PLAN_NEW_GAME_GAP {
            PlanAction::Send
        } else {
            PlanAction::WaitUntil(
                period
                    .plan_at
                    .saturating_add(PLAN_NEW_GAME_GAP)
                    .min(final_ready),
            )
        };
    }
    // Clearing a non-empty plan (e.g. all played games became delisted/frozen)
    // has shift_bps == 10_000 >= PLAN_MIN_SHIFT_BPS and follows normal cadence.
    if shift_bps < PLAN_MIN_SHIFT_BPS {
        return PlanAction::WaitUntil(final_ready);
    }
    let min_gap = if low_slots {
        PLAN_LATE_GAP
    } else {
        PLAN_NORMAL_GAP
    };
    if since_last >= min_gap {
        PlanAction::Send
    } else {
        PlanAction::WaitUntil(period.plan_at.saturating_add(min_gap).min(final_ready))
    }
}

fn plan_input_hash(
    played: &[(String, u64)],
    seeders_digest: &[u8; 32],
    referrer: Option<&TonAddress>,
) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    for (k, secs) in played {
        h.update(k.as_bytes());
        h.update(&secs.to_le_bytes());
    }
    h.update(seeders_digest);
    if let Some(addr) = referrer {
        h.update(addr.hash_part.as_slice());
    }
    *h.finalize().as_bytes()
}

/// Whether `err` is a transient network/head/clock error rather than a proven
/// permanent record mismatch (`ReadError::Failed` or unconfigured record).
fn is_transient_ton_error(err: &anyhow::Error) -> bool {
    matches!(
        err.downcast_ref::<ReadError>(),
        Some(
            ReadError::Offline
                | ReadError::Stale
                | ReadError::Clock { .. }
                | ReadError::Forged
                | ReadError::Unsupported
        )
    )
}

fn verify_candidates(
    state: &Path,
    payer: &TonAddress,
    candidates: &[(GameKey, u64)],
) -> Result<(Vec<GameInput>, bool), String> {
    let mut verified: Vec<GameInput> = Vec::new();
    let mut definite_count = 0usize;
    for &(game, weight) in candidates {
        // Stop reading GameSale once we already have MAX_GAMES games with an
        // eligible author; self-authored games (`author == None`) might still
        // have no seeders, so keep scanning candidates to avoid hiding valid
        // 5th+ free games.
        if definite_count >= MAX_GAMES {
            break;
        }
        let read = match ton_reads::configured(game, Freshness::Action) {
            Ok(read) => read,
            Err(err) if is_transient_ton_error(&err) => return Err(text(err)),
            Err(_) => continue,
        };
        if !free_for_vip(&read.record, read.at) {
            continue;
        }
        let seller = read.record.keys.seller_payout;
        let own = [payer.clone(), crate::releases::sale(game)];
        let author_ok = payout_ok(&seller, Some(payer), &own, ton_reads::payout_allowed)
            .map_err(text)?;
        if author_ok {
            definite_count += 1;
        }
        verified.push(GameInput {
            game_key: game,
            game_id: read.game_id,
            weight,
            author: author_ok.then_some(seller),
            seeders: Vec::new(),
        });
    }
    let game_keys: Vec<GameKey> = verified.iter().map(|g| g.game_key).collect();
    let (mut seeders_by_game, incomplete) = vip_seeders_batch(&game_keys, payer, state);
    let games = verified
        .into_iter()
        .filter_map(|mut input| {
            input.seeders = seeders_by_game.remove(&input.game_key).unwrap_or_default();
            (input.author.is_some() || !input.seeders.is_empty()).then_some(input)
        })
        .take(MAX_GAMES)
        .collect();
    Ok((games, incomplete))
}

/// Called by the background keeper (`keeper::own_vip`) while an escrow period
/// is active (`at < period.until`): checks local playtime and cached hash FIRST
/// (zero DPAPI/PBKDF2 and zero extra TON RPCs when nothing changed or no
/// qualifying free games exist), verifies free games and seeders, applies
/// [`plan_pacing`], signs `PlanEntry` with `WalletStore::vip_signer()`, and
/// broadcasts external `UpdatePlan`.
///
/// Returns `Ok(Some(next_check_at))` when a deferred check or confirmation wait
/// is pending at a specific Unix timestamp (so `keeper` can schedule an exact
/// wake during the final hour).
pub(super) fn sync_plan(
    state: &Path,
    payer: &TonAddress,
    pass_addr: &TonAddress,
    period: &VipPeriod,
    at: u32,
    family: &Family,
) -> anyhow::Result<Option<u32>> {
    let Some(store) = wallet() else {
        return Ok(None);
    };
    if period.escrow == BigUint::ZERO
        || period.vip_key == [0u8; 32]
        || period.seq >= family.vip.max_updates
        || at >= period.until
    {
        return Ok(None);
    }

    // Promote any expired previous VIP period's seeder snapshot into
    // `Seeder.vip_settled` using proven TON block time `at` before reading
    // unsettled bytes (zero-write fast path when nothing expired).
    vip_finalize_expired(state, at);

    // Local playtime + unsettled seeder bytes pre-filter BEFORE DPAPI vault
    // decrypt and BEFORE any extra TON RPC!
    let start = u64::from(period.until.saturating_sub(family.vip.term));
    let referrer = super::referral::period_referrer(state, payer, start, family);
    let split = vip_split_for(referrer.is_some());
    let played: Vec<(String, u64)> =
        dodged_core::played::between(state, start, u64::from(period.until))
            .into_iter()
            .filter(|(_, seconds)| *seconds >= MIN_PLAY)
            .collect();
    if played.is_empty() && referrer.is_none() {
        return Ok(None);
    }
    let candidates: Vec<(GameKey, u64)> = played
        .iter()
        .filter_map(|(hex_key, seconds)| GameKey::from_hex(hex_key).map(|g| (g, *seconds)))
        .take(MAX_CANDIDATES)
        .collect();
    let candidate_keys: Vec<GameKey> = candidates.iter().map(|(g, _)| *g).collect();
    let seeders_digest = vip_fresh_digest(state, &candidate_keys);
    let cur_hash = plan_input_hash(&played, &seeders_digest, referrer.as_ref());
    if let Some(KnownVip::Open {
        until,
        seq,
        checked_playtime: Some(prev_hash),
        next_check_at,
        ..
    }) = known_vip(payer)
    {
        if until == period.until
            && seq == period.seq
            && prev_hash == cur_hash
            && (next_check_at == 0 || at < next_check_at)
        {
            return Ok((next_check_at > at).then_some(next_check_at));
        }
    }

    let vip_key = store.vip_public_key()?;
    if period.vip_key != vip_key {
        return Ok(None);
    }

    let (games, seeders_incomplete) = if candidates.is_empty() {
        (Vec::new(), false)
    } else {
        verify_candidates(state, payer, &candidates).map_err(anyhow::Error::msg)?
    };
    if seeders_incomplete {
        // Some candidate seeders still lack fresh TON `payout_allowed` verdicts:
        // defer rather than broadcasting a seederless plan or freezing `next_check_at = 0`.
        let retry_at = at.saturating_add(300);
        remember_playtime_checked(payer, period.until, period.seq, cur_hash, retry_at);
        return Ok(Some(retry_at));
    }
    let prices = ton_reads::prices()?;
    let min_payout = prices.min_payout(&family.constants);
    let new_plan = plan_vip_bps(
        &period.escrow,
        &min_payout,
        split,
        family.vip.max_payouts,
        &games,
        referrer.as_ref(),
    );

    match plan_pacing(period, &new_plan, at, family.vip.max_updates) {
        PlanAction::Skip => {
            remember_playtime_checked(payer, period.until, period.seq, cur_hash, 0);
            Ok(None)
        }
        PlanAction::WaitUntil(next_at) => {
            remember_playtime_checked(payer, period.until, period.seq, cur_hash, next_at);
            Ok(Some(next_at))
        }
        PlanAction::Send => {
            let next_seq = period
                .seq
                .checked_add(1)
                .ok_or_else(|| anyhow::anyhow!("vip plan seq overflow"))?;
            let valid_until = at.saturating_add(family.vip.plan_window);
            let entry = dodged_ton::vip::plan_entry(
                pass_addr,
                period.until,
                next_seq,
                valid_until,
                &new_plan,
            )?;
            let hash: [u8; 32] = entry.cell_hash().as_slice().try_into()?;
            let signature = store.vip_signer()?.sign_plan(&hash);
            let body = dodged_ton::vip::update_plan(&signature, &entry)?;
            ton_reads::send_external(pass_addr, &body)?;
            // Record the exact cumulative byte counts for games whose seeders
            // entered this plan so those bytes are settled once `until` passes
            // (never double-paid in the next VIP period, while newer downloads
            // and games with 0 seeder lines stay unsettled).
            let seeded_game_ids: std::collections::BTreeSet<u64> = new_plan
                .iter()
                .filter(|line| line.role == ROLE_VIP_SEEDER)
                .map(|line| line.game_id)
                .collect();
            let settled_snapshot: BTreeMap<GameKey, BTreeMap<String, u64>> = games
                .iter()
                .filter(|g| seeded_game_ids.contains(&g.game_id))
                .map(|g| {
                    let wallets = g
                        .seeders
                        .iter()
                        .map(|s| (hex::encode(s.address.hash_part.as_slice()), s.total_bytes))
                        .collect();
                    (g.game_key, wallets)
                })
                .collect();
            vip_record_pending(state, payer, period.until, settled_snapshot);
            // Hold off re-sending the exact same snapshot for 5 min while the block confirms.
            let confirm_at = at.saturating_add(300);
            remember_playtime_checked(payer, period.until, period.seq, cur_hash, confirm_at);
            Ok(Some(confirm_at))
        }
    }
}

fn pay(usd: u128) -> Result<Support, String> {
    let _guard = PayGuard::enter()?;
    let payer = wallet_address().ok_or("Войдите в аккаунт, чтобы оформить VIP.")?;
    let store = wallet().ok_or("Войдите в аккаунт, чтобы оформить VIP.")?;
    let state = dodged_core::Paths::state_dir().map_err(text)?;
    let family = ton_reads::family();
    let _ = ton_reads::forget_head();
    let (pass, at) = ton_reads::vip_pass_at(&payer, Freshness::Action).map_err(text)?;
    observe_vip(&payer, &pass, at);
    let pass_addr = family.vip_pass(&payer).map_err(text)?;
    let deployed = match &pass {
        VipPass::Absent => false,
        VipPass::Frozen => return Err(FROZEN_PASS.to_owned()),
        VipPass::Active(active) => {
            if let Some(per) = &active.period {
                if at < per.until {
                    return Err(ALREADY_ACTIVE.to_owned());
                }
                if per.escrow > BigUint::ZERO {
                    // Period ended with open escrow: trigger permissionless Distribute
                    // immediately (rate-limited via shared backoff) so the player can
                    // start a new month seconds later.
                    let _ = try_own_distribute(&pass_addr, &payer, per.until);
                    mark_pending_vip_tx(&payer);
                    forget_vip();
                    super::keeper::wake_vip_after(30);
                    return Err(CLOSING_PERIOD.to_owned());
                }
            }
            true
        }
    };
    let rate = ton_reads::usd_rate(Freshness::Action).map_err(text)?;
    let old = crate::freshness::old_rate(rate.value.last_at, rate.gen_utime);
    let nano = gram_of_dollars(usd, &rate.value.last_rate)?;
    let prices = ton_reads::prices().map_err(text)?;
    let least = prices.vip_min(family);
    if BigUint::from(nano) < least {
        return Err(format!(
            "По курсу сети это меньше {} GRAM: выберите сумму больше.",
            super::wallet_commands::grams(&least)
        ));
    }

    let referrer = super::referral::bound_referrer(&state, Some(&payer), family);
    let split = vip_split_for(referrer.is_some());
    let treasury_bps = split.treasury_bps as u16;
    let nano_big = BigUint::from(nano);
    let treasury_part_big = &nano_big * u32::from(treasury_bps) / 10_000u32;
    let escrow_big = &nano_big - &treasury_part_big;
    let treasury_part = u128::try_from(&treasury_part_big).map_err(|e| e.to_string())?;
    let escrow = u128::try_from(&escrow_big).map_err(|e| e.to_string())?;
    let min_payout = prices.min_payout(&family.constants);
    if escrow > 0 && escrow_big < min_payout {
        return Err(format!(
            "Эскроу-часть меньше минимальной выплаты ({} GRAM): выберите сумму больше.",
            super::wallet_commands::grams(&min_payout)
        ));
    }
    let has_key = escrow > 0;
    let vip_key = if has_key {
        store.vip_public_key().map_err(text)?
    } else {
        [0u8; 32]
    };

    // Always query `rent_due` (0 for Nonexist, exact debt for Uninit/Active).
    let due = ton_reads::rent_due(&pass_addr, &prices).map_err(text)?;
    let value_big = dodged_ton::fees::buy_vip_value(
        family,
        &prices,
        &nano_big,
        treasury_bps,
        has_key,
        &due,
    );
    let value = u128::try_from(value_big).map_err(|e| e.to_string())?;
    // First deploy attaches VipPass StateInit (~16k bits / ~32 cells): verify the
    // wallet covers its own external + internal forward fee before opening the window.
    if !deployed {
        let deploy_fee_big = dodged_ton::fees::distribute_import_fees(family, &prices) * 2u32;
        let deploy_fee = u128::try_from(&deploy_fee_big).unwrap_or(0);
        if deploy_fee > WALLET_FEE {
            let balance = ton_reads::proven_balance(&payer).map_err(text)?;
            covers_with_fee(value, deploy_fee, balance)?;
        }
    }

    let query = dodged_ton::new_query_id();
    let message = buy_message(
        family,
        &payer,
        deployed,
        nano,
        treasury_bps,
        &vip_key,
        value,
        query,
    )?;
    let total_reserve = value.saturating_sub(nano);
    let asked = question(
        usd,
        nano,
        old,
        treasury_part,
        escrow,
        total_reserve,
        split,
        referrer.as_ref(),
        family.vip.term,
    );
    let mark_sent = || -> u64 {
        let sent_now = crate::freshness::unix_now();
        super::referral::note_vip_buy(&state, &payer, sent_now, referrer.as_ref());
        mark_pending_vip_tx(&payer);
        forget_vip();
        // Schedule a background check ~30 s later (after block inclusion) instead of
        // emitting `dodged-vip` synchronously before the tx lands in TON.
        super::keeper::wake_vip_after(30);
        sent_now
    };
    match send_after_window(Window::Question(&asked), || Ok(vec![message])) {
        Ok(Some(_)) => {
            let sent_now = mark_sent();
            Ok(status(
                &state,
                Ok(Some((pass, at))),
                sent_now,
                family,
                referrer.as_ref(),
            ))
        }
        Ok(None) => Err("VIP не оформлен: оплата не подтверждена в окне DODGED.".to_owned()),
        Err(err) => {
            if err.maybe_sent() {
                mark_sent();
            }
            Err(err.to_string())
        }
    }
}

/// `BuyVip` of `nano` from `payer` to its own `VipPass`, carrying `value`
/// (`buy_vip_value`); a pass that is not deployed yet gets its StateInit.
#[allow(clippy::too_many_arguments)]
fn buy_message(
    family: &Family,
    payer: &TonAddress,
    deployed: bool,
    nano: u128,
    treasury_bps: u16,
    vip_key: &[u8; 32],
    value: u128,
    query: u64,
) -> Result<Outgoing, String> {
    let message = || -> anyhow::Result<Outgoing> {
        let body = dodged_ton::vip::buy_vip(query, &BigUint::from(nano), treasury_bps, vip_key)?;
        let init = (!deployed)
            .then(|| family.vip_pass_init(payer))
            .transpose()?;
        Ok(Outgoing {
            dest: family.vip_pass(payer)?,
            value_nanoton: value,
            body,
            init,
            bounce: true,
        })
    };
    message().map_err(text)
}

/// What the native confirmation window asks: sum in dollars and GRAM, immediate
/// Treasury share, 30-day locked escrow, silent background plan updates funded
/// by the gas reserve, permissionless end-of-month `Distribute`, IP-to-wallet
/// privacy notice for seeders, and non-refund / non-auto-renew disclosure.
fn short_addr(addr: &TonAddress) -> String {
    let s = address_shown(addr, false);
    if s.len() > 14 {
        format!("{}…{}", &s[..6], &s[s.len() - 5..])
    } else {
        s
    }
}

#[allow(clippy::too_many_arguments)]
fn question(
    usd: u128,
    nano: u128,
    old: Option<u32>,
    treasury_part: u128,
    escrow: u128,
    reserve: u128,
    split: VipSplit,
    referrer: Option<&TonAddress>,
    term: u32,
) -> String {
    let days = term / 86_400;
    let headline = format!(
        "VIP на {days} дней: {} $ — {} GRAM по курсу сети.",
        dollars(&BigUint::from(usd)),
        gram(nano)
    );
    let mut lines = vec![headline];
    lines.extend(old.map(rate_line));
    if escrow == 0 {
        lines.push(format!(
            "Вся сумма ({} GRAM) уйдёт в казну сети сразу.",
            gram(treasury_part)
        ));
    } else {
        let t_pct = split.treasury_bps / 100;
        let e_pct = 100 - t_pct;
        let a_pct = split.author_bps / 100;
        let s_pct = split.seeder_bps / 100;
        let r_pct = split.curator_bps / 100;
        lines.push(format!(
            "{t_pct} % ({} GRAM) уйдёт в казну сети сразу; {e_pct} % ({} GRAM) заблокируется на вашем контракте VIP на {days} дней.",
            gram(treasury_part),
            gram(escrow),
        ));
        if r_pct > 0 {
            if let Some(ref_addr) = referrer {
                lines.push(format!(
                    "Из заблокированной суммы {r_pct} % от VIP пойдёт пригласившему ({}), а по реально сыгранным бесплатным играм — {a_pct} % авторам и {s_pct} % раздающим (лаунчер в фоне обновляет план выплат без окна кошелька за счёт запаса на газ {} GRAM). В конце срока любой участник сети вызовет распределение, а неиспользованный запас на газ вернётся сдачей. Если бесплатных игр не будет, нераспределённый остаток уйдёт в казну.",
                    short_addr(ref_addr),
                    gram(reserve),
                ));
            } else {
                lines.push(format!(
                    "В течение {days} дней лаунчер будет в фоне обновлять план выплат по реально сыгранным бесплатным играм ({a_pct} % авторам, {s_pct} % раздающим, без окна кошелька — за счёт запаса на газ {} GRAM). В конце срока любой участник сети вызовет распределение, а неиспользованный запас на газ вернётся сдачей. Если бесплатных игр не будет, вся заблокированная сумма уйдёт в казну.",
                    gram(reserve),
                ));
            }
        } else {
            lines.push(format!(
                "В течение {days} дней лаунчер будет в фоне обновлять план выплат по реально сыгранным бесплатным играм ({a_pct} % авторам, {s_pct} % раздающим, без окна кошелька — за счёт запаса на газ {} GRAM). В конце срока любой участник сети вызовет распределение, а неиспользованный запас на газ вернётся сдачей. Если бесплатных игр не будет, вся заблокированная сумма уйдёт в казну.",
                gram(reserve),
            ));
        }
        if split.seeder_bps > 0 {
            lines.push(
                "Раздающие увидят выплату от вашего контракта VIP и узнают, что ваш кошелёк качал эти игры с их узлов."
                    .to_owned(),
            );
        }
    }
    lines.extend([
        "Срок VIP увидят игры и их серверы. Возврата нет, само не продлевается.".to_owned(),
        String::new(),
        "Отправить?".to_owned(),
    ]);
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::wallet_commands::GRAM;

    fn account(byte: u8) -> TonAddress {
        TonAddress::new(0, tonlib_core::TonHash::from([byte; 32]))
    }

    fn sample_prices() -> dodged_ton::fees::Prices {
        dodged_ton::fees::Prices {
            flat_gas_limit: 100,
            flat_gas_price: 6_667,
            gas_price: 4_369_067,
            lump_price: 66_667,
            bit_price: 4_369_067,
            cell_price: 436_906_667,
            bit_price_ps: 0,
            cell_price_ps: 135,
            storage: Vec::new(),
        }
    }

    #[test]
    fn default_vip_split_is_valid_and_above_onchain_floor() {
        let family = ton_reads::family();
        let sum = VIP_SPLIT.treasury_bps
            + VIP_SPLIT.author_bps
            + VIP_SPLIT.seeder_bps
            + VIP_SPLIT.curator_bps;
        assert_eq!(sum, 10_000);
        assert!(VIP_SPLIT.treasury_bps >= family.vip.min_treasury_bps);
        assert_eq!(
            (
                VIP_SPLIT.treasury_bps,
                VIP_SPLIT.author_bps,
                VIP_SPLIT.seeder_bps,
                VIP_SPLIT.curator_bps
            ),
            (7_000, 2_400, 600, 0)
        );
    }

    #[test]
    fn a_payment_is_any_sum_in_dollars_from_the_smallest() {
        let family = ton_reads::family();
        for (typed, micro) in [
            ("10", 10 * USD),
            ("25", 25 * USD),
            ("100,5", 1005 * USD / 10),
            ("100000", MAX_PAYMENT),
        ] {
            assert_eq!(offered(typed), Ok(micro));
        }
        for refused in ["0.5", "2.5", "9.99", "1000000", "", "-1", "10.555"] {
            assert!(offered(refused).is_err(), "{refused}");
        }
        assert_eq!(offered("9.99"), Err("Сумма VIP — от 10 $.".to_owned()));
        assert_eq!(
            offered("100000.01"),
            Err("Сумма VIP — до 100 000 $.".to_owned())
        );
        let rate = BigUint::from(956_551_378u64);
        assert_eq!(gram_of_dollars(10 * USD, &rate), Ok(9_565_513_780));
        assert_eq!(
            gram_of_dollars(10 * USD, &BigUint::ZERO),
            Err("Курс сети пока не известен: повторите позже.".to_owned())
        );
        let prices = sample_prices();
        let least = prices.vip_min(family);
        assert_eq!(least, BigUint::from(250_001_250u32));
        let at =
            |rate: u128| BigUint::from(gram_of_dollars(MIN_SUM, &BigUint::from(rate)).unwrap());
        assert!(at(GRAM / 40 + 1_000) >= least);
        assert!(at(GRAM / 40) < least);
    }

    fn vip_seeder(byte: u8, fresh_bytes: u64) -> VipSeeder {
        VipSeeder {
            address: account(byte),
            fresh_bytes,
            total_bytes: fresh_bytes,
        }
    }

    fn game_key(byte: u8) -> GameKey {
        GameKey([byte; 32])
    }

    #[test]
    fn bps_planner_splits_escrow_80_20_matching_50_40_10_vip() {
        let min = BigUint::from(10_000_050u32);
        let escrow = BigUint::from(5 * GRAM); // 50 % of 10 GRAM VIP
        let games = vec![GameInput {
            game_key: game_key(7),
            game_id: 7,
            weight: 3_600,
            author: Some(account(0xa1)),
            seeders: vec![vip_seeder(0xb1, 300), vip_seeder(0xb2, 100)],
        }];
        let lines = plan_vip_bps(&escrow, &min, VIP_SPLIT, 24, &games, None);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], VipPlanLine { dest: account(0xa1), bps: 8_000, game_id: 7, role: ROLE_VIP });
        assert_eq!(lines[1], VipPlanLine { dest: account(0xb1), bps: 1_500, game_id: 7, role: ROLE_VIP_SEEDER });
        assert_eq!(lines[2], VipPlanLine { dest: account(0xb2), bps: 500, game_id: 7, role: ROLE_VIP_SEEDER });
        let total_bps: u32 = lines.iter().map(|l| u32::from(l.bps)).sum();
        assert_eq!(total_bps, 10_000);
    }

    #[test]
    fn authors_follow_playtime_while_seeders_follow_bytes_across_games() {
        let min = BigUint::from(10_000_050u32);
        let escrow = BigUint::from(5 * GRAM);
        let gib = 1u64 << 30;
        let mib = 1u64 << 20;
        // Game 1: 90 % of playtime, 200 MiB download.
        // Game 2: 10 % of playtime, 50 GiB download (256x more bandwidth).
        let games = vec![
            GameInput {
                game_key: game_key(1),
                game_id: 1,
                weight: 5_400, // 90 % of playtime
                author: Some(account(0xa1)),
                seeders: vec![vip_seeder(0xb1, 200 * mib)],
            },
            GameInput {
                game_key: game_key(2),
                game_id: 2,
                weight: 600, // 10 % of playtime
                author: Some(account(0xa2)),
                seeders: vec![vip_seeder(0xb2, 50 * gib)],
            },
        ];
        let lines = plan_vip_bps(&escrow, &min, VIP_SPLIT, 24, &games, None);
        // Authors split 80 % of escrow strictly by playtime (90/10 -> 7200 / 800).
        let a1 = lines.iter().find(|l| l.dest == account(0xa1)).unwrap();
        let a2 = lines.iter().find(|l| l.dest == account(0xa2)).unwrap();
        assert_eq!(a1.bps, 7_200, "90 % of 80 % author pool");
        assert_eq!(a2.bps, 800, "10 % of 80 % author pool");
        // Seeders split 20 % of escrow strictly by verified bytes across qualifying games:
        // 200 MiB / 50.2 GiB is ~0.39 % of 1 GRAM (< 0.01 GRAM dust), so the 50 GiB
        // seeder gets the full 2 000 bps (Game 1's 200 MiB stays unsettled for later).
        let b2 = lines.iter().find(|l| l.dest == account(0xb2)).unwrap();
        assert_eq!(b2.bps, 2_000);
        assert!(lines.iter().all(|l| l.dest != account(0xb1)));
        let total_bps: u32 = lines.iter().map(|l| u32::from(l.bps)).sum();
        assert_eq!(total_bps, 10_000);

        // When both games have meaningful byte shares (10 GiB vs 40 GiB) with equal playtime,
        // authors split 50/50 while seeders split 20/80 by bytes.
        let balanced = vec![
            GameInput {
                game_key: game_key(1),
                game_id: 1,
                weight: 3_600,
                author: Some(account(0xa1)),
                seeders: vec![vip_seeder(0xb1, 10 * gib)],
            },
            GameInput {
                game_key: game_key(2),
                game_id: 2,
                weight: 3_600,
                author: Some(account(0xa2)),
                seeders: vec![vip_seeder(0xb2, 40 * gib)],
            },
        ];
        let lines = plan_vip_bps(&escrow, &min, VIP_SPLIT, 24, &balanced, None);
        assert_eq!(lines.iter().find(|l| l.dest == account(0xa1)).unwrap().bps, 4_000);
        assert_eq!(lines.iter().find(|l| l.dest == account(0xa2)).unwrap().bps, 4_000);
        assert_eq!(lines.iter().find(|l| l.dest == account(0xb1)).unwrap().bps, 400);
        assert_eq!(lines.iter().find(|l| l.dest == account(0xb2)).unwrap().bps, 1_600);
        assert_eq!(lines.iter().map(|l| u32::from(l.bps)).sum::<u32>(), 10_000);
    }

    #[test]
    fn hamilton_apportionment_reaches_exact_10000_bps_and_prunes_author_dust() {
        let min = BigUint::from(10_000_050u32);
        let escrow = BigUint::from(20 * GRAM);
        // 3 equal games × 7 equal seeders (non-divisible by 10 000): zero bps lost to floor!
        let games: Vec<GameInput> = (1..=3u64)
            .map(|id| GameInput {
                game_key: game_key(id as u8),
                game_id: id,
                weight: 1_000,
                author: Some(account(id as u8)),
                seeders: (0..7u8)
                    .map(|s| vip_seeder(0x40 + (id as u8) * 10 + s, 1_000))
                    .collect(),
            })
            .collect();
        let lines = plan_vip_bps(&escrow, &min, VIP_SPLIT, 24, &games, None);
        assert_eq!(lines.len(), 24, "3 authors + 21 seeders");
        let author_sum: u32 = lines
            .iter()
            .filter(|l| l.role == ROLE_VIP)
            .map(|l| u32::from(l.bps))
            .sum();
        let seeder_sum: u32 = lines
            .iter()
            .filter(|l| l.role == ROLE_VIP_SEEDER)
            .map(|l| u32::from(l.bps))
            .sum();
        assert_eq!(author_sum, 8_000);
        assert_eq!(seeder_sum, 2_000);
        assert_eq!(author_sum + seeder_sum, 10_000);

        // Author dust pruning on small escrow (0.25 GRAM): tiny 1 % author (< 0.01 GRAM)
        // is pruned and re-apportioned to the surviving author instead of leaking to Treasury.
        let small_escrow = BigUint::from(250_000_000u32);
        let skewed = vec![
            GameInput {
                game_key: game_key(1),
                game_id: 1,
                weight: 990,
                author: Some(account(0xa1)),
                seeders: vec![],
            },
            GameInput {
                game_key: game_key(2),
                game_id: 2,
                weight: 10,
                author: Some(account(0xa2)),
                seeders: vec![],
            },
        ];
        let lines = plan_vip_bps(&small_escrow, &min, VIP_SPLIT, 24, &skewed, None);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].dest, account(0xa1));
        assert_eq!(lines[0].bps, 10_000);

        // Mixed self-authored (50 %) + third-party (50 %) with 0 seeders: self-authored
        // half stays unallocated (Treasury), third-party gets its exact 50 % (5 000 bps).
        let mixed = vec![
            GameInput {
                game_key: game_key(1),
                game_id: 1,
                weight: 1_000,
                author: None,
                seeders: vec![],
            },
            GameInput {
                game_key: game_key(2),
                game_id: 2,
                weight: 1_000,
                author: Some(account(0xa2)),
                seeders: vec![],
            },
        ];
        let lines = plan_vip_bps(&escrow, &min, VIP_SPLIT, 24, &mixed, None);
        assert_eq!(lines.len(), 1);
        assert_eq!((lines[0].dest.clone(), lines[0].bps), (account(0xa2), 5_000));
    }

    #[test]
    fn empty_seeders_cascade_to_author_and_dust_is_pruned() {
        let min = BigUint::from(10_000_050u32);
        let escrow = BigUint::from(5 * GRAM);

        // No seeders -> author gets full 10 000 bps of escrow (= 50 % of VIP).
        let no_seeders = vec![GameInput {
            game_key: game_key(1),
            game_id: 1,
            weight: 1_200,
            author: Some(account(0xa1)),
            seeders: vec![],
        }];
        let lines = plan_vip_bps(&escrow, &min, VIP_SPLIT, 24, &no_seeders, None);
        assert_eq!(lines.len(), 1);
        assert_eq!((lines[0].role, lines[0].bps), (ROLE_VIP, 10_000));

        // Author excluded -> author's 80 % stays unallocated (Treasury), seeder gets 20 %.
        let self_author = vec![GameInput {
            game_key: game_key(1),
            game_id: 1,
            weight: 1_200,
            author: None,
            seeders: vec![vip_seeder(0xb1, 100)],
        }];
        let lines = plan_vip_bps(&escrow, &min, VIP_SPLIT, 24, &self_author, None);
        assert_eq!(lines.len(), 1);
        assert_eq!((lines[0].role, lines[0].bps), (ROLE_VIP_SEEDER, 2_000));

        // Dust seeder (1 / 1001 of 1 GRAM < 0.01 GRAM) is pruned; survivor keeps full 2000 bps.
        let dust_game = vec![GameInput {
            game_key: game_key(1),
            game_id: 1,
            weight: 1,
            author: Some(account(0xa1)),
            seeders: vec![vip_seeder(0xb1, 1_000), vip_seeder(0xb2, 1)],
        }];
        let lines = plan_vip_bps(&escrow, &min, VIP_SPLIT, 24, &dust_game, None);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].dest, account(0xb1));
        assert_eq!(lines[1].bps, 2_000);

        // 4 games × 15 seeders -> capped at 24 lines total, exact sum == 10 000, all >= min.
        let big_escrow = BigUint::from(50 * GRAM);
        let many: Vec<GameInput> = (1..=4u64)
            .map(|id| GameInput {
                game_key: game_key(id as u8),
                game_id: id,
                weight: 1,
                author: Some(account(id as u8)),
                seeders: (0..15u8)
                    .map(|s| vip_seeder(0x50 + (id as u8) * 15 + s, 1_000))
                    .collect(),
            })
            .collect();
        let lines = plan_vip_bps(&big_escrow, &min, VIP_SPLIT, 24, &many, None);
        assert_eq!(lines.len(), 24);
        assert_eq!(lines.iter().map(|l| u32::from(l.bps)).sum::<u32>(), 10_000);
        assert!(lines.iter().all(|l| (&big_escrow * u32::from(l.bps)) / 10_000u32 >= min));
    }

    #[test]
    fn referral_takes_10_pct_from_treasury_and_pays_even_without_free_games() {
        let min = BigUint::from(10_000_050u32);
        let escrow = BigUint::from(4 * GRAM); // 40 % of 10 GRAM VIP (60 % Treasury)
        let split = vip_split_for(true);
        assert_eq!(
            (split.treasury_bps, split.author_bps, split.seeder_bps, split.curator_bps),
            (6_000, 2_400, 600, 1_000)
        );
        let inviter = account(0xee);

        // No free games played -> inviter still gets 2 500 bps of 40 % escrow (= 10 % of VIP);
        // remaining 7 500 bps of escrow (= 30 % of VIP) flows back to Treasury on Distribute.
        let solo = plan_vip_bps(&escrow, &min, split, 24, &[], Some(&inviter));
        assert_eq!(solo.len(), 1);
        assert_eq!(
            solo[0],
            VipPlanLine {
                dest: inviter.clone(),
                bps: 2_500,
                game_id: 0,
                role: ROLE_VIP_CURATOR,
            }
        );

        // Free game with author + seeder -> 60 % author (24 % VIP), 15 % seeder (6 % VIP),
        // 25 % inviter (10 % VIP), exact sum 10 000 bps.
        let games = vec![GameInput {
            game_key: game_key(7),
            game_id: 7,
            weight: 3_600,
            author: Some(account(0xa1)),
            seeders: vec![vip_seeder(0xb1, 400)],
        }];
        let lines = plan_vip_bps(&escrow, &min, split, 24, &games, Some(&inviter));
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], VipPlanLine { dest: account(0xa1), bps: 6_000, game_id: 7, role: ROLE_VIP });
        assert_eq!(lines[1], VipPlanLine { dest: account(0xb1), bps: 1_500, game_id: 7, role: ROLE_VIP_SEEDER });
        assert_eq!(lines[2], VipPlanLine { dest: inviter.clone(), bps: 2_500, game_id: 0, role: ROLE_VIP_CURATOR });
        assert_eq!(lines.iter().map(|l| u32::from(l.bps)).sum::<u32>(), 10_000);

        // Verify the encoded UpdatePlan satisfies every on-chain check of `vip-pass.tolk::validatePlan`
        // and `doDistribute` payout math (`mulDivFloor(4 GRAM, 2500, 10000) == 1 GRAM == 10 % of 10 GRAM`).
        let family = ton_reads::family();
        let payer = account(0x11);
        let pass = family.vip_pass(&payer).unwrap();
        for plan in [&solo, &lines] {
            assert!(!plan.is_empty() && plan.len() <= family.vip.max_payouts);
            let total_bps: u32 = plan.iter().map(|l| u32::from(l.bps)).sum();
            assert!(total_bps <= 10_000);
            for line in plan {
                assert!(line.bps > 0);
                assert!(matches!(line.role, ROLE_VIP | ROLE_VIP_SEEDER | ROLE_VIP_CURATOR));
                assert!(line.dest != payer && line.dest != pass && line.dest != family.treasury);
                let payout = (&escrow * u32::from(line.bps)) / 10_000u32;
                assert!(payout >= min);
            }
            let entry = dodged_ton::vip::plan_entry(&pass, 1_900_000_000, 1, 1_900_003_600, plan).unwrap();
            let body = dodged_ton::vip::update_plan(&[7u8; 64], &entry).unwrap();
            assert!(body.bit_len() > 0);
        }
        // Exact referral share: 2500 / 10000 of 4 GRAM escrow = 1 GRAM = 10 % of 10 GRAM VIP.
        let ref_payout = (&escrow * u32::from(solo[0].bps)) / 10_000u32;
        assert_eq!(ref_payout, BigUint::from(GRAM));
    }

    #[test]
    fn plan_input_hash_changes_when_seeder_bytes_arrive_without_playtime_change() {
        let played = vec![(game_key(1).to_hex(), 1_200)];
        let h1 = plan_input_hash(&played, &[1u8; 32], None);
        let h2 = plan_input_hash(&played, &[2u8; 32], None);
        let h3 = plan_input_hash(&played, &[1u8; 32], Some(&account(0xee)));
        assert_ne!(h1, h2);
        assert_ne!(h1, h3);
        assert_eq!(h1, plan_input_hash(&played, &[1u8; 32], None));
    }

    #[test]
    fn plan_pacing_locks_first_game_immediately_and_paces_into_12_slots() {
        let day = 86_400u32;
        let start = 1_900_000_000u32;
        let until = start + 30 * day;
        let g1 = vec![VipPlanLine {
            dest: account(1),
            bps: 10_000,
            game_id: 1,
            role: ROLE_VIP,
        }];
        let g1_shifted = vec![
            VipPlanLine { dest: account(1), bps: 9_000, game_id: 1, role: ROLE_VIP },
            VipPlanLine { dest: account(2), bps: 1_000, game_id: 1, role: ROLE_VIP_SEEDER },
        ];
        let g1_tiny = vec![
            VipPlanLine { dest: account(1), bps: 9_800, game_id: 1, role: ROLE_VIP },
            VipPlanLine { dest: account(2), bps: 200, game_id: 1, role: ROLE_VIP_SEEDER },
        ];
        let g1_and_g2 = vec![
            VipPlanLine { dest: account(1), bps: 5_000, game_id: 1, role: ROLE_VIP },
            VipPlanLine { dest: account(3), bps: 5_000, game_id: 2, role: ROLE_VIP },
        ];
        let mut period = VipPeriod {
            until,
            vip_key: [7; 32],
            escrow: BigUint::from(5 * GRAM),
            seq: 0,
            plan_at: 0,
            total_bps: 0,
            plan: Vec::new(),
        };
        // First real plan sends immediately!
        assert_eq!(plan_pacing(&period, &g1, start + 600, 12), PlanAction::Send);
        assert_eq!(plan_pacing(&period, &[], start + 600, 12), PlanAction::Skip);

        // Once stored, identical plan skips.
        period.seq = 1;
        period.plan_at = start + 600;
        period.total_bps = 10_000;
        period.plan = g1.clone();
        assert_eq!(plan_pacing(&period, &g1, start + 5 * day, 12), PlanAction::Skip);

        // New game respects 12 h cooldown then sends.
        assert!(matches!(
            plan_pacing(&period, &g1_and_g2, period.plan_at + 3_600, 12),
            PlanAction::WaitUntil(_)
        ));
        assert_eq!(
            plan_pacing(&period, &g1_and_g2, period.plan_at + PLAN_NEW_GAME_GAP, 12),
            PlanAction::Send
        );

        // Tiny 2 % shift defers until final 12 h window; 10 % shift sends after 48 h.
        assert_eq!(
            plan_pacing(&period, &g1_tiny, period.plan_at + 3 * day, 12),
            PlanAction::WaitUntil(until - PLAN_FINAL_WINDOW)
        );
        assert!(matches!(
            plan_pacing(&period, &g1_shifted, period.plan_at + day, 12),
            PlanAction::WaitUntil(_)
        ));
        assert_eq!(
            plan_pacing(&period, &g1_shifted, period.plan_at + PLAN_NORMAL_GAP, 12),
            PlanAction::Send
        );

        // Final 12 h window captures even small shifts after 30 min gap.
        assert_eq!(
            plan_pacing(&period, &g1_tiny, until - 3_600, 12),
            PlanAction::Send
        );

        // Late-month WaitUntil MUST clamp to PLAN_FINAL_WINDOW (never overshoot past `until`)!
        period.plan_at = until - 36 * 3_600;
        assert_eq!(
            plan_pacing(&period, &g1_shifted, until - 14 * 3_600, 12),
            PlanAction::WaitUntil(until - PLAN_FINAL_WINDOW)
        );

        // Clearing a non-empty plan when all previously planned games became ineligible is allowed.
        period.plan_at = start + 600;
        assert_eq!(
            plan_pacing(&period, &[], period.plan_at + PLAN_NORMAL_GAP, 12),
            PlanAction::Send
        );

        // Final slot (seq == 11 of 12) is strictly reserved for the final 12 h window.
        period.seq = 11;
        assert_eq!(
            plan_pacing(&period, &g1_and_g2, until - 2 * day, 12),
            PlanAction::WaitUntil(until - PLAN_FINAL_WINDOW)
        );
        assert_eq!(
            plan_pacing(&period, &g1_and_g2, until - 3_600, 12),
            PlanAction::Send
        );

        // Exhausted 12 updates -> always Skip.
        period.seq = 12;
        assert_eq!(plan_pacing(&period, &g1_and_g2, until - 3_600, 12), PlanAction::Skip);

        // PendingTx protects against 24 h Closed lockout on pre-confirmation reads.
        let buyer = account(0x44);
        forget_known_vip();
        mark_pending_vip_tx(&buyer);
        assert!(!observe_vip(&buyer, &VipPass::Absent, start));
        assert!(matches!(known_vip(&buyer), Some(KnownVip::PendingTx { .. })));
        forget_known_vip();
    }

    #[test]
    fn the_payment_is_a_buy_vip_to_the_payers_vip_pass() {
        let (family, payer) = (ton_reads::family(), account(0x44));
        let value = 5 * GRAM + GRAM / 10;
        let vip_key = [0x55; 32];
        let first = buy_message(family, &payer, false, 5 * GRAM, 5_000, &vip_key, value, 7).unwrap();
        let pass = family.vip_pass(&payer).unwrap();
        assert_eq!(first.dest, pass);
        assert!(first.bounce && first.value_nanoton == value);
        let body = dodged_ton::vip::buy_vip(7, &BigUint::from(5 * GRAM), 5_000, &vip_key).unwrap();
        assert_eq!(first.body, body);
        assert_eq!(first.init, Some(family.vip_pass_init(&payer).unwrap()));

        let next = buy_message(family, &payer, true, 5 * GRAM, 5_000, &vip_key, value, 7).unwrap();
        assert_eq!(next.init, None);
        assert_eq!(next.body, first.body);
    }

    #[test]
    fn the_window_discloses_escrow_background_updates_and_seeder_privacy() {
        let term = ton_reads::family().vip.term;
        let asked = question(
            10 * USD,
            10 * GRAM,
            None,
            7 * GRAM,
            3 * GRAM,
            92_419_217,
            VIP_SPLIT,
            None,
            term,
        );
        assert!(asked.contains("70 % (7 GRAM) уйдёт в казну сети сразу"), "{asked}");
        assert!(asked.contains("30 % (3 GRAM) заблокируется на вашем контракте VIP на 30 дней"), "{asked}");
        assert!(asked.contains("в фоне обновлять план выплат"), "{asked}");
        assert!(asked.contains("любой участник сети вызовет распределение"), "{asked}");
        assert!(asked.contains("качал эти игры с их узлов"), "{asked}");
        assert!(asked.ends_with("\n\nОтправить?"));

        let inviter = account(0xee);
        let asked_ref = question(
            10 * USD,
            10 * GRAM,
            None,
            6 * GRAM,
            4 * GRAM,
            92_419_217,
            vip_split_for(true),
            Some(&inviter),
            term,
        );
        assert!(asked_ref.contains("60 % (6 GRAM) уйдёт в казну сети сразу"), "{asked_ref}");
        assert!(asked_ref.contains("40 % (4 GRAM) заблокируется на вашем контракте VIP на 30 дней"), "{asked_ref}");
        assert!(asked_ref.contains("10 % от VIP пойдёт пригласившему"), "{asked_ref}");

        let last_at = 1_794_787_200u32;
        let old = crate::freshness::old_rate(last_at, last_at + 3 * 86_400);
        let asked_old = question(10 * USD, 10 * GRAM, old, 10 * GRAM, 0, 0, VIP_SPLIT, None, term);
        assert!(asked_old.contains("Курс сети от 16.11.2026."), "{asked_old}");
        assert!(asked_old.contains("Вся сумма (10 GRAM) уйдёт в казну"), "{asked_old}");
    }

    #[test]
    fn status_distinguishes_inactive_active_closing_and_frozen_states() {
        use dodged_ton::read::VipPassState;
        let dir = tempfile::tempdir().unwrap();
        let family = ton_reads::family();
        let wallet = account(0x44);
        let day = |n: u64| n * 86_400;
        let (g1, g2) = ("ab".repeat(32), "cd".repeat(32));
        // g1 played BEFORE period starts; g2 played INSIDE period.
        dodged_core::played::add(dir.path(), &g1, day(10), 2 * MIN_PLAY).unwrap();
        dodged_core::played::add(dir.path(), &g2, day(25), MIN_PLAY).unwrap();

        // 1. Inactive (`Absent`).
        let inactive = status(
            dir.path(),
            Ok(Some((VipPass::Absent, day(26) as u32))),
            day(26),
            family,
            None,
        );
        assert_eq!((inactive.until, inactive.end, inactive.pot.as_str(), inactive.error), (None, None, "0", None));
        assert!(inactive.played.is_empty());

        // 2. Active (`at < until`): counts ONLY playtime inside `[until - 30d, until)`.
        let until = (day(20) + u64::from(family.vip.term)) as u32;
        let active_state = VipPassState {
            network: family.network_id,
            treasury: family.treasury.clone(),
            wallet: wallet.clone(),
            until,
            period: Some(VipPeriod {
                until,
                vip_key: [1; 32],
                escrow: BigUint::from(5 * GRAM),
                seq: 0,
                plan_at: 0,
                total_bps: 0,
                plan: Vec::new(),
            }),
        };
        let active = status(
            dir.path(),
            Ok(Some((VipPass::Active(active_state.clone()), day(26) as u32))),
            day(26),
            family,
            None,
        );
        assert_eq!(active.until, Some(u64::from(until)));
        assert_eq!(active.end, Some(u64::from(until)));
        assert_eq!(active.pot, (5 * GRAM).to_string());
        assert_eq!(active.played.len(), 1);
        assert_eq!(active.played[0].game_key, g2);

        // 3. Closing (`at >= until && escrow > 0`): until = None, end = Some(until), pot > 0.
        let closing = status(
            dir.path(),
            Ok(Some((VipPass::Active(active_state), until + 10))),
            u64::from(until + 10),
            family,
            None,
        );
        assert_eq!(closing.until, None);
        assert_eq!(closing.end, Some(u64::from(until)));
        assert_eq!(closing.pot, (5 * GRAM).to_string());

        // 4. Frozen.
        let frozen = status(
            dir.path(),
            Ok(Some((VipPass::Frozen, day(26) as u32))),
            day(26),
            family,
            None,
        );
        assert_eq!(frozen.error.as_deref(), Some(FROZEN_PASS));

        // 5. Concurrent `PayGuard::enter` refuses a second in-flight call.
        let _first = PayGuard::enter().unwrap();
        assert!(PayGuard::enter().is_err());
    }

    #[test]
    fn vip_needs_an_account() {
        crate::core::sign::TEST_ANSWER.set(Some(Box::new(|_| panic!("window"))));
        let refused = pay(10 * USD).unwrap_err();
        assert!(refused.contains("Войдите в аккаунт"), "{refused}");
    }
}
