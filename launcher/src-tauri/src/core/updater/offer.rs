//! The rule by which a version of the launcher is offered ([`offer`]):
//! canonical single-maintainer updates from `ownRecord` only, with pinned
//! publisher and guardian keys, unchanged `support.json`, a 24-hour public
//! hold after publication, and complete BLAKE3-verified sources. Pure
//! functions: no clock, no disk, no network; the store is looked at only
//! through the lookups the pass hands in ([`Facts`]).

use super::install::Version;
use super::support::Developer;
use crate::freshness::LAUNCHER_PROOF;
use crate::releases::{self, Read};
use dodged_sdk_proto::ids::GameKey;
use serde::Serialize;

/// Hold duration after the release's `activationAt` before it is offered
/// (0: canonical releases from `ownRecord` with matching pinned keys and
/// verified sources are offered immediately without an artificial 24h wait).
pub const HOLD: u32 = 0;

/// What the rule says of the current release of the launcher's own record.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Offer {
    /// «Установить эту версию».
    Offered,
    /// The proof of the record is older than 10 minutes: nothing is decided.
    Stale,
    Frozen,
    /// The record's publisher or guardian does not match the embedded
    /// `support.json` keys (or the record is not this build's `ownRecord`).
    KeysChanged,
    /// Not newer than the running version ([`not_newer`]).
    Older,
    /// This version did not pass its trial here: it is not offered again.
    Failed,
    /// The player's own build of this release did not match it: the release
    /// is stopped here until a build matches.
    Mismatch,
    /// The release's source listing holds another `support.json` than this
    /// build's (or none): the release is not offered.
    SupportChanged,
    /// `left` seconds of the [`HOLD`] after its publication remain.
    Wait { left: u32 },
    /// The launcher has not got the complete sources of the release yet:
    /// every file checked by BLAKE3, at most 1 GiB in all (`steps::MAX_SOURCES`).
    NoSources,
}

impl Offer {
    pub fn message(&self) -> String {
        match self {
            Offer::Offered => "Релиз прошёл проверку: версию можно установить".to_owned(),
            Offer::Stale => "Доказательство записи старше 10 минут: проверяем заново".to_owned(),
            Offer::Frozen => "Запись заморожена: версия не предлагается".to_owned(),
            Offer::KeysChanged => {
                "Ключи записи лаунчера изменились: обновление заблокировано".to_owned()
            }
            Offer::Older => "Релиз не новее работающей версии".to_owned(),
            Offer::Failed => "Эта версия не запустилась у вас и не предлагается снова".to_owned(),
            Offer::Mismatch => {
                "Ваша сборка не совпала с релизом: версия остановлена у вас, пока повторная сверка не совпадёт"
                    .to_owned()
            }
            Offer::SupportChanged => {
                "Файл поддержки в исходниках отличается от текущей сборки: версия не предлагается"
                    .to_owned()
            }
            Offer::Wait { left } => format!(
                "Осталось ждать {} после публикации",
                releases::duration(*left)
            ),
            Offer::NoSources => "Ждём исходники".to_owned(),
        }
    }
}

/// The conditions of the rule, each on its own: the page shows them as marks.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conditions {
    /// Hold duration after publication ([`HOLD`], seconds).
    pub hold: u32,
    /// Seconds of [`HOLD`] after the release's publication that remain.
    pub left: u32,
    /// The record's publisher and guardian match the embedded `support.json`.
    pub keys_ok: bool,
    /// The release's source listing holds the exact `support.json` of this
    /// build; `None` while the source listing is not yet on disk.
    pub support_ok: Option<bool>,
    /// Every source file of the release is on disk and verified by BLAKE3.
    pub sources: bool,
    /// The player's own latest build of the release: matched or not; none —
    /// not compared. A mismatch stops the release.
    pub built: Option<bool>,
}

/// The rule's answer and its conditions.
#[derive(Clone, Debug)]
pub struct Decision {
    pub offer: Offer,
    pub conditions: Conditions,
}

