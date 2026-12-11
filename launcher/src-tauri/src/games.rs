//! The games of the library as their pages drive them: originals, the plan of
//! an operation, the player's consent, preparation, launch and status. A
//! unique operation token and the current manifest must both match before any
//! result is saved; local preparation is independent of network transfers.
//!
//! The table of operations is delivery state (`delivery::operations`):
//! delivery must know that a game runs before it removes or replaces its
//! release. This module begins, advances and finishes the operations through
//! the methods of delivery and reads the library through it; no field of the
//! delivery state is reached from here. Delivery calls nothing here: `main`
//! registers [`Games::may_prepare`] and, for a removed game,
//! [`Games::forget_consent`] as its listeners.

mod commands;
mod consent;
mod dep_folders;
mod launch;
mod originals;
mod plan;
mod status;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::downloaded_release;

pub use commands::{
    game_cancel_prepare, game_check_update, game_choose_dep_folder, game_choose_source,
    game_clear_dep_folder, game_download, game_find_sources, game_launch, game_prepare,
    game_status, game_stop, game_update, release_choose, release_status,
};

use crate::delivery::{Delivery, InstallTrigger, Phase, Step};
use crate::releases::Gate;
use consent::preparer_awaits_consent;
use dodged_core::game::{self, GameIdentity};
use dodged_core::originals::SourceBinding;
use dodged_core::Paths;
use dodged_package::{Hash, OriginalAssets, Package};
use dodged_sdk_proto::ids::GameKey;
use originals::resolve_originals;
use plan::local_preparation_ready;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::thread;

/// The games as the application holds them (a Tauri state): the delivery
/// whose library they live in, and the plans read from it.
#[derive(Clone)]
pub struct Games {
    delivery: Delivery,
    plans: Arc<Mutex<BTreeMap<(PathBuf, Hash), CachedPlan>>>,
}

#[derive(Clone)]
struct CachedPlan {
    manifest_len: u64,
    manifest_modified: Option<std::time::SystemTime>,
    assets_len: Option<u64>,
    assets_modified: Option<std::time::SystemTime>,
    descriptor: Arc<Package>,
    assets: Option<Arc<OriginalAssets>>,
}

struct Plan {
    paths: Paths,
    identity: GameIdentity,
    release: dodged_core::Release,
    descriptor: Arc<Package>,
    assets: Option<Arc<OriginalAssets>>,
    bindings: BTreeMap<String, SourceBinding>,
}

#[derive(Default)]
struct SourceResolution {
    declared: Vec<String>,
    bindings: Vec<SourceBinding>,
    missing: Vec<String>,
}

impl Games {
    pub fn new(delivery: Delivery) -> Self {
        Self {
            delivery,
            plans: Arc::default(),
        }
    }

    /// The listener `main` registers with delivery: a release of `game` may
    /// be ready for its local preparation.
    pub(crate) fn may_prepare(&self, game: GameKey) {
        if let Err(error) = self.start_local_install(game, InstallTrigger::Downloaded) {
            eprintln!("local game installation: {error}");
        }
    }

    /// Every file of the release the game follows is in the library.
    fn files_ready(&self, game: GameKey) -> Result<bool, String> {
        self.delivery.library(|library| {
            Ok(library
                .chain(game)
                .is_some_and(|chain| !chain.packs.is_empty())
                && library.missing_packs(game).is_empty())
        })
    }

    /// One automatic attempt per installed generation. A finished cancelled
    /// operation is resumed only by a new explicit install/prepare action.
    fn reserve_local_install(
        &self,
        game: GameKey,
        trigger: InstallTrigger,
    ) -> Result<Option<(Plan, u64, Arc<AtomicBool>)>, String> {
        let _serial = self.delivery.serial()?;
        let release = self.delivery.library(|library| {
            Ok(library
                .chain(game)
                .filter(|release| !release.installed && !release.packs.is_empty())
                .cloned())
        })?;
        let Some(release) = release else {
            return Ok(None);
        };
        // Policy §2: a release the gate keeps off waits for when it may start.
        if self.delivery.candidate_gate(game, &release.manifest) != Gate::Enable {
            self.delivery.clear_install_pending(game, release.manifest);
            return Ok(None);
        }
        let due = self.delivery.install_due(game, release.manifest, trigger)?;
        if !due || !self.files_ready(game)? {
            if self
                .delivery
                .operation(game)?
                .is_none_or(|job| !job.active)
            {
                self.delivery.clear_install_pending(game, release.manifest);
            }
            return Ok(None);
        }
        let plan = match self.game_plan(game, false) {
            Ok(plan) => plan,
            Err(error) => {
                self.delivery.clear_install_pending(game, release.manifest);
                return Err(error);
            }
        };
        let manifest = plan.release.manifest;
        let (token, cancel) = self
            .delivery
            .begin_operation(game, manifest, Phase::Checking)?;
        Ok(Some((plan, token, cancel)))
    }

