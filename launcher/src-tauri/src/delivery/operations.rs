//! Who works with the files of a library game now: a check of originals, a
//! preparation or a run. The table is delivery state: delivery must know
//! that a game runs before it removes or replaces its release, it stops the
//! work on a release that changed, notes the intent to prepare a release it
//! hands off, and cleans the folders of a game when nothing works on it.
//!
//! The games module drives the operations only through the methods here —
//! begin, advance, finish, cancel, ask. The table is closed to it: what it
//! reads of an operation is a copy ([`Delivery::operation`]), and the two
//! writes an operation makes into the library journal
//! ([`Delivery::bind_sources`], [`Delivery::mark_prepared`]) pass only
//! while that operation is the current one.

use super::Delivery;
use anyhow::ensure;
use dodged_core::game::{self, PreparationProgress};
use dodged_core::originals::SourceBinding;
use dodged_core::Paths;
use dodged_package::Hash;
use dodged_sdk_proto::ids::GameKey;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct GameOperations {
    pub(super) next: u64,
    pub(super) jobs: BTreeMap<GameKey, GameOperation>,
    pub(super) installs: BTreeMap<GameKey, InstallIntent>,
}

/// The intent to prepare one downloaded generation of a game by itself.
#[derive(Clone, Copy)]
pub(super) struct InstallIntent {
    manifest: Hash,
    removal: u64,
    started: bool,
    pending_prepare: bool,
}

/// What an operation does with the files of a game.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Phase {
    /// The player's originals are looked for and checked; no code of the
    /// release runs.
    Checking,
    /// The preparer of the release runs.
    Preparing,
    /// The game runs.
    Running,
}

/// Why a preparation is asked to start by itself ([`Delivery::install_due`]).
#[derive(Clone, Copy)]
pub(crate) enum InstallTrigger {
    /// A release may be ready: a generation not tried yet starts once.
    Downloaded,
    /// The player asked: a cancelled or failed attempt may start again.
    Requested,
    /// An operation ended: only an intent that waited for it starts.
    Idle,
}

/// What a working operation reports of itself ([`Delivery::advance`]).
pub(crate) enum Step {
    /// The originals are bound: the preparer starts.
    Preparing,
    /// How far the preparer is.
    Progress(PreparationProgress),
    /// The process of the game is created.
    Launched,
    /// CPU load of the running game, percent of all logical processors.
    Cpu(u8),
    /// Text the preparer or the game left behind a failure.
    GameMessage(Option<String>),
}

/// An operation on a game. The modules above get a copy to read.
#[derive(Clone)]
pub(crate) struct GameOperation {
    pub(super) token: u64,
    pub(crate) manifest: Hash,
    pub(crate) removal: u64,
    pub(super) cancel: Arc<AtomicBool>,
    pub(crate) require_seeding: bool,
    pub(super) stopped_by_seeding: Arc<AtomicBool>,
    pub(crate) phase: Phase,
    pub(crate) progress: Option<PreparationProgress>,
    pub(crate) eta: Option<super::eta::ProgressEta>,
    pub(crate) active: bool,
    pub(crate) launched: bool,
    pub(crate) error: Option<String>,
    /// Text of the preparer or the game (its log tail after a failure),
    /// shown only inside "Сообщение игры" (reference-launcher-policy §1).
    pub(crate) game_message: Option<String>,
    /// CPU load of the running game, percent of all logical processors.
    pub(crate) cpu_percent: Option<u8>,
}

impl GameOperation {
    /// The operation was asked to stop.
    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    /// Estimated seconds left in the current counted stage, if stable.
    pub(crate) fn remaining_seconds(&self) -> Option<u64> {
        if !self.active || self.cancelled() || self.phase == Phase::Running {
            return None;
        }
        self.eta
            .as_ref()
            .and_then(|eta| eta.remaining_seconds(std::time::Instant::now()))
    }
}

impl Delivery {
    /// Begins an operation on release `manifest` of `game` and gives its
    /// token and its cancel flag. One operation per game and one running
    /// game at a time; the role hears that a game runs. Called with
    /// [`Self::serial`] held.
    pub(crate) fn begin_operation(
        &self,
        game: GameKey,
        manifest: Hash,
        phase: Phase,
    ) -> Result<(u64, Arc<AtomicBool>), String> {
        let (token, cancel, _) = self.begin_operation_with_seeding(game, manifest, phase, false)?;
        Ok((token, cancel))
    }