/// What a pass knows of a release, for [`offer`]. The two looks at the store
/// are asked by the rule only when it needs them.
pub struct Facts<'a> {
    /// The release is not newer than the running version ([`not_newer`]).
    pub older: bool,
    /// The release did not pass its trial here.
    pub failed: bool,
    /// The player's own latest build of the release matched; none — not
    /// compared.
    pub built: Option<bool>,
    /// The record is the launcher's own one (`support.json`).
    pub own: bool,
    /// The canonical publisher and guardian keys of the own record, from
    /// `support.json`.
    pub developer: Option<&'a Developer>,
    /// The release's source listing, from the store: holds the support file
    /// of this build or not; none — not here.
    pub listing: &'a dyn Fn() -> Option<bool>,
    /// Every source of the release is here, checked.
    pub sources_here: &'a dyn Fn() -> bool,
    /// The local time.
    pub now: u64,
}

/// Release `release_id` of `record`, whose root names `version`, is not
/// newer than `running`: within the record of `running` by `releaseId`; for
/// the installer's build (no record) by the version of its file, `own` —
/// given when `record` is the launcher's own one — against the release's
/// `version`, when that is one (`0.1.22`).
pub fn not_newer(
    running: &Version,
    record: &GameKey,
    release_id: u32,
    version: Option<&str>,
    own: Option<&str>,
) -> bool {
    use crate::setup::parse_version;
    match (running.record, own) {
        (Some(installed), _) => installed == *record && release_id < running.release_id,
        (None, Some(own)) => {
            let release = version.and_then(parse_version);
            release.is_some() && release <= parse_version(own)
        }
        (None, None) => false,
    }
}

/// The one rule of policy §2 for the current release of `record` (its proven
/// read `read`) by `facts`; none — the record has no release.
///
/// Only the launcher's own record with unchanged publisher and guardian keys
/// (embedded in `support.json`), not frozen, newer than running, not failed,
/// not mismatched by the player's own build, holding the same `support.json`
/// in its source listing, after [`HOLD`] (24 h) and with all source files
/// verified locally by BLAKE3 is offered. Sources are fetched during the hold
/// so anyone can inspect the diff and rebuild before installing.
pub fn offer(read: &Read, facts: &Facts) -> Option<Decision> {
    let (_, start) = read.current()?;
    let keys_ok = facts.own
        && facts.developer.is_some_and(|dev| {
            read.record.keys.publisher == dev.publisher && read.record.keys.guardian == dev.guardian
        });
    let left = start.saturating_add(HOLD).saturating_sub(read.at);
    let listing = if keys_ok && !read.record.frozen {
        (facts.listing)()
    } else {
        None
    };
    let support_ok = listing == Some(true);
    let sources_here = if support_ok && !facts.older && !facts.failed && facts.built != Some(false)
    {
        (facts.sources_here)()
    } else {
        false
    };
    let offer = if facts.now.saturating_sub(u64::from(read.at)) > LAUNCHER_PROOF {
        Offer::Stale
    } else if read.record.frozen {
        Offer::Frozen
    } else if !keys_ok {
        Offer::KeysChanged
    } else if facts.older {
        Offer::Older
    } else if facts.failed {
        Offer::Failed
    } else if facts.built == Some(false) {
        Offer::Mismatch
    } else if listing == Some(false) {
        Offer::SupportChanged
    } else if listing.is_none() {
        Offer::NoSources
    } else if left > 0 {
        Offer::Wait { left }
    } else if !sources_here {
        Offer::NoSources
    } else {
        Offer::Offered
    };
    Some(Decision {
        offer,
        conditions: Conditions {
            hold: HOLD,
            left,
            keys_ok,
            support_ok: listing,
            sources: sources_here,
            built: facts.built,
        },
    })
}

/// The only launcher record the updater reads: this build's `ownRecord`.
pub(super) fn candidates(own: Option<GameKey>) -> Vec<GameKey> {
    own.into_iter().collect()
}
