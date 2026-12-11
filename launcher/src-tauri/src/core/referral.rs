//! 5-digit VIP referral codes (`state/referral.json`) synced via DODGED's
//! iroh network (`dodged/referrals/1`):
//! - Each account gets a random 5-digit code (`00000`..`99999`), changeable
//!   anytime in «Кабинет рефералки»; its `code -> TON wallet` binding is
//!   signed by the wallet's device delegation and published to DODGED iroh
//!   open nodes (works even while «Раздавать» is off).
//! - When downloading a free game for the first time (or in the cabinet), a
//!   player may enter a friend's 5-digit code. The launcher resolves the
//!   signed record from DODGED iroh, verifies the inviter's TON wallet, and
//!   routes 10 % of future VIP payments from Treasury's share (`70 % -> 60 %`
//!   Treasury + `10 %` inviter via `VipPass` escrow `ROLE_VIP_CURATOR`,
//!   `game_id = 0`).

use crate::core::wallet_commands::{address_shown, wallet, wallet_address};
use crate::delivery::Delivery;
use crate::freshness::unix_now;
use crate::ton_reads;
use dodged_sdk_proto::referral::{is_valid_code, normalize_code, resolve_winner};
use dodged_ton::{parse_address, Family};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tonlib_core::{TonAddress, TonHash};

const INVALID_CODE: &str = "Введите ровно 5 цифр реферального кода.";
const OWN_CODE: &str = "Нельзя указать собственный реферальный код.";
const FORBIDDEN_CODE: &str = "Этот адрес нельзя указать как реферальный код.";
const ALREADY_BOUND: &str = "Реферальный код уже привязан.";
const NOT_FOUND: &str =
    "Код не найден в сети DODGED. Проверьте цифры или подождите подключения к сети.";
const CODE_TAKEN: &str = "Этот код уже занят в сети DODGED — выберите другие 5 цифр.";

/// Re-sign own referral record every 7 days (matching delegation renewal).
const RESIGN_SECS: u64 = 7 * 86_400;
/// Republish own signed referral record to open iroh nodes every 15 minutes.
const REPUBLISH_INTERVAL: Duration = Duration::from_secs(15 * 60);
/// Retry interval while 0 remote peers have stored our code yet (DHT boot / offline).
const RETRY_INTERVAL: Duration = Duration::from_secs(30);

static PUBLISH_WAKE: AtomicBool = AtomicBool::new(false);