    /// Like [`Self::begin_operation`], recording whether a running game
    /// requires active seeding (`payload.requireSeeding`) and returning a
    /// secondary flag set when sharing is turned off mid-session.
    pub(crate) fn begin_operation_with_seeding(
        &self,
        game: GameKey,
        manifest: Hash,
        phase: Phase,
        require_seeding: bool,
    ) -> Result<(u64, Arc<AtomicBool>, Arc<AtomicBool>), String> {
        let removal = self.game_removal(game)?;
        let mut games = super::lock(&self.operations);
        if games.jobs.get(&game).is_some_and(|job| job.active) {
            return Err("Дождитесь завершения текущей операции с игрой".to_owned());
        }
        let running = phase == Phase::Running;
        let another = |job: &GameOperation| job.active && job.phase == Phase::Running;
        if running && games.jobs.values().any(another) {
            return Err("Сначала закройте запущенную игру".to_owned());
        }
        games.next = games
            .next
            .checked_add(1)
            .ok_or("Исчерпан счётчик операций")?;
        let token = games.next;
        let cancel = Arc::new(AtomicBool::new(false));
        let stopped_by_seeding = Arc::new(AtomicBool::new(false));
        games.jobs.insert(
            game,
            GameOperation {
                token,
                manifest,
                removal,
                cancel: cancel.clone(),
                require_seeding: running && require_seeding,
                stopped_by_seeding: stopped_by_seeding.clone(),
                phase,
                progress: None,
                eta: None,
                active: true,
                launched: false,
                error: None,
                game_message: None,
                cpu_percent: None,
            },
        );
        if !running {
            games.installs.insert(
                game,
                InstallIntent {
                    manifest,
                    removal,
                    started: true,
                    pending_prepare: false,
                },
            );
        }
        drop(games);
        self.state_epoch.fetch_add(1, Ordering::Release);
        if running {
            self.tell_game_running();
        }
        Ok((token, cancel, stopped_by_seeding))
    }

    /// One automatic preparation per downloaded generation of a game: is one
    /// of release `manifest` due now. The download worker and the local
    /// preparation share this one intent; a finished cancelled operation is
    /// resumed only by a new explicit action. Called with [`Self::serial`]
    /// held, which excludes cancellation.
    pub(crate) fn install_due(
        &self,
        game: GameKey,
        manifest: Hash,
        trigger: InstallTrigger,
    ) -> Result<bool, String> {
        let removal = self.game_removal(game)?;
        let mut games = super::lock(&self.operations);
        let this =
            |intent: &InstallIntent| intent.manifest == manifest && intent.removal == removal;
        let known = games.installs.get(&game).is_some_and(this);
        if matches!(trigger, InstallTrigger::Requested)
            || (!known && matches!(trigger, InstallTrigger::Downloaded))
        {
            games.installs.insert(
                game,
                InstallIntent {
                    manifest,
                    removal,
                    started: false,
                    pending_prepare: false,
                },
            );
        }
        let waits = |intent: &InstallIntent| this(intent) && !intent.started;
        Ok(games.installs.get(&game).is_some_and(waits)
            && !games.jobs.get(&game).is_some_and(|job| job.active))
    }

    /// Notes what the operation `token` on `game` reports. False: that
    /// operation is no longer the one in the table.
    pub(crate) fn advance(&self, game: GameKey, token: u64, step: Step) -> bool {
        let Ok(mut games) = self.operations.lock() else {
            return false;
        };
        let Some(job) = games.jobs.get_mut(&game).filter(|job| job.token == token) else {
            return false;
        };
        let launched = matches!(step, Step::Launched);
        match step {
            Step::Preparing => job.phase = Phase::Preparing,
            Step::Progress(progress) => {
                super::eta::ProgressEta::update(
                    &mut job.eta,
                    &progress,
                    std::time::Instant::now(),
                );
                job.progress = Some(progress);
            }
            Step::Launched => job.launched = true,
            Step::Cpu(percent) => job.cpu_percent = Some(percent),
            Step::GameMessage(text) => job.game_message = text,
        }
        drop(games);
        if launched {
            self.tell(super::Notice::GameLaunched(game));
        }
        true
    }

