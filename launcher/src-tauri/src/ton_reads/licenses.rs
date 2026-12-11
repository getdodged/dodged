//! `state/licenses.json`: proven access records this computer has seen.
//! - **Paid receipts (`licenses`)**: a receipt of a wallet for a game, once
//!   read as paid with proofs, is paid here without the network (policy §4).
//!   The protocol has no refund and no revocation, so paid receipts never go
//!   stale. Keyed by `(network, storeRoot, gameSale, wallet, receiptKey)`.
//! - **Proven free games (`freeAccess`)**: a game proven free (`price == 0`)
//!   is cached with its protocol-enforced `freeUntil` (`provenAt + termsDelay`,
//!   capped by any scheduled paid `pendingPrice.activationAt`). Within that
//!   window launch succeeds offline with zero TON I/O; after `freeUntil`, TON
//!   is queried (clearing the entry and blocking launch if the game became
//!   paid, while still allowing offline launch of an already-proven free game
//!   when TON is unreachable). Nothing unpaid for a paid game is ever written.
//! A game server still checks by its own read.

use anyhow::Result;
use dodged_core::game::GameIdentity;
use num_bigint::BigUint;
use serde::{Deserialize, Serialize};
use std::path::Path;
use tonlib_core::TonAddress;

const FILE: &str = "licenses.json";
/// More receipts than this are not remembered: the one proven longest ago
/// goes first and is simply read from TON again when it is asked for.
const MAX: usize = 4096;
/// Allowed wall-clock jitter behind TON shard `gen_utime` when checking a
/// cached `FreeAccess` window (prevents rollback-to-1970 abuse without false
/// misses when a freshly read shard block is a few seconds ahead of PC time).
const FREE_CLOCK_SKEW_SECS: u64 = 300;

/// What a proven read of TON says of the right to launch a game.
pub(super) use dodged_ton::providers::Access;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct License {
    game: GameIdentity,
    /// The wallet that owns the receipt, raw form.
    wallet: String,
    /// `receiptKey`, 64 hex digits; absent for the license (key 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipt_key: Option<String>,
    /// The masterchain block of the proof and its time.
    seqno: u32,
    proven_at: u32,
    /// True once the license has spent its single irreversible vote (key 0).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    voted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FreeAccess {
    game: GameIdentity,
    /// Proven block `gen_utime` when effective price was 0.
    proven_at: u32,
    /// Earliest Unix time when price could become > 0 on-chain.
    free_until: u32,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    #[serde(default)]
    licenses: Vec<License>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    free_access: Vec<FreeAccess>,
}

/// One receipt in the file: of this game, this wallet and this key (`None`
/// is the license).
struct Slot<'a> {
    state: &'a Path,
    game: &'a GameIdentity,
    wallet: String,
    receipt_key: Option<String>,
}

impl Slot<'_> {
    fn find<'a>(&self, saved: &'a Saved) -> Option<&'a License> {
        saved.licenses.iter().find(|l| {
            l.game == *self.game && l.wallet == self.wallet && l.receipt_key == self.receipt_key
        })
    }

    fn find_mut<'a>(&self, saved: &'a mut Saved) -> Option<&'a mut License> {
        saved.licenses.iter_mut().find(|l| {
            l.game == *self.game && l.wallet == self.wallet && l.receipt_key == self.receipt_key
        })
    }

    /// Read as paid before. A damaged file reads as an empty one. The file
    /// is replaced whole by a rename, so a read needs no lock.
    fn known(&self) -> bool {
        self.known_state().is_some()
    }

    /// Returns `Some(voted)` when this receipt was already proven paid.
    fn known_state(&self) -> Option<bool> {
        let saved = dodged_core::load_json::<Saved>(&self.state.join(FILE)).unwrap_or_default();
        self.find(&saved).map(|l| l.voted)
    }

    /// Remembers the receipt proven paid in block `seqno` (and its irreversible
    /// `voted` flag when set): the file is read, changed and written as one
    /// step (a launch and an SDK call may come at once). A failed write stops
    /// nothing.
    fn remember(self, seqno: u32, proven_at: u32, voted: bool) {
        let path = self.state.join(FILE);
        let remembered = dodged_core::update_json(&path, |saved: &mut Saved| {
            if let Some(existing) = self.find_mut(saved) {
                if voted && !existing.voted {
                    existing.voted = true;
                }
            } else {
                saved.licenses.push(License {
                    game: self.game.clone(),
                    wallet: self.wallet.clone(),
                    receipt_key: self.receipt_key.clone(),
                    seqno,
                    proven_at,
                    voted,
                });
                saved
                    .licenses
                    .sort_by_key(|l| std::cmp::Reverse(l.proven_at));
                saved.licenses.truncate(MAX);
            }
            Ok(())
        });
        if let Err(error) = remembered {
            eprintln!("state/{FILE}: {error:#}");
        }
    }
}