    fn start_local_install(&self, game: GameKey, trigger: InstallTrigger) -> Result<(), String> {
        if let Some((plan, token, cancel)) = self.reserve_local_install(game, trigger)? {
            self.spawn_source_check(game, plan, token, cancel);
        }
        Ok(())
    }

    /// The worker of a begun check: the originals are looked for and bound,
    /// and the release is prepared when nothing else keeps it back.
    fn spawn_source_check(&self, game: GameKey, plan: Plan, token: u64, cancel: Arc<AtomicBool>) {
        let state = self.clone();
        thread::spawn(move || {
            let manifest = plan.release.manifest;
            let result = resolve_originals(&plan, &cancel)
                .map_err(|error| format!("{error:#}"))
                .and_then(|sources| {
                    state.complete_source_check(game, manifest, token, &cancel, sources)
                });
            state.finish(game, token, result);
        });
    }

    /// Source binding and the transition to preparation share the same token;
    /// cancellation has no gap in which an unrequested new job can start.
    fn complete_source_check(
        &self,
        game: GameKey,
        manifest: Hash,
        token: u64,
        cancel: &AtomicBool,
        sources: SourceResolution,
    ) -> Result<(), String> {
        let plan = {
            let _serial = self.delivery.serial()?;
            let SourceResolution {
                declared,
                bindings,
                missing,
            } = sources;
            self.delivery
                .bind_sources(game, token, manifest, &declared, missing, bindings)?;
            let plan = self.game_plan(game, false)?;
            // This path also runs by itself after a download, so it shows no
            // window: without the consent it stops and the button asks.
            if !self.files_ready(game)?
                || !local_preparation_ready(&plan)
                || self.delivery.candidate_gate(game, &manifest) != Gate::Enable
                || preparer_awaits_consent(&plan).map_err(|error| format!("{error:#}"))?
            {
                return Ok(());
            }
            if !self.delivery.advance(game, token, Step::Preparing) {
                return Err("Проверка оригиналов уже отменена".to_owned());
            }
            plan
        };
        self.prepare_operation(game, plan, token, cancel)
    }

    fn prepare_operation(
        &self,
        game: GameKey,
        plan: Plan,
        token: u64,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        // The preparer starts as a game does, under the gate: not under an
        // open native window, and counted from its start until the
        // preparation returns, so every window pauses it and its processes.
        let mut preparer = None;
        let manifest = plan.release.manifest;
        let previous = self
            .delivery
            .library(|library| {
                Ok(library
                    .releases()
                    .get(&game)
                    .filter(|release| release.installed && release.manifest != manifest)
                    .map(|release| release.manifest))
            })
            .ok()
            .flatten();
        let ready = game::prepare_releasing(
            &plan.paths,
            &plan.identity,
            &manifest,
            &plan.descriptor,
            &plan.bindings,
            previous.as_ref(),
            &|hash| self.delivery.can_release_pack_now(game, manifest, hash),
            &mut |event| match event {
                game::PackEvent::SlicesWritten(hashes) => {
                    self.delivery.commit_slices_written(&hashes);
                }
                game::PackEvent::PacksDropped(hashes) => {
                    self.delivery.forget_dropped_packs(&hashes);
                }
            },
            cancel,
            &mut |progress| {
                self.delivery.advance(game, token, Step::Progress(progress));
            },
            &mut |spawn| {
                preparer = Some(crate::core::start_game(spawn)?);
                Ok(())
            },
        );
        drop(preparer);
        let ready = ready.map_err(|error| self.operation_error(game, token, error))?;
        self.delivery
            .mark_prepared(game, token, plan.release.manifest, ready.key)
    }

    /// The launcher's message of a failed operation. The log tail of a
    /// preparer or a game in it goes to the job's "Сообщение игры" instead.
    fn operation_error(&self, game: GameKey, token: u64, error: anyhow::Error) -> String {
        let game_text = error
            .chain()
            .find_map(|cause| cause.downcast_ref::<game::GameFailure>())
            .and_then(|failure| failure.game_text.clone());
        self.delivery
            .advance(game, token, Step::GameMessage(game_text));
        format!("{error:#}")
    }

    /// The end of the operation `token`. A newer candidate may have completed
    /// its download while this one was stopping: its preparation starts now.
    /// The generation of the ended operation is never tried again by itself.
    fn finish(&self, game: GameKey, token: u64, result: Result<(), String>) {
        self.delivery.finish_operation(game, token, result);
        if let Err(error) = self.start_local_install(game, InstallTrigger::Idle) {
            eprintln!("local game installation: {error}");
        }
    }
}
