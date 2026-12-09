//! Installing and removing (§5): once every pack of a release is downloaded,
//! a handoff worker verifies each one and moves it into the library; a
//! handoff that is no longer current stops. Removal cancels and forgets.

use super::downloads::release_roots;
use super::{Delivery, DownloadState, InstallHandoff, InstallTrigger, Notice};
use dodged_core::VerifiedPack;
use dodged_ipc::{Event, Request};
use dodged_net::{managed_pack_root, sealed_object_path, ObjectId};
use dodged_sdk_proto::ids::GameKey;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

impl Delivery {
    /// §5: once every missing pack of the release is downloaded, main
    /// verifies and moves them into the library off the monitor thread.
    pub(super) fn install_when_ready(&self, event: &Event) {
        let Some(handoff) = self.reserve_handoff(event) else {
            return;
        };
        let game = handoff.game;
        let state = self.clone();
        thread::spawn(move || {
            let result = managed_pack_root()
                .map_err(|e| format!("{e:#}"))
                .and_then(|root| state.install_release_handoff(handoff, &root, || Ok(())));
            if state.finish_handoff(handoff, &result) && result.is_ok() {
                state.tell(Notice::MayPrepare(game));
            }
        });
    }

    pub(super) fn reserve_handoff(&self, event: &Event) -> Option<InstallHandoff> {
        let Event::DownloadComplete { request_id, .. } = event else {
            return None;
        };
        let Ok(_serial) = self.installing.lock() else {
            return None;
        };
        let (game, completed) = self.network.lock().ok().and_then(|network| {
            let trigger = network.downloads.get(request_id)?;
            if trigger.state != DownloadState::Completed {
                return None;
            }
            let game = trigger.game?;
            // Avoid N full filesystem scans for a release of N small objects.
            // All network reservations exist before their events are consumed.
            if network.downloads.values().any(|d| {
                d.game == Some(game) && (d.installing || d.state == DownloadState::Downloading)
            }) {
                return None;
            }
            let completed = network
                .downloads
                .values()
                .filter(|download| download.game == Some(game))
                .filter(|download| download.state == DownloadState::Completed)
                .map(|download| download.hash.clone())
                .collect::<std::collections::HashSet<_>>();
            Some((game, completed))
        })?;
        let (manifest, missing) = self
            .with_library(|library| {
                Ok((
                    library.chain(game).map(|c| c.manifest),
                    library.missing_packs(game),
                ))
            })
            .unwrap_or_default();
        if missing.is_empty() {
            if let Ok(mut network) = self.network.lock() {
                network.release_install_receipts(game);
            }
            return None;
        }
        if !missing
            .iter()
            .all(|(hash, _)| completed.contains(&hex::encode(hash)))
        {
            return None;
        }
        let manifest = manifest?;
        let handoff = {
            let Ok(mut network) = self.network.lock() else {
                return None;
            };
            let removal = network.removals.get(&game).copied().unwrap_or_default();
            let trigger = network
                .downloads
                .get_mut(request_id)
                .filter(|d| d.state == DownloadState::Completed)?;
            trigger.installing = true;
            InstallHandoff {
                game,
                manifest,
                removal,
                request_id: Some(*request_id),
            }
        };
        // The preparation that follows this handoff is intended once.
        let intended = self.install_due(game, manifest, InstallTrigger::Downloaded);
        if intended.is_err() {
            if let Ok(mut network) = self.network.lock() {
                if let Some(trigger) = network.downloads.get_mut(request_id) {
                    trigger.installing = false;
                }
            }
            return None;
        }
        drop(_serial);
        Some(handoff)
    }

    #[cfg(test)]
    pub(super) fn install_release(&self, game: GameKey, cache_root: &Path) -> Result<(), String> {
        let manifest = self.with_library(|library| {
            library
                .chain(game)
                .map(|release| release.manifest)
                .ok_or_else(|| anyhow::anyhow!("game removed"))
        })?;
        let removal = super::lock(&self.network)
            .removals
            .get(&game)
            .copied()
            .unwrap_or_default();
        let handoff = InstallHandoff {
            game,
            manifest,
            removal,
            request_id: None,
        };
        let result = self.install_release_handoff(handoff, cache_root, || Ok(()));
        self.finish_handoff(handoff, &result);
        result
    }

