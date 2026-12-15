//! What a game page shows of the installation: the phase, the download and
//! preparation progress, the originals, the update that is offered, and the
//! launcher's own phrase apart from the text the game wrote. The phase of an
//! operation (`Phase`) becomes the words of the interface here and nowhere
//! else. The status is put together in three steps: what is downloaded, what
//! the plan of the release says, what the operation on the game does.

use super::consent::{preparer_awaits_consent, CONSENT_BEFORE_PREPARER};
use super::dep_folders;
use super::{Games, Plan};
use crate::delivery::{DownloadProgress, Phase};
use crate::releases::{Gate, Offer};
use dodged_core::{game, Paths, Release};
use dodged_sdk_proto::ids::GameKey;
use serde::Serialize;

/// Where the installation of a game stands, in the words of the interface.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum InstallPhase {
    /// The files of the release are not all in the library.
    Downloading,
    /// An original of the player is not pointed at yet.
    Sources,
    ReadyToPrepare,
    /// The release waits for a fresh read of its record or for a thawed one.
    Held,
    /// The originals are checked or the preparer runs.
    Preparing,
    Ready,
    Error,
    LaunchError,
    /// The game is being checked and started; its process is not there yet.
    Launching,
    Running,
}

impl InstallPhase {
    /// The name the interface gets.
    #[cfg(test)]
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Downloading => "downloading",
            Self::Sources => "sources",
            Self::ReadyToPrepare => "readyToPrepare",
            Self::Held => "held",
            Self::Preparing => "preparing",
            Self::Ready => "ready",
            Self::Error => "error",
            Self::LaunchError => "launchError",
            Self::Launching => "launching",
            Self::Running => "running",
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameStatus {
    /// `native`: the description of the release is in the library, so the
    /// page shows the steps of its installation; `unknown`: not yet.
    pub(super) kind: &'static str,
    pub(super) phase: InstallPhase,
    /// The launcher's own fixed phrase.
    pub(super) message: Option<String>,
    /// Text the preparer or the game wrote: the interface shows it only in
    /// the block "Сообщение игры", apart from the launcher's phrases.
    pub(super) game_message: Option<String>,
    pub(super) cpu_percent: Option<u8>,
    progress: Option<game::PreparationProgress>,
    remaining_seconds: Option<u64>,
    pub(super) download: Option<DownloadProgress>,
    pub(super) download_error: Option<String>,
    pub(super) download_paused: bool,
    pub(super) sources: Vec<GameSourceStatus>,
    asset_notice: Option<dodged_package::AssetNotice>,
    /// The update the player started is not switched to yet.
    pub(super) has_update: bool,
    /// A newer release the record names (policy §2): offered, not
    /// downloaded. The installed release runs until «Обновить».
    pub(super) update: Option<Offer>,
    pub(super) can_play: bool,
    pub(super) running: bool,
    /// The release requires active seeding (or VIP) to download and run.
    pub(super) require_seeding: bool,
    /// The release is a `deps/1` data-only file package (no executable).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) data_only: bool,
    /// Required `payload.uses` records not yet installed locally.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) missing_deps: Vec<GameKey>,
    /// Installed `payload.uses` records that have a newer release available
    /// (advisory only: does not block launch per policy §2).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) outdated_deps: Vec<GameKey>,
    /// User-chosen local folders bound to `payload.uses` records (satisfies
    /// the dependency without downloading the package through DODGED).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(super) dep_folders: std::collections::BTreeMap<GameKey, String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GameSourceStatus {
    id: String,
    pub(super) product: String,
    app_id: u32,
    pub(super) root: Option<String>,
    variant: Option<String>,
}

/// The game as the library journal has it when its status is asked.
struct Shelf {
    paths: Paths,
    /// The chain a download fills: the update, else the release.
    chain: Release,
    /// The release the game runs, installed or not yet.
    active: Option<Release>,
    /// Every pack of the chain is in the library.
    complete: bool,
}

impl Games {
    pub(super) fn install_status(&self, game: GameKey) -> Result<GameStatus, String> {
        let (paths, chain, active, has_update, complete) = self.delivery.library(|library| {
            Ok((
                library.paths().clone(),
                library.chain(game).cloned(),
                library.releases().get(&game).cloned(),
                library.updates().contains_key(&game),
                library.missing_packs(game).is_empty(),
            ))
        })?;
        let mut status = GameStatus {
            kind: "unknown",
            phase: InstallPhase::Downloading,
            message: None,
            game_message: None,
            cpu_percent: None,
            progress: None,
            remaining_seconds: None,
            download: None,
            download_error: None,
            download_paused: false,
            sources: Vec::new(),
            asset_notice: None,
            has_update,
            update: self.delivery.update_offer(game),
            can_play: false,
            running: false,
            require_seeding: false,
            data_only: false,
            missing_deps: Vec::new(),
            outdated_deps: Vec::new(),
            dep_folders: std::collections::BTreeMap::new(),
        };
        self.downloaded(game, &mut status)?;
        if status.download.is_none() && !complete {
            status.download_paused = self.delivery.is_download_paused(game);
            if !status.download_paused {
                status.download_error = self.delivery.last_download_error(game);
            }
        }
        let Some(chain) = chain else {
            return Ok(status);
        };
        let shelf = Shelf {
            paths,
            chain,
            active,
            complete,
        };
        self.planned(game, &shelf, &mut status)?;
        self.operated(game, &shelf, &mut status)?;
        if self.delivery.is_install_pending(game) && status.phase == InstallPhase::ReadyToPrepare {
            status.phase = InstallPhase::Preparing;
            status.message = Some("Распаковка файлов на диск…".to_owned());
        }
        if status.download.is_some()
            || self.delivery.is_busy_installing(game)
            || status.has_update
            || status.data_only
            || !status.missing_deps.is_empty()
        {
            status.can_play = false;
        }
        Ok(status)
    }