    /// The originals an operation found for its release: bindings that no
    /// longer hold are forgotten and the found ones are kept in the library
    /// journal. Called with [`Self::serial`] held.
    pub(crate) fn bind_sources(
        &self,
        game: GameKey,
        token: u64,
        manifest: Hash,
        declared: &[String],
        missing: Vec<String>,
        bindings: Vec<SourceBinding>,
    ) -> Result<(), String> {
        self.operation_current(game, token, manifest)?;
        self.with_library(|library| {
            library.retain_sources(game, manifest, declared)?;
            for id in missing {
                library.unbind_source(game, manifest, &id)?;
            }
            for binding in bindings {
                library.bind_source(game, manifest, binding)?;
            }
            Ok(())
        })
    }

    /// Live check under the library lock whether pure-Raw pack `hash` is still
    /// unshared and safe to stream-delete for `game`'s `manifest` right now.
    pub(crate) fn can_release_pack_now(
        &self,
        game: GameKey,
        manifest: Hash,
        hash: Hash,
    ) -> bool {
        self.with_library(|library| Ok(library.can_release_pack_now(game, &manifest, &hash)))
            .unwrap_or(false)
    }

    /// Tells the network role right away that stream-deleted packs now have
    /// `.slices` maps pointing at the newly materialized generation.
    pub(crate) fn commit_slices_written(&self, hashes: &[Hash]) {
        for hash in hashes {
            let _ = self.send_request(dodged_ipc::Request::InstallCommitted { hash: *hash });
        }
    }

    /// Tells the network role to forget packs whose `.pack`/`.slices` copy was
    /// removed on cancel, failure, or damaged-generation repair so retry
    /// fetches them cleanly.
    pub(crate) fn forget_dropped_packs(&self, hashes: &[Hash]) {
        for hash in hashes {
            let _ = self.send_request(dodged_ipc::Request::RemoveObject { hash: *hash });
        }
    }

    /// Re-points any `.slices` whose target lies inside `leaving_dir` onto
    /// another remaining installed generation (or drops dangling `.slices`) and
    /// synchronizes the network role before `leaving_dir` is deleted.
    pub(super) fn repoint_slices_leaving(&self, leaving_dir: &std::path::Path) {
        let Ok((repointed, dropped)) =
            self.with_library(|library| library.repoint_slices_leaving(leaving_dir))
        else {
            return;
        };
        self.commit_slices_written(&repointed);
        self.forget_dropped_packs(&dropped);
    }

    /// The preparation of release `manifest` ended with `key`: mark prepared
    /// first, then `switch_release` commits the release and compacts/prunes.
    pub(crate) fn mark_prepared(
        &self,
        game: GameKey,
        token: u64,
        manifest: Hash,
        key: String,
    ) -> Result<(), String> {
        let _serial = self.serial()?;
        self.operation_current(game, token, manifest)?;
        self.with_library(|library| library.mark_prepared(game, manifest, key))?;
        self.switch_release(game)
    }

    /// The operation `token` ended with `result`. The role hears that the
    /// game stopped, and the folders nothing works on any more are cleaned.
    pub(crate) fn finish_operation(&self, game: GameKey, token: u64, result: Result<(), String>) {
        let ran = self.operations.lock().is_ok_and(|mut games| {
            let Some((ran, manifest)) = games
                .jobs
                .get_mut(&game)
                .filter(|job| job.token == token)
                .map(|job| {
                    let ran = job.phase == Phase::Running;
                    job.active = false;
                    job.error = if job.cancelled() && !ran {
                        Some("Операция отменена".to_owned())
                    } else {
                        result.err()
                    };
                    (ran, job.manifest)
                })
            else {
                return false;
            };
            if !ran {
                if let Some(intent) = games
                    .installs
                    .get_mut(&game)
                    .filter(|intent| intent.manifest == manifest)
                {
                    intent.pending_prepare = false;
                }
            }
            ran
        });
        self.state_epoch.fetch_add(1, Ordering::Release);
        if ran {
            self.tell_game_running();
            if !self.native_game_running() {
                self.tell(super::Notice::GameStopped);
            }
        }
        let Ok(_serial) = self.installing.lock() else {
            return;
        };
        if let Err(error) = self.cleanup_local_games() {
            eprintln!("local game cleanup: {error}");
        }
        self.prune_local_game(game);
    }

