//! How old a proven TON read may be — every such limit of the launcher, in
//! one place. Each read is proven (L1); these limits say how long its answer
//! may still decide something.
//!
//! | What the read decides | Limit | Measured as |
//! | --- | --- | --- |
//! | An action now: a purchase, the license before a launch or a server ticket, the wallet `seqno` before signing, the release a download follows | 90 s | age of the proven head (`Freshness::Action`) |
//! | A page of the store, the balance | 10 min | age of the proven head (`Freshness::Display`) |
//! | Enabling a downloaded game release | 20 min | time since the record was read ([`GAME_RELEASE`]) |
//! | Offering a launcher version, counting a reviewer's list | 10 min | local clock minus the time of the proof block ([`LAUNCHER_PROOF`]) |
//! | Naming the date of the network rate in the native window of VIP, of a game price in dollars and of «Поблагодарить» (the rate is used anyway; the window of a place on the Board names no date) | 24 h | time of the proof block minus `lastAt` of the UsdRate ([`old_rate`]) |
//!
//! The first two belong to the reader itself (`dodged-ton`, `lite::pool`):
//! it refuses an older head, so no caller can forget them.

use dodged_ton::lite::pool::{ACTION_AGE, DISPLAY_AGE};
use std::time::Duration;

// The table above names the reader's limits; this stops the build when they
// change there and the table does not.
const _: () = assert!(ACTION_AGE == 90 && DISPLAY_AGE == 600);

/// A game release is enabled only by a record read at most this long ago
/// (policy §2): a freeze may have come since. The
/// release watch reads the records again every 10 minutes (`releases::WATCH`),
/// well within it.
pub const GAME_RELEASE: Duration = Duration::from_secs(20 * 60);

/// A launcher version is offered, and a reviewer's list is counted, only by
/// a proof whose block is at most this many seconds old by the local clock
/// (policy §2).
pub const LAUNCHER_PROOF: u64 = 10 * 60;

/// `last_at` of the network rate (`lastAt` of the UsdRate) when it is more
/// than a day older than the block `at` it was read in: the native window of
/// VIP, of a game price in dollars and of «Поблагодарить» then names its date
/// (policy §3, §4); the window of a place on the Board does not (decision of
/// 16.11). Nothing is refused.
pub fn old_rate(last_at: u32, at: u32) -> Option<u32> {
    (last_at != 0 && at.saturating_sub(last_at) > 86_400).then_some(last_at)
}

/// `dd.mm.yyyy` of Unix seconds, UTC.
pub fn date(at: u64) -> String {
    // Days to a civil date (the algorithm of H. Hinnant).
    let days = (at / 86_400) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{day:02}.{month:02}.{year}")
}

/// The local clock, seconds of Unix time: what the age of a proof block and
/// the life of a signed message are measured against.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