    /// Step 1, what is downloaded: the transfers of the game that run.
    fn downloaded(&self, game: GameKey, status: &mut GameStatus) -> Result<(), String> {
        if let Some(download) = self.delivery.download_progress(game)? {
            status.message = Some(
                if download.checking {
                    "Проверка скачанных файлов на диске…"
                } else if download.waiting_for_peers {
                    "Ищем раздающих файлы игры"
                } else {
                    "Скачивание файлов из сети"
                }
                .into(),
            );
            status.download = Some(download);
        }
        Ok(())
    }

    /// Step 2, what the plan says: the installed release may be played; the
    /// chain whose files are all here names its originals and whether it is
    /// ready, waits for the preparation or is held.
    fn planned(&self, game: GameKey, shelf: &Shelf, status: &mut GameStatus) -> Result<(), String> {
        let chain = &shelf.chain;
        let installed = shelf.active.as_ref().filter(|release| release.installed);
        let mut uses: Vec<dodged_package::Hash> = Vec::new();
        if let Some(plan) = installed.and_then(|_| self.game_plan(game, true).ok()) {
            status.kind = "native";
            status.data_only = plan.descriptor.manifest.is_data_only();
            status.can_play = !status.data_only;
            status.asset_notice = notice_of(&plan)?;
            status.require_seeding = plan.descriptor.manifest.require_seeding();
            uses = plan.descriptor.manifest.uses().to_vec();
        }
        if let Ok(descriptor) = self.cached_descriptor(&shelf.paths, &chain.manifest) {
            status.kind = "native";
            status.require_seeding |= descriptor.manifest.require_seeding();
            if installed.is_none() {
                status.data_only = descriptor.manifest.is_data_only();
                uses = descriptor.manifest.uses().to_vec();
            }
        }
        if !uses.is_empty() {
            let dep_releases: Vec<(GameKey, Option<dodged_package::Hash>, bool)> =
                self.delivery.library(|library| {
                    Ok(uses
                        .iter()
                        .map(|hash| {
                            let key = GameKey(*hash);
                            let installed_manifest = library
                                .releases()
                                .get(&key)
                                .filter(|release| release.installed)
                                .map(|release| release.manifest);
                            let update_started = library.updates().contains_key(&key);
                            (key, installed_manifest, update_started)
                        })
                        .collect())
                })?;
            let local_dep_folders = dep_folders::read_all(&shelf.paths);
            for (dep_key, dep_manifest, dep_update_started) in dep_releases {
                if let Some(local_dir) = local_dep_folders.get(&dep_key) {
                    status
                        .dep_folders
                        .insert(dep_key, local_dir.display().to_string());
                }
                match dep_manifest {
                    None => {
                        if !local_dep_folders.contains_key(&dep_key) {
                            status.missing_deps.push(dep_key);
                        }
                    }
                    Some(manifest_hash) => {
                        if let Ok(dep_desc) = self.cached_descriptor(&shelf.paths, &manifest_hash) {
                            status.require_seeding |= dep_desc.manifest.require_seeding();
                        }
                        if dep_update_started || self.delivery.update_offer(dep_key).is_some() {
                            status.outdated_deps.push(dep_key);
                        }
                    }
                }
            }
            if !status.missing_deps.is_empty() {
                status.can_play = false;
            }
        }
        if chain.packs.is_empty() || !shelf.complete {
            return Ok(());
        }
        let plan = match self.game_plan(game, false) {
            Ok(plan) => plan,
            Err(error) => {
                status.phase = InstallPhase::Error;
                status.message = Some(format!("Не удалось проверить описание игры. Удалите игру и загрузите её заново. {error}"));
                return Ok(());
            }
        };
        status.kind = "native";
        if plan.assets.is_some() {
            status.asset_notice = notice_of(&plan)?;
            status.sources = sources_of(&plan);
        }
        status.phase = if status.sources.iter().any(|source| source.root.is_none()) {
            InstallPhase::Sources
        } else if chain.installed {
            InstallPhase::Ready
        } else {
            InstallPhase::ReadyToPrepare
        };
        if status.phase == InstallPhase::ReadyToPrepare {
            let gate = self.delivery.candidate_gate(game, &chain.manifest);
            if gate != Gate::Enable {
                status.phase = InstallPhase::Held;
                status.message = Some(self.delivery.held_message(game, &chain.manifest));
            } else if preparer_awaits_consent(&plan).unwrap_or(true) {
                status.message = Some(CONSENT_BEFORE_PREPARER.to_owned());
            }
        }
        Ok(())
    }

