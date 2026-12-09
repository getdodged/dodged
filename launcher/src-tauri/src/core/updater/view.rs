//! What the windows of the updater show: the status line and the canonical
//! release view of the page «Лаунчер».

use super::builds::OwnBuild;
use super::install::Version;
use super::offer::{Conditions, Decision, Offer};
use crate::authenticode::Signature;
use dodged_sdk_proto::ids::GameKey;
use serde::Serialize;

/// What the status line says.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Status {
    Checking,
    Nothing,
    /// The own record is frozen, its keys or support file changed, or its
    /// release waits for the 24-hour hold or its sources (`Offer::message`).
    Pending {
        label: String,
        offer: Offer,
    },
    /// The rule offers the current release of the own record.
    Offered {
        installable: bool,
    },
    Downloading {
        label: String,
    },
    Ready {
        label: String,
        signature: Signature,
    },
    Error(String),
}

impl Status {
    pub(super) fn state(&self) -> &'static str {
        match self {
            Status::Checking => "checking",
            Status::Nothing => "nothing",
            Status::Pending { .. } => "pending",
            Status::Offered { .. } => "offered",
            Status::Downloading { .. } => "downloading",
            Status::Ready { .. } => "ready",
            Status::Error(_) => "error",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Status::Checking => "Проверяем обновления лаунчера…".to_owned(),
            Status::Nothing => "Установлена актуальная версия".to_owned(),
            Status::Pending { label, offer } => format!("{} · {label}", offer.message()),
            Status::Offered { installable } => {
                if *installable {
                    "Доступно обновление лаунчера".to_owned()
                } else {
                    format!("Доступно обновление лаунчера: {}", super::pass::ELSEWHERE)
                }
            }
            Status::Downloading { label } => {
                format!("Загружаем обновление ({label})…")
            }
            Status::Ready { label, signature } => {
                let base = format!("Обновление «{label}» готово к перезапуску");
                if matches!(signature, Signature::Invalid { .. }) {
                    format!("{base} · {}", signature.text())
                } else {
                    base
                }
            }
            Status::Error(error) => format!("Ошибка обновления лаунчера: {error}"),
        }
    }
}

/// The status line of the interface.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub state: &'static str,
    pub message: String,
    /// The launcher runs from the per-user install folder: it can install.
    pub installable: bool,
    /// Automatic launcher updates are enabled in Settings.
    pub auto_update: bool,
    /// Own record offered for 1-click manual update (when `state == "offered"`).
    pub offered_record: Option<GameKey>,
    /// Human version string of the offered or staged release, when known.
    pub offered_version: Option<String>,
    /// The running version; none outside the per-user install.
    pub installed: Option<String>,
    /// What the running version is, for the page «Лаунчер».
    pub running: Option<Running>,
    /// The kept previous version: «Вернуть прежнюю версию».
    pub previous: Option<String>,
    /// Block time the journal noticed a change of the publisher or guardian of
    /// the own record: «Издатель записи сменился (замечено <дата>)».
    pub publisher_changed: Option<u32>,
}

/// The running version as its release names it. A build an installer put
/// here has no release: only its `version`.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Running {
    pub version: String,
    /// `manifestHash` of its release, hex.
    pub manifest: Option<String>,
    /// BLAKE3 of the EXE as the release lists it, hex.
    pub exe: Option<String>,
    /// «Собрано вами: совпало, дата»: the player's own build of it.
    pub built: Option<OwnBuild>,
}

impl Running {
    pub(super) fn of(version: &Version, built: Option<OwnBuild>) -> Self {
        let exe = version.files.iter().find(|f| f.path == version.entrypoint);
        Running {
            version: version.version.clone(),
            manifest: (!version.manifest.is_empty()).then(|| version.manifest.clone()),
            exe: exe.map(|f| hex::encode(f.blake3)),
            built,
        }
    }
}

/// One version of the page «Лаунчер» (the launcher's own record).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionView {
    pub record: GameKey,
    pub game_id: Option<u64>,
    pub release_id: Option<u32>,
    pub manifest: Option<String>,
    pub activation_at: Option<u32>,
    pub offer: Option<Offer>,
    /// The conditions of the rule for this release.
    pub conditions: Option<Conditions>,
    /// The rule's phrase, or why the record could not be read.
    pub text: String,
    /// `manifest.version` (≤ 32 bytes), only for display; the page title is
    /// not shown.
    pub version: Option<String>,
    /// The root is not a launcher of this record, or did not arrive.
    pub problem: Option<String>,
    pub installed: bool,
    pub staged: bool,
    /// «Собрано вами: совпало, дата»: the player's own latest build of
    /// this release, from the journal of builds.
    pub built: Option<OwnBuild>,
    /// The publisher of the record, as an address: for the history.
    #[serde(skip)]
    pub author: Option<String>,
}

/// The rule's phrase for the version on the page «Лаунчер».
pub(super) fn version_text(decision: &Decision) -> String {
    decision.offer.message()
}

/// The versions of the page «Лаунчер».
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Versions {
    pub versions: Vec<VersionView>,
    /// Unix seconds of the last pass.
    pub checked_at: Option<u64>,
}