fn find_free(state: &Path, game: &GameIdentity) -> Option<FreeAccess> {
    let saved = dodged_core::load_json::<Saved>(&state.join(FILE)).unwrap_or_default();
    saved.free_access.into_iter().find(|f| f.game == *game)
}

fn remember_free(state: &Path, game: &GameIdentity, proven_at: u32, free_until: u32) {
    let path = state.join(FILE);
    if let Some(existing) = find_free(state, game) {
        if existing.proven_at > proven_at
            || (existing.proven_at == proven_at && existing.free_until == free_until)
        {
            return;
        }
    }
    let updated = dodged_core::update_json(&path, |saved: &mut Saved| {
        if let Some(existing) = saved.free_access.iter_mut().find(|f| f.game == *game) {
            if existing.proven_at > proven_at {
                return Ok(());
            }
            existing.proven_at = proven_at;
            existing.free_until = free_until;
        } else {
            saved.free_access.push(FreeAccess {
                game: game.clone(),
                proven_at,
                free_until,
            });
            saved
                .free_access
                .sort_by_key(|f| std::cmp::Reverse(f.proven_at));
            saved.free_access.truncate(MAX);
        }
        Ok(())
    });
    if let Err(error) = updated {
        eprintln!("state/{FILE}: {error:#}");
    }
}

fn forget_free(state: &Path, game: &GameIdentity) {
    if find_free(state, game).is_none() {
        return;
    }
    let path = state.join(FILE);
    let updated = dodged_core::update_json(&path, |saved: &mut Saved| {
        saved.free_access.retain(|f| f.game != *game);
        Ok(())
    });
    if let Err(error) = updated {
        eprintln!("state/{FILE}: {error:#}");
    }
}

/// Records or clears a library game's proven free-access window from a fresh
/// TON release read (`delivery::note_release`). Zero disk writes if unchanged.
pub(super) fn note_free_read(
    state: &Path,
    game: &GameIdentity,
    record: &dodged_ton::read::GameMutable,
    proven_at: u32,
    terms_delay: u32,
) {
    if let Some(free_until) = record.free_until(proven_at, terms_delay) {
        remember_free(state, game, proven_at, free_until);
    } else {
        forget_free(state, game);
    }
}

/// The right of `owner` to launch `game`: a remembered paid license or valid
/// proven free window answers without `read`; otherwise `read` proves it in
/// TON, updating `state/licenses.json`. After a proven free window expires, an
/// offline error still allows launching the previously proven free game, while
/// any online `Access::Closed` clears the record and blocks launch.
pub(super) fn access(
    state: &Path,
    game: &GameIdentity,
    owner: Option<&TonAddress>,
    read: impl FnOnce() -> Result<Access>,
) -> Result<bool> {
    access_at(
        state,
        game,
        owner,
        crate::freshness::unix_now(),
        super::is_offline(),
        super::is_offline_error,
        read,
    )
}