    /// Stops the work on `game` that is not a running game, and no
    /// preparation of its downloaded generation starts by itself.
    pub(crate) fn invalidate_game_operation(&self, game: GameKey) -> Result<(), String> {
        let mut games = super::lock(&self.operations);
        if let Some(intent) = games.installs.get_mut(&game) {
            intent.started = true;
            intent.pending_prepare = false;
        }
        if let Some(job) = games.jobs.get_mut(&game) {
            // Running active versions keep their original files pinned until
            // exit. A newer candidate does not cancel an existing game.
            if job.phase != Phase::Running {
                job.cancel.store(true, Ordering::Release);
            }
        }
        self.state_epoch.fetch_add(1, Ordering::Release);
        Ok(())
    }

    pub(crate) fn mark_install_pending(&self, game: GameKey, manifest: Hash) {
        let Ok(removal) = self.game_removal(game) else {
            return;
        };
        if let Ok(mut games) = self.operations.lock() {
            if games
                .jobs
                .get(&game)
                .is_some_and(|job| job.active && job.phase == Phase::Running)
            {
                return;
            }
            match games.installs.get_mut(&game) {
                Some(intent) if intent.manifest == manifest && intent.removal == removal => {
                    intent.pending_prepare = true;
                }
                _ => {
                    games.installs.insert(
                        game,
                        InstallIntent {
                            manifest,
                            removal,
                            started: false,
                            pending_prepare: true,
                        },
                    );
                }
            }
        }
        self.state_epoch.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn clear_install_pending(&self, game: GameKey, manifest: Hash) {
        if let Ok(mut games) = self.operations.lock() {
            if let Some(intent) = games
                .installs
                .get_mut(&game)
                .filter(|intent| intent.manifest == manifest)
            {
                intent.pending_prepare = false;
            }
        }
        self.state_epoch.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn is_install_pending(&self, game: GameKey) -> bool {
        let Ok(removal) = self.game_removal(game) else {
            return false;
        };
        self.operations.lock().is_ok_and(|games| {
            games
                .installs
                .get(&game)
                .is_some_and(|intent| intent.pending_prepare && intent.removal == removal)
        })
    }

    pub(crate) fn is_busy_installing(&self, game: GameKey) -> bool {
        let removal = self.game_removal(game).ok();
        let op_busy = self
            .operations
            .lock()
            .map(|games| {
                games.installs.get(&game).is_some_and(|intent| {
                    intent.pending_prepare && removal == Some(intent.removal)
                }) || games
                    .jobs
                    .get(&game)
                    .is_some_and(|job| job.active && job.phase != Phase::Running)
            })
            .unwrap_or(true);
        if op_busy {
            return true;
        }
        self.network
            .lock()
            .map(|network| {
                network.downloads.values().any(|d| {
                    d.game == Some(game)
                        && d.state != super::DownloadState::Failed
                        && (d.state == super::DownloadState::Downloading || d.installing)
                })
            })
            .unwrap_or(true)
    }

    pub(super) fn operations_installing(
        &self,
        incomplete_chains: &BTreeMap<GameKey, Hash>,
        removals: &BTreeMap<GameKey, u64>,
    ) -> Vec<super::InstallingGame> {
        let Ok(games) = self.operations.lock() else {
            return Vec::new();
        };
        let mut by_game = BTreeMap::new();
        for (&game, &manifest) in incomplete_chains {
            let removal = removals.get(&game).copied().unwrap_or_default();
            let pending = games.installs.get(&game).is_some_and(|intent| {
                intent.pending_prepare
                    && intent.manifest == manifest
                    && removal == intent.removal
            });
            if pending {
                by_game.insert(
                    game,
                    super::InstallingGame {
                        game,
                        phase: "installing",
                        message: "Распаковка файлов на диск…".to_owned(),
                        completed: 0,
                        total: None,
                        remaining_seconds: None,
                    },
                );
            }
        }
        for (&game, job) in &games.jobs {
            if !job.active || job.phase == Phase::Running {
                continue;
            }
            let own_progress = job.progress.as_ref().filter(|progress| !progress.from_game);
            let (phase, message) = if job.cancelled() {
                ("installing", "Завершаем отмену…".to_owned())
            } else if job.phase == Phase::Checking {
                (
                    "verifying",
                    own_progress.map_or_else(
                        || "Проверка файлов на диске…".to_owned(),
                        |progress| progress.label.clone(),
                    ),
                )
            } else {
                let phase = if own_progress.is_some_and(|progress| progress.phase == "verifying") {
                    "verifying"
                } else {
                    "installing"
                };
                let message = own_progress.map_or_else(
                    || "Распаковка файлов на диск…".to_owned(),
                    |progress| progress.label.clone(),
                );
                (phase, message)
            };
            by_game.insert(
                game,
                super::InstallingGame {
                    game,
                    phase,
                    message,
                    completed: own_progress.map_or(0, |progress| progress.completed),
                    total: own_progress.and_then(|progress| progress.total),
                    remaining_seconds: own_progress
                        .is_some()
                        .then(|| job.remaining_seconds())
                        .flatten(),
                },
            );
        }
        by_game.into_values().collect()
    }

    /// True while any local game job (verify, install, prepare, run) or pending
    /// handoff-to-prepare transition is active.
    pub(super) fn operations_busy(&self) -> bool {
        self.operations.lock().is_ok_and(|games| {
            games.jobs.values().any(|job| job.active)
                || games.installs.values().any(|intent| intent.pending_prepare)
        })
    }

    /// The currently running game, if any.
    pub(super) fn running_game(&self) -> Option<GameKey> {
        self.operations.lock().ok().and_then(|games| {
            games
                .jobs
                .iter()
                .find(|(_, job)| job.active && job.phase == Phase::Running)
                .map(|(&game, _)| game)
        })
    }

    /// «Остановить игру»: the running game of `game` is asked to stop.
    pub(crate) fn stop_game(&self, game: GameKey) -> Result<(), String> {
        let games = super::lock(&self.operations);
        let running = |job: &&GameOperation| job.phase == Phase::Running;
        if let Some(job) = games.jobs.get(&game).filter(running) {
            job.cancel.store(true, Ordering::Release);
        }
        Ok(())
    }

    /// The launcher exits: no preparation starts by itself any more and
    /// every operation is asked to stop.
    pub(crate) fn shutdown_games(&self) {
        if let Ok(mut games) = self.operations.lock() {
            for intent in games.installs.values_mut() {
                intent.started = true;
                intent.pending_prepare = false;
            }
            for job in games.jobs.values() {
                job.cancel.store(true, Ordering::Release);
            }
        }
    }

    /// Is the operation `token` still the work on release `manifest` of
    /// `game`: not cancelled, begun after the last removal, and the release
    /// is the one the game follows.
    pub(crate) fn operation_current(
        &self,
        game: GameKey,
        token: u64,
        manifest: Hash,
    ) -> Result<(), String> {
        let removal = self.game_removal(game)?;
        let games = super::lock(&self.operations);
        let current = games.jobs.get(&game).is_some_and(|job| {
            job.token == token
                && job.manifest == manifest
                && job.removal == removal
                && job.active
                && !job.cancelled()
        });
        if !current {
            return Err("Операция отменена".to_owned());
        }
        drop(games);
        self.with_library(|library| {
            ensure!(
                library
                    .chain(game)
                    .is_some_and(|release| release.manifest == manifest),
                "Релиз изменился или игра удалена"
            );
            Ok(())
        })
    }

    /// The last operation on `game`, for its page: a copy.
    pub(crate) fn operation(&self, game: GameKey) -> Result<Option<GameOperation>, String> {
        let games = super::lock(&self.operations);
        Ok(games.jobs.get(&game).cloned())
    }

    /// A process of the publisher lives: a preparation or a game. Meanwhile
    /// no screen creates, imports or shows the seed phrase (policy §1).
    pub(crate) fn game_process_alive(&self) -> bool {
        self.operations
            .lock()
            .map(|games| {
                games
                    .jobs
                    .values()
                    .any(|job| job.active && matches!(job.phase, Phase::Preparing | Phase::Running))
            })
            .unwrap_or(true)
    }

    pub(crate) fn native_game_running(&self) -> bool {
        self.operations
            .lock()
            .map(|games| {
                games
                    .jobs
                    .values()
                    .any(|job| job.active && job.phase == Phase::Running)
            })
            .unwrap_or(true)
    }

    /// Whether the network role should pause sharing while a game runs:
    /// ordinary games pause sharing, games with mandatory seeding keep it on.
    pub(crate) fn should_pause_sharing(&self) -> bool {
        self.operations
            .lock()
            .map(|games| {
                games
                    .jobs
                    .values()
                    .any(|job| job.active && job.phase == Phase::Running && !job.require_seeding)
            })
            .unwrap_or(true)
    }

    /// Called when the user turns sharing off without active VIP: stops any
    /// running game that requires seeding and cancels active downloads of
    /// releases that require seeding.
    pub(crate) fn enforce_seeding_disabled(&self) {
        super::lock(&self.auto_seed).clear();
        if let Ok(games) = self.operations.lock() {
            for job in games.jobs.values() {
                if job.active && job.phase == Phase::Running && job.require_seeding {
                    job.stopped_by_seeding.store(true, Ordering::Release);
                    job.cancel.store(true, Ordering::Release);
                }
            }
        }
        let Ok(_serial) = self.serial() else {
            return;
        };
        let downloading: Vec<GameKey> = {
            let network = super::lock(&self.network);
            network
                .downloads
                .values()
                .filter(|d| d.state == super::DownloadState::Downloading)
                .filter_map(|d| d.game)
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect()
        };
        for game in downloading {
            let manifest = self
                .with_library(|library| Ok(library.chain(game).map(|c| c.manifest)))
                .ok()
                .flatten();
            if manifest.is_some_and(|manifest| self.manifest_requires_seeding(&manifest)) {
                self.stop_seeding_required_download(game);
            }
        }
    }

    pub(crate) fn ensure_game_stopped(&self, game: GameKey) -> Result<(), String> {
        let games = super::lock(&self.operations);
        if games
            .jobs
            .get(&game)
            .is_some_and(|job| job.active && job.phase == Phase::Running)
        {
            return Err("Сначала закройте игру".to_owned());
        }
        Ok(())
    }

    /// How many times `game` was removed: an operation begun before a removal
    /// is no longer current.
    pub(crate) fn game_removal(&self, game: GameKey) -> Result<u64, String> {
        Ok(super::lock(&self.network)
            .removals
            .get(&game)
            .copied()
            .unwrap_or_default())
    }

    fn game_paths(&self) -> Result<Paths, String> {
        self.with_library(|library| Ok(library.paths().clone()))
    }

    pub(crate) fn prune_local_game(&self, game: GameKey) {
        let Ok(paths) = self.game_paths() else {
            return;
        };
        let keep = self.with_library(|library| {
            Ok(library.identity(game).cloned().map(|identity| {
                let keep = library
                    .releases()
                    .get(&game)
                    .into_iter()
                    .chain(library.updates().get(&game))
                    .map(|release| {
                        (
                            release.manifest,
                            release
                                .preparation
                                .clone()
                                .unwrap_or_else(|| "0".repeat(64)),
                        )
                    })
                    .collect::<Vec<_>>();
                (identity, keep)
            }))
        });
        if let Ok(Some((identity, keep))) = keep {
            let busy = self
                .operations
                .lock()
                .map(|games| games.jobs.get(&game).is_some_and(|job| job.active))
                .unwrap_or(true);
            if !busy {
                // Re-point any `.slices` pointing into old generations that
                // `game::prune` is about to delete.
                if let Ok(Some(folder)) =
                    self.with_library(|library| Ok(library.game_folder(&identity)))
                {
                    let keep_names: std::collections::BTreeSet<String> =
                        keep.iter().map(|(h, _)| hex::encode(h)).collect();
                    if let Ok(entries) = std::fs::read_dir(folder.join("releases")) {
                        for entry in entries.flatten() {
                            let name = entry.file_name().to_string_lossy().into_owned();
                            if !keep_names.contains(&name) {
                                self.repoint_slices_leaving(&entry.path());
                            }
                        }
                    }
                }
                if let Err(error) = game::prune(&paths, &identity, &keep) {
                    eprintln!("local game prune: {error:#}");
                }
            }
        }
    }

    /// Called with the short install transition lock held. If a worker is
    /// active, its completion retries this durable queue after releasing pins.
    /// A game that fails stays queued for the next pass; the others go on.
    pub(super) fn cleanup_local_games(&self) -> Result<(), String> {
        let identities =
            self.with_library(|library| Ok(library.pending_game_cleanup().to_vec()))?;
        if identities.is_empty() {
            return Ok(());
        }
        let paths = self.game_paths()?;
        for identity in identities {
            let busy = super::lock(&self.operations)
                .jobs
                .iter()
                .any(|(id, job)| job.active && identity.game_key().ok() == Some(id.0));
            if busy {
                continue;
            }
            if let Ok(Some(folder)) =
                self.with_library(|library| Ok(library.game_folder(&identity)))
            {
                self.repoint_slices_leaving(&folder);
            }
            if let Err(error) = game::cleanup(&paths, &identity) {
                eprintln!("local game cleanup: {error:#}");
                continue;
            }
            self.with_library(|library| library.finish_game_cleanup(&identity))?;
        }
        Ok(())
    }
}