/// Snapshot of the inviter active when a specific wallet sent `BuyVip`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LastVipBuy {
    pub wallet: String,
    pub at: u64,
    pub referrer: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReferralState {
    /// Player's own 5-digit referral code (`"00000"`..`"99999"`), randomly
    /// assigned once an account exists and changeable anytime.
    #[serde(default)]
    pub own_code: Option<String>,
    /// Canonical raw `0:hex` of the wallet that owns `own_code`.
    #[serde(default)]
    pub own_wallet: Option<String>,
    /// Hex-encoded latest signed `ReferralRecord` for `own_code`.
    #[serde(default)]
    pub own_signed: Option<String>,
    /// Unix time when `own_signed` was signed.
    #[serde(default)]
    pub own_signed_at: Option<u64>,
    /// Last count of DODGED iroh nodes that stored `own_signed`.
    #[serde(default)]
    pub published_peers: u32,
    /// Referral code last confirmed stored on remote DODGED iroh nodes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_code: Option<String>,
    /// Unix time when `published_code` was last confirmed stored on peers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<u64>,
    /// Whether the referral prompt was already completed or skipped on a
    /// free-game download.
    #[serde(default)]
    pub asked: bool,
    /// Bound inviter's 5-digit referral code (immutable once set).
    #[serde(default)]
    pub inviter_code: Option<String>,
    /// Bound inviter TON wallet in canonical raw `0:<64 hex>` (immutable once set).
    #[serde(default)]
    pub referrer: Option<String>,
    /// Unix timestamp (seconds) when `referrer` was bound.
    #[serde(default)]
    pub bound_at: Option<u64>,
    /// Snapshot of the latest `BuyVip` sent by this launcher, scoped by wallet
    /// and timestamp so switching wallets or binding mid-period never leaks.
    #[serde(default)]
    pub last_buy: Option<LastVipBuy>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferralView {
    pub asked: bool,
    /// Bound inviter's 5-digit referral code, if any.
    pub inviter_code: Option<String>,
    /// Friendly non-bounceable TON address (`UQ…` / testnet `0Q…`) of the bound inviter.
    pub referrer: Option<String>,
    /// This account's own 5-digit referral code (if an account exists).
    pub own_code: Option<String>,
    /// Number of DODGED iroh nodes that stored the latest publish.
    pub published_peers: u32,
}

fn file(dir: &Path) -> PathBuf {
    dir.join("referral.json")
}

pub(crate) fn load_referral(dir: &Path) -> ReferralState {
    dodged_core::load_json(&file(dir)).unwrap_or_default()
}

/// Uniform random 5-digit decimal code `"00000"`..`"99999"` using OS CSPRNG.
fn random_five_digits() -> String {
    let mut buf = [0u8; 4];
    let _ = getrandom::getrandom(&mut buf);
    let n = u32::from_le_bytes(buf) % 100_000;
    format!("{n:05}")
}

/// Verifies that `addr` can legally receive `VipPass` `Share` payouts for `payer`:
/// basechain, not the payer's own wallet, not any Store/family contract
/// (`treasury`, `store_root`, `board`, `usd_rate`), and not `VipPass(payer)`.
pub(crate) fn valid_referrer(
    addr: &TonAddress,
    payer: Option<&TonAddress>,
    family: &Family,
) -> Result<(), String> {
    if addr.workchain != 0 {
        return Err(FORBIDDEN_CODE.to_owned());
    }
    if payer.is_some_and(|w| w == addr) {
        return Err(OWN_CODE.to_owned());
    }
    if *addr == family.treasury
        || *addr == family.store_root
        || *addr == family.board.address
        || *addr == family.usd_rate.address
    {
        return Err(FORBIDDEN_CODE.to_owned());
    }
    if payer
        .and_then(|w| family.vip_pass(w).ok())
        .is_some_and(|pass| pass == *addr)
    {
        return Err(FORBIDDEN_CODE.to_owned());
    }
    Ok(())
}

fn validated(
    raw: Option<&str>,
    payer: Option<&TonAddress>,
    family: &Family,
) -> Option<TonAddress> {
    let addr = parse_address(raw?).ok()?;
    valid_referrer(&addr, payer, family).ok()?;
    Some(addr)
}

/// Bound inviter for upcoming `BuyVip` (and UI preview when no VIP period is open).
pub(crate) fn bound_referrer(
    dir: &Path,
    payer: Option<&TonAddress>,
    family: &Family,
) -> Option<TonAddress> {
    let state = load_referral(dir);
    validated(state.referrer.as_deref(), payer, family)
}

/// Bound 5-digit inviter code (when a valid inviter is stored).
pub(crate) fn bound_inviter_code(
    dir: &Path,
    payer: Option<&TonAddress>,
    family: &Family,
) -> Option<String> {
    let state = load_referral(dir);
    validated(state.referrer.as_deref(), payer, family)?;
    state.inviter_code.filter(|c| is_valid_code(c))
}

/// Inviter eligible for an already-open VIP period starting at `period_start`.
/// Never retroactively steals from a 30 % escrow period paid before binding,
/// and isolates snapshots per wallet + period timestamp.
pub(crate) fn period_referrer(
    dir: &Path,
    payer: &TonAddress,
    period_start: u64,
    family: &Family,
) -> Option<TonAddress> {
    let state = load_referral(dir);
    if let Some(buy) = &state.last_buy {
        if buy.wallet == payer.to_hex() && period_start.abs_diff(buy.at) <= 86_400 {
            return validated(buy.referrer.as_deref(), Some(payer), family);
        }
    }
    if state.bound_at.unwrap_or(0) <= period_start.saturating_add(60) {
        return validated(state.referrer.as_deref(), Some(payer), family);
    }
    None
}

/// Snapshots which inviter (if any) was active for `payer` at `BuyVip` time.
pub(crate) fn note_vip_buy(
    dir: &Path,
    payer: &TonAddress,
    at: u64,
    referrer: Option<&TonAddress>,
) {
    let snapshot = LastVipBuy {
        wallet: payer.to_hex(),
        at,
        referrer: referrer.map(TonAddress::to_hex),
    };
    let _ = dodged_core::update_json(&file(dir), |state: &mut ReferralState| {
        state.last_buy = Some(snapshot);
        Ok(())
    });
}

fn view_of(state: &ReferralState, payer: Option<&TonAddress>, family: &Family) -> ReferralView {
    let valid_ref = validated(state.referrer.as_deref(), payer, family);
    let own_code = match (payer, &state.own_wallet, &state.own_code) {
        (Some(w), Some(owner), Some(code)) if *owner == w.to_hex() && is_valid_code(code) => {
            Some(code.clone())
        }
        _ => None,
    };
    ReferralView {
        asked: state.asked,
        inviter_code: valid_ref
            .as_ref()
            .and_then(|_| state.inviter_code.clone().filter(|c| is_valid_code(c))),
        referrer: valid_ref.map(|addr| address_shown(&addr, false)),
        own_code,
        published_peers: if payer.is_some() {
            state.published_peers
        } else {
            0
        },
    }
}

/// Ensures the active account has a random 5-digit code stored in `referral.json`
/// (and wakes the background iroh publisher when newly assigned or wallet switched).
pub(crate) fn ensure_own_code(dir: &Path, payer: Option<&TonAddress>, family: &Family) -> ReferralView {
    let mut state = load_referral(dir);
    if let Some(w) = payer {
        let wallet_hex = w.to_hex();
        let needs_new = state.own_wallet.as_deref() != Some(wallet_hex.as_str())
            || !state.own_code.as_deref().is_some_and(is_valid_code);
        if needs_new {
            let code = random_five_digits();
            if let Ok(updated) =
                dodged_core::update_json(&file(dir), |stored: &mut ReferralState| {
                    if stored.own_wallet.as_deref() != Some(wallet_hex.as_str())
                        || !stored.own_code.as_deref().is_some_and(is_valid_code)
                    {
                        stored.own_wallet = Some(wallet_hex.clone());
                        stored.own_code = Some(code.clone());
                        stored.own_signed = None;
                        stored.own_signed_at = None;
                        stored.published_peers = 0;
                        stored.published_code = None;
                        stored.published_at = None;
                    }
                    Ok(stored.clone())
                })
            {
                state = updated;
                PUBLISH_WAKE.store(true, Ordering::Release);
            }
        }
    }
    view_of(&state, payer, family)
}

/// View of the stored referral state for `ViewState` / UI (ensuring an own
/// 5-digit code exists whenever an account is signed in).
pub(crate) fn referral_view(
    dir: &Path,
    payer: Option<&TonAddress>,
    family: &Family,
) -> ReferralView {
    ensure_own_code(dir, payer, family)
}

/// Signs (if needed / older than 7 days) and publishes this account's own
/// 5-digit referral code to DODGED's iroh network. When `force` is false and
/// sharing is off, skips waking `--role=net` if the same code was already
/// replicated within [`RESIGN_SECS`] (records live 30 days on open nodes).
fn publish_own_once(
    paths: Option<&dodged_core::Paths>,
    delivery: &Delivery,
    force: bool,
) -> Option<u32> {
    let payer = wallet_address()?;
    let store = wallet()?;
    let dir = match paths {
        Some(p) => p.ensure_state().ok()?,
        None => dodged_core::Paths::state_dir().ok()?,
    };
    let family = ton_reads::family();
    let now = unix_now();
    let view = ensure_own_code(&dir, Some(&payer), family);
    let code = view.own_code?;
    let state = load_referral(&dir);
    let fresh_age = |at: Option<u64>| at.is_some_and(|at| now >= at && now - at < RESIGN_SECS);
    let need_sign = state.own_signed.is_none() || !fresh_age(state.own_signed_at);
    let freshly_published = !need_sign
        && state.published_peers > 0
        && state.published_code.as_deref() == Some(code.as_str())
        && fresh_age(state.published_at);
    if !force && !delivery.sharing_requested() {
        if freshly_published {
            return Some(state.published_peers);
        }
        if ton_reads::is_offline() {
            return None;
        }
    }
    let signed = if need_sign {
        let bytes = store
            .sign_referral(&dir, ton_reads::TESTNET, &code, false)
            .ok()?;
        let hex_bytes = hex::encode(&bytes);
        let _ = dodged_core::update_json(&file(&dir), |stored: &mut ReferralState| {
            if stored.own_code.as_deref() == Some(code.as_str()) {
                stored.own_signed = Some(hex_bytes.clone());
                stored.own_signed_at = Some(now);
            }
            Ok(())
        });
        bytes
    } else {
        hex::decode(state.own_signed.as_deref()?).ok()?
    };
    let stored = delivery.publish_referral(code.clone(), signed).ok()?;
    let _ = dodged_core::update_json(&file(&dir), |s: &mut ReferralState| {
        if s.own_code.as_deref() == Some(code.as_str()) {
            s.published_peers = stored;
            if stored > 0 {
                s.published_code = Some(code.clone());
                s.published_at = Some(now);
            }
        }
        Ok(())
    });
    Some(stored)
}

/// Bounded backoff when no remote iroh peers are reachable (`30 -> 60 -> 120 -> 300 s`).
fn retry_wait(strikes: u32) -> Duration {
    let shift = strikes.min(3);
    let secs = RETRY_INTERVAL.as_secs().saturating_mul(1u64 << shift);
    Duration::from_secs(secs.min(300))
}

/// Background worker started by `main`: keeps this account's 5-digit referral
/// code signed and replicated on open DODGED iroh nodes (even while sharing is off).
/// Retries with bounded backoff until at least one peer stores the code, then every 15 min.
pub(crate) fn run_publisher(paths: Option<dodged_core::Paths>, delivery: Delivery) {
    // Give the launcher / DHT a brief moment to boot before the first push.
    std::thread::sleep(Duration::from_secs(4));
    let mut next_wait = Duration::ZERO;
    let mut last_try = std::time::Instant::now();
    let mut strikes: u32 = 0;
    loop {
        let woken = PUBLISH_WAKE.swap(false, Ordering::AcqRel);
        if woken || last_try.elapsed() >= next_wait {
            if wallet_address().is_some() {
                if woken {
                    strikes = 0;
                }
                let stored = publish_own_once(paths.as_ref(), &delivery, woken).unwrap_or(0);
                last_try = std::time::Instant::now();
                if stored > 0 {
                    strikes = 0;
                    next_wait = REPUBLISH_INTERVAL;
                } else {
                    next_wait = retry_wait(strikes);
                    strikes = strikes.saturating_add(1);
                }
            }
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

/// Changes this account's own 5-digit referral code, checking in DODGED iroh
/// that no other wallet currently owns it, revoking the old code, and
/// publishing the new signed binding to DODGED iroh.
fn sdk_network() -> i32 {
    if ton_reads::TESTNET {
        dodged_sdk_proto::ticket::TESTNET
    } else {
        dodged_sdk_proto::ticket::MAINNET
    }
}

pub(crate) fn change_own_code(
    dir: &Path,
    new_code_raw: &str,
    delivery: &Delivery,
) -> Result<ReferralView, String> {
    let payer = wallet_address().ok_or("Войдите в аккаунт, чтобы задать реферальный код.")?;
    let store = wallet().ok_or("Войдите в аккаунт, чтобы задать реферальный код.")?;
    let family = ton_reads::family();
    let code = normalize_code(new_code_raw).ok_or_else(|| INVALID_CODE.to_owned())?;
    let now = unix_now();
    let payer_hash: [u8; 32] = payer
        .hash_part
        .as_slice()
        .try_into()
        .map_err(|_| FORBIDDEN_CODE.to_owned())?;

    let prev_state = load_referral(dir);
    if prev_state.inviter_code.as_deref() == Some(code.as_str()) {
        return Err(CODE_TAKEN.to_owned());
    }

    // Check if another wallet already owns `code` in DODGED's iroh network.
    if let Ok(existing) = delivery.find_referral(code.clone()) {
        if let Some(owner) = resolve_winner(&existing, &code, sdk_network(), now) {
            if owner != payer_hash {
                return Err(CODE_TAKEN.to_owned());
            }
        }
    }

    let old_code = prev_state
        .own_code
        .filter(|c| is_valid_code(c) && c != &code && prev_state.own_wallet.as_deref() == Some(payer.to_hex().as_str()));

    let signed = store
        .sign_referral(dir, ton_reads::TESTNET, &code, false)
        .map_err(|e| format!("Не удалось подписать реферальный код: {e:#}"))?;
    let stored_peers = delivery.publish_referral(code.clone(), signed.clone()).unwrap_or(0);

    // Best-effort revocation of previous 5-digit code so it becomes free again.
    if let Some(old) = old_code {
        if let Ok(revoke_bytes) = store.sign_referral(dir, ton_reads::TESTNET, &old, true) {
            let delivery_bg = delivery.clone();
            std::thread::spawn(move || {
                let _ = delivery_bg.publish_referral(old, revoke_bytes);
            });
        }
    }

    let signed_hex = hex::encode(&signed);
    let wallet_hex = payer.to_hex();
    let next = dodged_core::update_json(&file(dir), |state: &mut ReferralState| {
        state.own_wallet = Some(wallet_hex.clone());
        state.own_code = Some(code.clone());
        state.own_signed = Some(signed_hex.clone());
        state.own_signed_at = Some(now);
        state.published_peers = stored_peers;
        if stored_peers > 0 {
            state.published_code = Some(code.clone());
            state.published_at = Some(now);
        } else {
            state.published_code = None;
            state.published_at = None;
        }
        Ok(state.clone())
    })
    .map_err(|err| format!("Не удалось сохранить реферальный код: {err:#}"))?;
    if stored_peers == 0 {
        PUBLISH_WAKE.store(true, Ordering::Release);
    }
    Ok(view_of(&next, Some(&payer), family))
}

/// Core binding logic separated from network lookup for pure unit testing:
/// marks skipped when `code` is `None`/blank, or binds `(code, resolved_wallet)`
/// once after checking validity.
pub(crate) fn bind_resolved(
    dir: &Path,
    code: Option<&str>,
    resolved_wallet: Option<[u8; 32]>,
    payer: Option<&TonAddress>,
    family: &Family,
    now: u64,
) -> Result<ReferralView, String> {
    let binding = match code.map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some(raw) => {
            let digits = normalize_code(raw).ok_or_else(|| INVALID_CODE.to_owned())?;
            let current = load_referral(dir);
            if current.own_code.as_deref() == Some(digits.as_str()) {
                return Err(OWN_CODE.to_owned());
            }
            let wallet_bytes = resolved_wallet.ok_or_else(|| NOT_FOUND.to_owned())?;
            let addr = TonAddress::new(0, TonHash::from(wallet_bytes));
            valid_referrer(&addr, payer, family)?;
            Some((digits, addr))
        }
    };
    let next = dodged_core::update_json(&file(dir), |state: &mut ReferralState| {
        if let Some((digits, addr)) = &binding {
            let hex = addr.to_hex();
            if let Some(existing) = &state.referrer {
                if existing != &hex {
                    anyhow::bail!("{ALREADY_BOUND}");
                }
            } else {
                state.inviter_code = Some(digits.clone());
                state.referrer = Some(hex);
                state.bound_at = Some(now);
            }
        }
        state.asked = true;
        Ok(state.clone())
    })
    .map_err(|err| {
        let msg = err.to_string();
        if msg.contains(ALREADY_BOUND) {
            ALREADY_BOUND.to_owned()
        } else {
            format!("Не удалось сохранить реферальный код: {err:#}")
        }
    })?;
    Ok(view_of(&next, payer, family))
}

/// Saves a 5-digit inviter code (resolving its signed wallet mapping from
/// DODGED's iroh network) or marks the free-game prompt skipped when `code`
/// is `None`/blank.
pub(crate) fn save_referral(
    dir: &Path,
    code: Option<&str>,
    payer: Option<&TonAddress>,
    family: &Family,
    delivery: &Delivery,
    now: u64,
) -> Result<ReferralView, String> {
    let Some(raw) = code.map(str::trim).filter(|s| !s.is_empty()) else {
        return bind_resolved(dir, None, None, payer, family, now);
    };
    let digits = normalize_code(raw).ok_or_else(|| INVALID_CODE.to_owned())?;
    let current = load_referral(dir);
    if current.own_code.as_deref() == Some(digits.as_str()) {
        return Err(OWN_CODE.to_owned());
    }
    let records = delivery.find_referral(digits.clone())?;
    let winner = resolve_winner(&records, &digits, sdk_network(), now);
    bind_resolved(dir, Some(&digits), winner, payer, family, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(byte: u8) -> TonAddress {
        TonAddress::new(0, TonHash::from([byte; 32]))
    }

    #[test]
    fn own_code_is_five_digits_and_persists_per_wallet() {
        let dir = tempfile::tempdir().unwrap();
        let family = ton_reads::family();
        let payer = account(0x11);
        let payer2 = account(0x12);

        let v1 = ensure_own_code(dir.path(), Some(&payer), family);
        let code1 = v1.own_code.expect("random 5-digit code");
        assert!(is_valid_code(&code1), "got {code1}");

        // Second call returns the exact same code.
        let v1_again = ensure_own_code(dir.path(), Some(&payer), family);
        assert_eq!(v1_again.own_code.as_deref(), Some(code1.as_str()));

        // Switching wallets rotates own_wallet properly.
        let v2 = ensure_own_code(dir.path(), Some(&payer2), family);
        assert!(v2.own_code.as_deref().is_some_and(is_valid_code));

        // Logged-out view hides previous account's own_code and peer count.
        let logged_out = referral_view(dir.path(), None, family);
        assert_eq!(logged_out.own_code, None);
        assert_eq!(logged_out.published_peers, 0);
    }

    #[test]
    fn save_referral_validates_five_digits_self_contracts_skip_and_immutability() {
        let dir = tempfile::tempdir().unwrap();
        let family = ton_reads::family();
        let payer = account(0x11);
        let payer2 = account(0x12);
        let inviter = account(0x22);
        let other = account(0x33);

        // Fresh install: not asked, no referrer, random 5-digit own code generated.
        let init = referral_view(dir.path(), Some(&payer), family);
        assert!(!init.asked);
        assert_eq!(init.referrer, None);
        assert_eq!(init.inviter_code, None);
        let own = init.own_code.clone().unwrap();
        assert!(is_valid_code(&own));

        // Non-5-digit input and own 5-digit code are rejected.
        assert!(bind_resolved(dir.path(), Some("abcde"), Some([0x22; 32]), Some(&payer), family, 100).is_err());
        assert!(bind_resolved(dir.path(), Some("1234"), Some([0x22; 32]), Some(&payer), family, 100).is_err());
        assert!(bind_resolved(dir.path(), Some(&own), Some([0x22; 32]), Some(&payer), family, 100).is_err());
        // Unresolved code in iroh network returns error.
        assert!(bind_resolved(dir.path(), Some("48291"), None, Some(&payer), family, 100).is_err());

        // Self-wallet, family contracts, and own VipPass are rejected even if resolved.
        for bad in [
            payer.clone(),
            family.treasury.clone(),
            family.store_root.clone(),
            family.board.address.clone(),
            family.usd_rate.address.clone(),
            family.vip_pass(&payer).unwrap(),
        ] {
            let bytes: [u8; 32] = bad.hash_part.as_slice().try_into().unwrap();
            assert!(bind_resolved(dir.path(), Some("48291"), Some(bytes), Some(&payer), family, 100).is_err());
        }

        // Skipping marks `asked = true` without binding a referrer.
        let skipped = bind_resolved(dir.path(), None, None, Some(&payer), family, 100).unwrap();
        assert!(skipped.asked);
        assert_eq!(skipped.referrer, None);
        assert_eq!(skipped.inviter_code, None);

        // User binds valid 5-digit code "48291" resolved to `inviter`.
        let inv_bytes: [u8; 32] = inviter.hash_part.as_slice().try_into().unwrap();
        let bound =
            bind_resolved(dir.path(), Some("48291"), Some(inv_bytes), Some(&payer), family, 1_000)
                .unwrap();
        assert!(bound.asked);
        assert_eq!(bound.inviter_code.as_deref(), Some("48291"));
        assert_eq!(bound.referrer, Some(address_shown(&inviter, false)));
        assert_eq!(
            bound_referrer(dir.path(), Some(&payer), family),
            Some(inviter.clone())
        );

        // Re-submitting same wallet is idempotent; replacing with another fails.
        assert!(bind_resolved(dir.path(), Some("48291"), Some(inv_bytes), Some(&payer), family, 1_100).is_ok());
        let other_bytes: [u8; 32] = other.hash_part.as_slice().try_into().unwrap();
        assert!(bind_resolved(dir.path(), Some("99999"), Some(other_bytes), Some(&payer), family, 1_100).is_err());

        // Period started well BEFORE binding does NOT steal escrow; AT/AFTER includes inviter.
        assert_eq!(period_referrer(dir.path(), &payer, 500, family), None);
        assert_eq!(
            period_referrer(dir.path(), &payer, 1_000, family),
            Some(inviter.clone())
        );

        // Per-wallet timestamped BuyVip snapshot overrides cleanly without poisoning another wallet.
        note_vip_buy(dir.path(), &payer, 2_000, None);
        assert_eq!(period_referrer(dir.path(), &payer, 2_005, family), None);
        assert_eq!(
            period_referrer(dir.path(), &payer2, 2_005, family),
            Some(inviter.clone())
        );
        note_vip_buy(dir.path(), &payer, 3_000, Some(&inviter));
        assert_eq!(
            period_referrer(dir.path(), &payer, 2_990, family),
            Some(inviter)
        );
    }
}