    /// Step 3, what the operation does: a running one names the phase, its
    /// progress and its phrase; a finished one leaves its error while it is
    /// about the release the page shows.
    fn operated(
        &self,
        game: GameKey,
        shelf: &Shelf,
        status: &mut GameStatus,
    ) -> Result<(), String> {
        let removal = self.delivery.game_removal(game)?;
        let Some(job) = self.delivery.operation(game)? else {
            return Ok(());
        };
        status.progress = job.progress.clone();
        status.running = job.active && job.phase == Phase::Running;
        if !job.active {
            let ran_active = job.phase == Phase::Running
                && shelf
                    .active
                    .as_ref()
                    .is_some_and(|release| release.manifest == job.manifest);
            if job.removal == removal && (job.manifest == shelf.chain.manifest || ran_active) {
                if let Some(error) = &job.error {
                    status.phase = if job.phase == Phase::Running {
                        InstallPhase::LaunchError
                    } else {
                        InstallPhase::Error
                    };
                    status.message = Some(error.clone());
                    status.game_message = job.game_message.clone();
                }
            }
            return Ok(());
        }
        status.remaining_seconds = (!job.cancelled() && !status.running)
            .then(|| job.remaining_seconds())
            .flatten();
        status.can_play = false;
        status.phase = if status.running && !job.launched {
            InstallPhase::Launching
        } else if status.running {
            InstallPhase::Running
        } else {
            InstallPhase::Preparing
        };
        status.message = Some(
            if job.cancelled() {
                "Завершаем отмену…"
            } else if job.phase == Phase::Checking {
                "Ищем и проверяем оригинальные файлы…"
            } else if status.running {
                if job.launched {
                    "Игра запущена"
                } else {
                    "Проверяем файлы и запускаем игру…"
                }
            } else {
                "Подготавливаем файлы игры…"
            }
            .to_owned(),
        );
        if !job.cancelled() && !status.running {
            if let Some(progress) = &status.progress {
                // Only the launcher's own stage names are its phrases.
                if progress.from_game {
                    status.game_message = Some(progress.label.clone());
                } else {
                    status.message = Some(progress.label.clone());
                }
            }
        }
        if status.running && job.launched {
            status.cpu_percent = job.cpu_percent;
        }
        Ok(())
    }
}

/// The notice of the originals of a release, with names as they may be shown.
fn notice_of(plan: &Plan) -> Result<Option<dodged_package::AssetNotice>, String> {
    plan.assets
        .as_ref()
        .map(|assets| plan.descriptor.asset_notice(assets).map(shown_notice))
        .transpose()
        .map_err(|error| format!("{error:#}"))
}

/// The originals a release declares and where the player's copies are bound.
fn sources_of(plan: &Plan) -> Vec<GameSourceStatus> {
    let sources = plan.assets.iter().flat_map(|assets| &assets.sources);
    let attribution = plan.descriptor.manifest.page.attribution.as_ref();
    sources
        .map(|source| {
            let binding = plan
                .bindings
                .get(&source.id)
                .filter(|binding| binding.matches_source(source));
            let product = attribution
                .and_then(|attribution| {
                    attribution
                        .sources
                        .iter()
                        .find(|item| item.source == source.id)
                })
                .and_then(|item| shown_name(&item.title))
                .unwrap_or_else(|| product_name(&source.product));
            GameSourceStatus {
                id: source.id.clone(),
                product,
                app_id: source.product.app_id(),
                root: binding.map(|binding| binding.root.display().to_string()),
                variant: binding.map(|binding| binding.variant.clone()),
            }
        })
        .collect()
}

/// A name the publisher gave an original or its studio, as it may be shown:
/// squeezed, and only while it passes the text filter (policy §6) — it is a
/// stranger's text like the title of the page.
fn shown_name(name: &str) -> Option<String> {
    crate::catalog::fails(name)
        .is_none()
        .then(|| dodged_sdk_proto::text::squeeze(name))
}

/// An original by its store and number: how it goes when the publisher's
/// name for it is not shown.
fn product_name(product: &dodged_package::Product) -> String {
    match product {
        dodged_package::Product::Steam { app_id } => format!("Steam · AppID {app_id}"),
        dodged_package::Product::SteamWorkshop { app_id, item_id } => {
            format!("Steam Workshop · AppID {app_id} · {item_id}")
        }
    }
}

/// The notice of the originals with the publisher's names as they may be
/// shown: a title that fails the filter gives way to the store and number,
/// such a studio is left out.
fn shown_notice(mut notice: dodged_package::AssetNotice) -> dodged_package::AssetNotice {
    for source in &mut notice.sources {
        source.title = shown_name(&source.title).unwrap_or_else(|| product_name(&source.product));
        source.studio = source.studio.take().and_then(|studio| shown_name(&studio));
    }
    notice
}

#[cfg(test)]
mod name_tests {
    use super::*;
    use dodged_package::{AssetNotice, AssetNoticeSource, Product};

    /// The names of originals are a stranger's text: a link, a contact or a
    /// listed word in one is not shown, the original goes by its store and
    /// number; a clean name is shown.
    #[test]
    fn a_name_of_an_original_passes_the_text_filter_or_is_not_shown() {
        let source = |title: &str, studio: Option<&str>| AssetNoticeSource {
            product: Product::Steam { app_id: 480 },
            title: title.into(),
            studio: studio.map(Into::into),
        };
        let notice = shown_notice(AssetNotice {
            independent_project: true,
            sources: vec![
                source("Base Game 2", Some("Studio a.s.")),
                source("Base Game — example.com", Some("Пишите @studio_dev")),
            ],
        });
        assert_eq!(
            notice.sources[0],
            source("Base Game 2", Some("Studio a.s."))
        );
        assert_eq!(notice.sources[1], source("Steam · AppID 480", None));
        assert_eq!(shown_name("наш Дискорд"), None);
    }
}