fn access_at(
    state: &Path,
    game: &GameIdentity,
    owner: Option<&TonAddress>,
    now: u64,
    already_offline: bool,
    is_offline: impl FnOnce(&anyhow::Error) -> bool,
    read: impl FnOnce() -> Result<Access>,
) -> Result<bool> {
    let slot = owner.map(|owner| Slot {
        state,
        game,
        wallet: owner.to_hex(),
        receipt_key: None,
    });
    if slot.as_ref().is_some_and(Slot::known) {
        return Ok(true);
    }
    let remembered_free = find_free(state, game);
    if let Some(entry) = &remembered_free {
        let lower = u64::from(entry.proven_at).saturating_sub(FREE_CLOCK_SKEW_SECS);
        if (now >= lower && now < u64::from(entry.free_until)) || already_offline {
            return Ok(true);
        }
    }
    match read() {
        Ok(Access::Free {
            gen_utime,
            free_until,
        }) => {
            remember_free(state, game, gen_utime, free_until);
            Ok(true)
        }
        Ok(Access::Closed) => {
            forget_free(state, game);
            Ok(false)
        }
        Ok(Access::Licensed { seqno, gen_utime }) => {
            forget_free(state, game);
            if let Some(slot) = slot {
                slot.remember(seqno, gen_utime, false);
            }
            Ok(true)
        }
        Err(error) => {
            if remembered_free.is_some() && is_offline(&error) {
                return Ok(true);
            }
            Err(error)
        }
    }
}

/// UI status `(paid, voted)` for the game page (`game_license` only; purchase
/// and vote still read TON directly per policy §4):
/// - paid & voted remembered -> `(true, true)` with zero network reads;
/// - paid & not yet voted remembered -> when `check_vote_now` is false (normal
///   visit), returns `(true, false)` immediately (0 ms offline/online) and
///   invokes `on_paid_unvoted` to refresh `voted` asynchronously; when
///   `check_vote_now` is true (right after `game_vote`), reads synchronously,
///   remembers `voted: true` if proven, and falls back to `(true, false)` offline;
/// - not remembered -> reads TON synchronously and remembers a proven paid
///   license for offline launches and later visits.
pub(super) fn ui_license(
    state: &Path,
    game: &GameIdentity,
    owner: &TonAddress,
    check_vote_now: bool,
    read: impl FnOnce() -> Result<(u32, u32, bool, bool)>,
    on_paid_unvoted: impl FnOnce(),
) -> Result<(bool, bool)> {
    let slot = Slot {
        state,
        game,
        wallet: owner.to_hex(),
        receipt_key: None,
    };
    if let Some(voted) = slot.known_state() {
        if voted {
            return Ok((true, true));
        }
        if !check_vote_now {
            on_paid_unvoted();
            return Ok((true, false));
        }
        return match read() {
            Ok((seqno, proven_at, _, now_voted)) => {
                if now_voted {
                    slot.remember(seqno, proven_at, true);
                }
                Ok((true, now_voted))
            }
            Err(_) => Ok((true, false)),
        };
    }
    let (seqno, proven_at, paid, voted) = read()?;
    if paid {
        slot.remember(seqno, proven_at, voted);
    }
    Ok((paid, voted))
}

/// Persists a proven irreversible `voted: true` on a paid license in
/// `state/licenses.json` (used by background vote refresh).
pub(super) fn remember_vote(
    state: &Path,
    game: &GameIdentity,
    owner: &TonAddress,
    seqno: u32,
    proven_at: u32,
) {
    Slot {
        state,
        game,
        wallet: owner.to_hex(),
        receipt_key: None,
    }
    .remember(seqno, proven_at, true);
}