    fn handoff_current(&self, handoff: InstallHandoff) -> Result<(), String> {
        let network = super::lock(&self.network);
        if network
            .removals
            .get(&handoff.game)
            .copied()
            .unwrap_or_default()
            != handoff.removal
            || handoff.request_id.is_some_and(|id| {
                !network.downloads.get(&id).is_some_and(|d| {
                    d.game == Some(handoff.game)
                        && d.installing
                        && d.state == DownloadState::Completed
                })
            })
        {
            return Err("Установка отменена".to_owned());
        }
        drop(network);
        self.with_library(|library| {
            anyhow::ensure!(
                library
                    .chain(handoff.game)
                    .is_some_and(|r| r.manifest == handoff.manifest),
                "Релиз изменился или игра удалена"
            );
            Ok(())
        })
    }

    pub(super) fn install_release_handoff(
        &self,
        handoff: InstallHandoff,
        cache_root: &Path,
        mut checkpoint: impl FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        let _worker = loop {
            self.handoff_current(handoff)?;
            match self.handoffs.try_lock() {
                Ok(worker) => break worker,
                Err(std::sync::TryLockError::WouldBlock) => {
                    thread::sleep(Duration::from_millis(25))
                }
                // As `super::lock`: a panic under the lock does not close it.
                Err(std::sync::TryLockError::Poisoned(worker)) => break worker.into_inner(),
            }
        };
        let game = handoff.game;
        self.handoff_current(handoff)?;
        // A release this launcher published: its packs stay shared after
        // its game is removed or updated.
        let published = super::lock(&self.releases).published(game);
        self.with_library(|library| {
            let own = library.chain(game).filter(|r| published.contains(&r.manifest));
            let packs: Vec<_> = own.iter().flat_map(|r| &r.packs).map(|(h, _)| *h).collect();
            library.keep(&packs)
        })?;
        // Each library's store: its cache (`cache_root` is the default
        // one's) and its packs; a pack moves within its disk.
        let (missing, stores) = self.with_library(|library| {
            let paths = library.paths();
            let default = (cache_root.to_path_buf(), paths.library_packs());
            let added = (paths.libraries.iter()).map(|root| (paths.downloads_of(root), paths.packs_of(root)));
            let stores = std::iter::once(default).chain(added).collect::<Vec<_>>();
            Ok((library.missing_packs(game), stores))
        })?;
        let moving_hashes: Vec<_> = missing.iter().map(|(hash, _)| *hash).collect();
        let mut begun = false;
        let loop_result: Result<(), String> = (|| {
            for (hash, size) in missing {
                let id = ObjectId::from_bytes(hash);
                let sealed = |(cache, _): &&(PathBuf, PathBuf)| sealed_object_path(cache, id).is_file();
                let (cache, packs) = stores.iter().find(sealed).unwrap_or(&stores[0]);
                let source = sealed_object_path(cache, id);
                let verified = VerifiedPack::open(&source, &hash, size, |_| {
                    checkpoint().map_err(anyhow::Error::msg)?;
                    self.handoff_current(handoff).map_err(anyhow::Error::msg)
                })
                .map_err(|error| format!("установка: {error:#}"));
                let _serial = self.serial()?;
                self.handoff_current(handoff)?;
                let verified = verified.inspect_err(|reason| {
                    let _ = self.invalidate_game_operation(game);
                    // The role rechecks its copy; the next download repairs it.
                    let _ = self.send_request(Request::Validate { hash });
                    self.fail_downloads(&hash, reason);
                })?;
                if !begun {
                    self.with_library(|library| library.begin_moves(&moving_hashes))?;
                    begun = true;
                }
                let destination = packs.join(format!("{}.pack", hex::encode(hash)));
                verified
                    .commit(&destination)
                    .map_err(|error| format!("установка: {error:#}"))?;
                let _ = dodged_roles::sandbox::inherit_parent_acl(&destination);
                // The role now serves the pack from the library, read-only.
                let _ = self.send_request(Request::InstallCommitted { hash });
            }
            let _serial = self.serial()?;
            self.handoff_current(handoff)?;
            self.switch_release(game)?;
            Ok(())
        })();
        if let Err(error) = loop_result {
            if begun {
                let _ = self.with_library(|library| library.finish_moves(&moving_hashes));
            }
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn finish_handoff(
        &self,
        handoff: InstallHandoff,
        result: &Result<(), String>,
    ) -> bool {
        let Ok(_serial) = self.installing.lock() else {
            return false;
        };
        let current = self.handoff_current(handoff).is_ok();
        let mark_pending = current
            && result.is_ok()
            && self
                .with_library(|library| {
                    Ok(library
                        .chain(handoff.game)
                        .is_some_and(|chain| !chain.installed))
                })
                .unwrap_or(false);
        if mark_pending {
            self.mark_install_pending(handoff.game, handoff.manifest);
        }
        if current {
            if let Err(reason) = result {
                let _ = self.invalidate_game_operation(handoff.game);
                // A completed transfer can still fail to install. Surface disk
                // and journal errors through the existing download retry UI.
                if let Ok(mut network) = self.network.lock() {
                    for download in network.downloads.values_mut().filter(|d| {
                        d.game == Some(handoff.game) && d.state == DownloadState::Completed
                    }) {
                        download.state = DownloadState::Failed;
                        download.error = Some(reason.clone());
                    }
                }
            }
        }
        if let Ok(mut network) = self.network.lock() {
            let owns_receipts = handoff
                .request_id
                .and_then(|id| network.downloads.get_mut(&id))
                .is_some_and(|trigger| {
                    let owns = trigger.installing && trigger.game == Some(handoff.game);
                    trigger.installing = false;
                    owns
                });
            if owns_receipts || (handoff.request_id.is_none() && current) {
                network.release_install_receipts(handoff.game);
            }
        }
        self.state_epoch.fetch_add(1, std::sync::atomic::Ordering::Release);
        current
    }

    /// Removes a network game and cancels its downloads; packs shared with
    /// another game stay.
    pub(super) fn uninstall(&self, game: GameKey) -> Result<(), String> {
        let _serial = self.serial()?;
        self.ensure_game_stopped(game)?;
        let dependents = self.with_library(|library| {
            let dirs = library.paths().pack_dirs();
            let mut found = Vec::new();
            for (&other_key, release) in library.releases().iter().chain(library.updates().iter()) {
                if other_key == game || found.contains(&other_key) {
                    continue;
                }
                if let Ok((manifest, _)) = dodged_core::game::read_manifest(&dirs, &release.manifest)
                {
                    if manifest.uses().contains(&game.0) {
                        found.push(other_key);
                    }
                }
            }
            Ok(found)
        })?;
        if !dependents.is_empty() {
            let ids: Vec<String> = dependents
                .iter()
                .map(|k| format!("{}…", hex::encode(&k.0[..4])))
                .collect();
            return Err(format!(
                "Нельзя удалить пакет файлов, пока его используют установленные игры ({}). Сначала удалите их.",
                ids.join(", ")
            ));
        }
        super::lock(&self.auto_seed).remove(&game);
        self.invalidate_game_operation(game)?;
        *self
            .network
            .lock()
            .map_err(|_| "sharing network state poisoned")?
            .removals
            .entry(game)
            .or_default() += 1;
        self.cancel_release_downloads(game)?;
        let roots = self.with_library(|library| Ok(release_roots(library, game)))?;
        for hash in self.with_library(|library| library.remove_release(game))? {
            let _ = self.send_request(Request::RemoveObject { hash });
        }
        for root in roots {
            self.unannounce(root);
        }
        // What this launcher published is shared on from the kept packs.
        if let Ok(store) = managed_pack_root() {
            self.announce_seeded(&store);
        }
        if let Ok(mut book) = self.releases.lock() {
            if let Err(error) = book.forget(game) {
                eprintln!("release choices: {error:#}");
            }
        }
        self.cleanup_local_games()?;
        self.tell(Notice::Removed(game));
        Ok(())
    }
}