/// Whether `Receipt(game, owner, key)` is paid (`check_receipt`, protocol
/// §7.3), by the rule of the license: a receipt remembered as paid answers
/// without `read`; otherwise `read` gives the masterchain block and time of
/// the proof of a paid receipt, or `None`, and only a paid one is remembered.
pub(super) fn receipt(
    state: &Path,
    game: &GameIdentity,
    owner: &TonAddress,
    key: &BigUint,
    read: impl FnOnce() -> Result<Option<(u32, u32)>>,
) -> Result<bool> {
    let slot = Slot {
        state,
        game,
        wallet: owner.to_hex(),
        receipt_key: (*key != BigUint::ZERO).then(|| format!("{key:064x}")),
    };
    if slot.known() {
        return Ok(true);
    }
    let Some((seqno, proven_at)) = read()? else {
        return Ok(false);
    };
    slot.remember(seqno, proven_at, false);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(network: &str, sale: &str) -> GameIdentity {
        GameIdentity {
            network: network.into(),
            store_root: "0:aa".into(),
            game_sale: sale.into(),
        }
    }

    fn wallet(byte: u8) -> TonAddress {
        TonAddress::new(0, tonlib_core::TonHash::from([byte; 32]))
    }

    const PAID: Access = Access::Licensed {
        seqno: 7,
        gen_utime: 100,
    };

    fn no_read() -> Result<Access> {
        panic!("a remembered license reads no TON")
    }

    /// The first launch reads TON and remembers the paid license; the second
    /// touches no network. Another wallet, another network, another family
    /// and another game do not use the record.
    #[test]
    fn ton_reads_license_proven_once_opens_the_game_without_the_network() {
        let state = tempfile::tempdir().unwrap();
        let (a, owner) = (game("ton-testnet", "0:01"), wallet(1));
        let mut reads = 0;
        let read = || {
            reads += 1;
            Ok(PAID)
        };
        assert!(access(state.path(), &a, Some(&owner), read).unwrap());
        assert_eq!(reads, 1);
        assert!(access(state.path(), &a, Some(&owner), no_read).unwrap());
        // TON is down: the remembered game opens, the others say so.
        let down = || anyhow::bail!("no liteserver");
        assert!(access(state.path(), &a, Some(&owner), down).unwrap());

        let mainnet = game("ton-mainnet", "0:01");
        let other_root = GameIdentity {
            store_root: "0:bb".into(),
            ..a.clone()
        };
        let b = game("ton-testnet", "0:02");
        let stranger = wallet(2);
        for (game, owner) in [
            (&a, Some(&stranger)),
            (&a, None),
            (&mainnet, Some(&owner)),
            (&other_root, Some(&owner)),
            (&b, Some(&owner)),
        ] {
            let closed = || Ok(Access::Closed);
            assert!(!access(state.path(), game, owner, closed).unwrap());
            assert!(access(state.path(), game, owner, down).is_err());
        }

        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(state.path().join(FILE)).unwrap()).unwrap();
        assert_eq!(
            saved,
            serde_json::json!({ "licenses": [{
                "game": { "network": "ton-testnet", "storeRoot": "0:aa", "gameSale": "0:01" },
                "wallet": owner.to_hex(),
                "seqno": 7,
                "provenAt": 100,
            }]})
        );
    }

    /// Nothing unpaid for a paid game is ever written: `Access::Closed` and a
    /// paid answer without a wallet leave no file, while proven `Access::Free`
    /// lives strictly in `freeAccess` (never in `licenses`), skips TON within
    /// `[proven_at - 300, free_until)`, re-reads TON afterwards (clearing itself
    /// on `Access::Closed` if the game became paid), and still allows offline
    /// launch of an already-proven free game on `ReadError::Offline`.
    #[test]
    fn ton_reads_license_file_holds_paid_licenses_and_free_windows_safely() {
        let state = tempfile::tempdir().unwrap();
        let (a, owner) = (game("ton-testnet", "0:01"), wallet(1));
        for _ in 0..2 {
            let mut reads = 0;
            let read = || {
                reads += 1;
                Ok(Access::Closed)
            };
            assert!(
                !access_at(state.path(), &a, Some(&owner), 1_000, false, |_| false, read).unwrap()
            );
            assert_eq!(reads, 1);
        }
        // A paid license without a wallet cannot be: nothing is written.
        assert!(access_at(state.path(), &a, None, 1_000, false, |_| false, || Ok(PAID)).unwrap());
        assert!(!state.path().join(FILE).exists());

        // Proven free game: recorded in `freeAccess` (NOT `licenses`), then 0 ms within window.
        let free = Access::Free {
            gen_utime: 1_000,
            free_until: 1_000 + 7 * 86_400,
        };
        assert!(access_at(state.path(), &a, None, 1_000, false, |_| false, || Ok(free)).unwrap());
        let saved: Saved = dodged_core::load_json(&state.path().join(FILE)).unwrap();
        assert!(saved.licenses.is_empty(), "free game must never enter paid licenses");
        assert_eq!(saved.free_access.len(), 1);
        assert!(access_at(state.path(), &a, None, 1_000 + 86_400, false, |_| false, no_read).unwrap());

        // Stale older block read cannot overwrite a newer shorter `free_until`.
        remember_free(state.path(), &a, 1_500, 2_000);
        remember_free(state.path(), &a, 1_200, 9_999_999);
        assert_eq!(find_free(state.path(), &a).unwrap().free_until, 2_000);
        // Restore original window for remaining assertions.
        remember_free(state.path(), &a, 1_600, 1_000 + 7 * 86_400);

        // Clock rollback below `proven_at - 300` forces a live TON read instead of trusting cache.
        let mut rolled_reads = 0;
        assert!(access_at(
            state.path(),
            &a,
            None,
            500,
            false,
            |_| false,
            || {
                rolled_reads += 1;
                Ok(free)
            }
        )
        .unwrap());
        assert_eq!(rolled_reads, 1);

        // Past `free_until` when already known offline: returns 0 ms without waiting 30 s.
        let after = 1_000 + 7 * 86_400 + 10;
        assert!(access_at(state.path(), &a, None, after, true, |_| false, no_read).unwrap());
        // Past `free_until`: offline error still allows previously proven free game (Option A).
        let offline = || Err(anyhow::anyhow!(dodged_ton::lite::pool::ReadError::Offline));
        assert!(
            access_at(state.path(), &a, None, after, false, super::super::is_offline_error, offline)
                .unwrap()
        );
        // Non-offline error past `free_until` still fails.
        assert!(access_at(
            state.path(),
            &a,
            None,
            after,
            false,
            super::super::is_offline_error,
            || anyhow::bail!("proof failed")
        )
        .is_err());
        // Online `Access::Closed` (game became paid): clears `freeAccess` and blocks launch.
        assert!(!access_at(
            state.path(),
            &a,
            Some(&owner),
            after,
            false,
            super::super::is_offline_error,
            || Ok(Access::Closed)
        )
        .unwrap());
        let saved: Saved = dodged_core::load_json(&state.path().join(FILE)).unwrap();
        assert!(saved.free_access.is_empty());
        // Once cleared, going offline again stays blocked!
        assert!(access_at(
            state.path(),
            &a,
            Some(&owner),
            after,
            true,
            super::super::is_offline_error,
            offline
        )
        .is_err());
    }

    /// A damaged file reads as an empty one and does not stop the launch: the
    /// license is read from TON and the file is written anew.
    #[test]
    fn ton_reads_license_file_damaged_reads_as_empty() {
        let state = tempfile::tempdir().unwrap();
        let (a, owner) = (game("ton-testnet", "0:01"), wallet(1));
        let file = state.path().join(FILE);
        for damaged in ["not json", "{\"licenses\": 5}", ""] {
            std::fs::write(&file, damaged).unwrap();
            assert!(!access(state.path(), &a, Some(&owner), || Ok(Access::Closed)).unwrap());
            assert!(access(state.path(), &a, Some(&owner), || Ok(PAID)).unwrap());
            assert!(access(state.path(), &a, Some(&owner), no_read).unwrap());
        }
        // A state folder that cannot be written: the launch still goes on.
        let missing = state.path().join("none");
        assert!(access(&missing, &a, Some(&owner), || Ok(PAID)).unwrap());
    }

    /// `check_receipt` without the network: a receipt read as paid once is
    /// paid from then on; an unpaid one is read again every time and is not
    /// written. Another key, wallet or game does not use the record, and the
    /// receipt with key 0 is the license itself.
    #[test]
    fn ton_reads_license_file_remembers_paid_receipts_too() {
        let state = tempfile::tempdir().unwrap();
        let (a, owner) = (game("ton-testnet", "0:01"), wallet(1));
        let key = BigUint::from(0x4c34u32);
        let unpaid = || Ok(None);
        let paid = || Ok(Some((9, 200)));
        let down = || anyhow::bail!("no liteserver");
        let no_read = || panic!("a remembered receipt reads no TON");
        for _ in 0..2 {
            assert!(!receipt(state.path(), &a, &owner, &key, unpaid).unwrap());
        }
        assert!(!state.path().join(FILE).exists());
        assert!(receipt(state.path(), &a, &owner, &key, down).is_err());
        assert!(receipt(state.path(), &a, &owner, &key, paid).unwrap());
        assert!(receipt(state.path(), &a, &owner, &key, no_read).unwrap());
        assert!(receipt(state.path(), &a, &owner, &key, down).unwrap());
        let other_key = BigUint::from(0x4c35u32);
        let b = game("ton-testnet", "0:02");
        assert!(!receipt(state.path(), &a, &owner, &other_key, unpaid).unwrap());
        assert!(!receipt(state.path(), &a, &wallet(2), &key, unpaid).unwrap());
        assert!(!receipt(state.path(), &b, &owner, &key, unpaid).unwrap());
        // A paid goods receipt is not a license...
        assert!(!access(state.path(), &a, Some(&owner), || Ok(Access::Closed)).unwrap());
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(state.path().join(FILE)).unwrap()).unwrap();
        assert_eq!(
            saved["licenses"][0]["receiptKey"],
            format!("{:064x}", 0x4c34)
        );
        assert_eq!(saved["licenses"].as_array().unwrap().len(), 1);
        // ...and the receipt with key 0 is: one record for both questions.
        assert!(access(state.path(), &a, Some(&owner), || Ok(PAID)).unwrap());
        assert!(receipt(state.path(), &a, &owner, &BigUint::ZERO, no_read).unwrap());
    }

    /// A receipt remembered as paid answers `check_receipt` without asking
    /// whether a new head may be proven: the game's clock of new heads
    /// (`sdk_host::refresh`) is spent by a real read only. One not
    /// remembered, without a new head, is "not paid" without a read: the
    /// cached head is never read (no network in this test).
    #[test]
    fn ton_reads_a_remembered_receipt_spends_no_new_head() {
        let state = tempfile::tempdir().unwrap();
        let game = dodged_sdk_proto::ids::GameKey([0x63; 32]);
        let (owner, key) = (wallet(1), BigUint::from(0x4c34u32));
        let receipt_paid = super::super::receipt_paid;
        assert!(!receipt_paid(state.path(), game, &owner, &key, || None).unwrap());
        let identity = super::super::game_identity(game);
        assert!(receipt(state.path(), &identity, &owner, &key, || Ok(Some((9, 200)))).unwrap());
        let fresh = || -> Option<bool> { panic!("a remembered receipt asks for no new head") };
        assert!(super::super::receipt_paid(state.path(), game, &owner, &key, fresh).unwrap());
    }

    /// The file is bounded: the licenses proven longest ago leave it.
    #[test]
    fn ton_reads_license_file_is_bounded() {
        let state = tempfile::tempdir().unwrap();
        let owner = wallet(1);
        let license = |n: usize| License {
            game: game("ton-testnet", &format!("0:{n:04x}")),
            wallet: owner.to_hex(),
            receipt_key: None,
            seqno: n as u32,
            proven_at: n as u32,
            voted: false,
        };
        let full = Saved {
            licenses: (1..=MAX).map(license).collect(),
            free_access: Vec::new(),
        };
        dodged_core::atomic_json(&state.path().join(FILE), &full).unwrap();
        let new = game("ton-testnet", "0:new");
        let paid = || {
            Ok(Access::Licensed {
                seqno: 9,
                gen_utime: MAX as u32 + 1,
            })
        };
        assert!(access(state.path(), &new, Some(&owner), paid).unwrap());
        let saved: Saved = dodged_core::load_json(&state.path().join(FILE)).unwrap();
        assert_eq!(saved.licenses.len(), MAX);
        assert!(access(state.path(), &new, Some(&owner), no_read).unwrap());
        assert!(access(state.path(), &license(2).game, Some(&owner), no_read).unwrap());
        let oldest = license(1).game;
        assert!(!access(state.path(), &oldest, Some(&owner), || Ok(Access::Closed)).unwrap());
    }

    /// UI `game_license`: remembers proven paid status and irreversible `voted`,
    /// answers immediately offline for a remembered paid game, refreshes after a
    /// recent vote without duplicating the record, skips TON once `voted`, reads
    /// legacy `licenses.json` without `voted`, and isolates by wallet/network.
    #[test]
    fn ton_reads_ui_license_caches_paid_and_voted_and_survives_offline() {
        let state = tempfile::tempdir().unwrap();
        let (a, owner) = (game("ton-testnet", "0:01"), wallet(1));
        // Unpaid: reads synchronously, writes nothing.
        assert_eq!(
            ui_license(
                state.path(),
                &a,
                &owner,
                false,
                || Ok((10, 100, false, false)),
                || panic!("unpaid does not trigger bg refresh"),
            )
            .unwrap(),
            (false, false)
        );
        assert!(!state.path().join(FILE).exists());

        // Legacy file without `"voted"` field reads as paid & unvoted.
        std::fs::write(
            state.path().join(FILE),
            serde_json::json!({ "licenses": [{
                "game": { "network": "ton-testnet", "storeRoot": "0:aa", "gameSale": "0:01" },
                "wallet": owner.to_hex(),
                "seqno": 11,
                "provenAt": 110,
            }]})
            .to_string(),
        )
        .unwrap();

        // Normal visit for remembered paid/unvoted: returns `(true, false)`
        // immediately without synchronous read (0 ms offline Play button) and
        // schedules background vote check.
        let mut bg_called = false;
        assert_eq!(
            ui_license(
                state.path(),
                &a,
                &owner,
                false,
                || panic!("normal visit must not block synchronously"),
                || bg_called = true,
            )
            .unwrap(),
            (true, false)
        );
        assert!(bg_called);

        // After a recent vote (`check_vote_now = true`), offline error still
        // falls back to `(true, false)` without breaking the page.
        assert_eq!(
            ui_license(
                state.path(),
                &a,
                &owner,
                true,
                || anyhow::bail!("no liteserver"),
                || panic!("sync vote check does not trigger bg"),
            )
            .unwrap(),
            (true, false)
        );

        // Proven vote upgrades the existing entry to `voted: true` with no duplicate.
        assert_eq!(
            ui_license(
                state.path(),
                &a,
                &owner,
                true,
                || Ok((12, 120, true, true)),
                || {},
            )
            .unwrap(),
            (true, true)
        );
        let saved: Saved = dodged_core::load_json(&state.path().join(FILE)).unwrap();
        assert_eq!(saved.licenses.len(), 1, "upgrade in place, no duplicate");
        assert!(saved.licenses[0].voted);

        // Once paid & voted: zero network reads forever.
        assert_eq!(
            ui_license(
                state.path(),
                &a,
                &owner,
                true,
                || panic!("paid and voted license reads no TON"),
                || panic!("paid and voted license schedules no bg check"),
            )
            .unwrap(),
            (true, true)
        );

        // Another wallet or network does not inherit the remembered license.
        assert_eq!(
            ui_license(
                state.path(),
                &a,
                &wallet(2),
                false,
                || Ok((13, 130, false, false)),
                || panic!("other wallet is unpaid"),
            )
            .unwrap(),
            (false, false)
        );
        let mainnet = game("ton-mainnet", "0:01");
        assert_eq!(
            ui_license(
                state.path(),
                &mainnet,
                &owner,
                false,
                || Ok((13, 130, false, false)),
                || panic!("other network is unpaid"),
            )
            .unwrap(),
            (false, false)
        );
    }
}
