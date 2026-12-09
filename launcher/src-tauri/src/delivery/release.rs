//! Following a release (§7.3): the current release of a game is read from
//! TON, its chain goes root → descriptors → packs, and a downloaded candidate
//! is switched to by one journal write — only when the gate allows it.
//!
//! A chain is started only by a click (owner's decision 11.11, policy §2):
//! [`Delivery::download_release`] is «Скачать» and its retry,
//! [`Delivery::update_release`] is «Обновить». Without a click the record is
//! only read ([`Delivery::check_release`]) and what the player started goes
//! on ([`Delivery::continue_started`]): a newer release of an installed game
//! is offered, never fetched.

use super::downloads::release_roots;
use super::{Delivery, DownloadState, NetworkSnapshot, Notice};
use crate::releases::{self, Gate, Read};
use anyhow::Context;
use dodged_core::{PackLibrary, Paths};
use dodged_ipc::{Event, ObjectHash, ObjectSize, Request};
use dodged_net::{
    available_space, managed_pack_root, object_bytes_on_disk, sealed_object_path, ObjectId,
    FREE_SPACE_RESERVE,
};
use dodged_sdk_proto::ids::GameKey;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

impl Delivery {
    /// §7.3, steps 2–3: a finished root is checked against `manifestHash`
    /// before parsing; then its `content.json` and declaration are fetched
    /// the same way, and only then the packs are queued. Returns the failure
    /// to record for the finished request.
    pub(super) fn continue_release(&self, event: &Event) -> Option<Event> {
        let Event::DownloadComplete {
            request_id, hash, ..
        } = event
        else {
            return None;
        };
        let _serial = self.installing.lock().ok()?;
        let (game, manifest_hash) = self.network.lock().ok()?.manifests.remove(request_id)?;
        let result = self
            .with_library(|library| {
                // TON changed during the download or the update rolled back:
                // a manifest the chain does not wait for is dropped.
                if library.chain(game).map(|chain| chain.manifest) != Some(manifest_hash) {
                    return Ok(None);
                }
                let game_key = library
                    .identity(game)
                    .context("Не установлена идентичность игры")?
                    .game_key()?;
                let dirs = library.paths().object_dirs();
                let plan =
                    release_plan(&dirs, &manifest_hash, &game_key).map_err(anyhow::Error::msg)?;
                if let ReleasePlan::Objects(objects) = plan {
                    library.set_packs(game, objects)?;
                    return Ok(Some(ReleasePlan::Objects(library.missing_packs(game))));
                }
                Ok(Some(plan))
            })
            .and_then(|plan| match plan {
                None => Ok(()),
                Some(ReleasePlan::Descriptors(missing)) => {
                    if self.manifest_requires_seeding(&manifest_hash) {
                        let auto = super::lock(&self.auto_seed).contains(&game);
                        self.check_seeding_gate(auto)?;
                    }
                    missing.into_iter().try_for_each(|(hash, size)| {
                        self.queue_descriptor(game, manifest_hash, hash, size)
                    })
                }
                Some(ReleasePlan::Objects(missing)) if missing.is_empty() => {
                    self.switch_release(game)
                }
                Some(ReleasePlan::Objects(missing)) => {
                    if self.manifest_requires_seeding(&manifest_hash) {
                        let auto = super::lock(&self.auto_seed).contains(&game);
                        self.check_seeding_gate(auto)?;
                    }
                    self.ensure_release_space(game)?;
                    missing.into_iter().try_for_each(|(hash, size)| {
                        self.queue_download(Some(game), hash, ObjectSize::Exact(size))
                    })
                }
            });
        drop(_serial);
        if result.is_ok() {
            self.tell(Notice::MayPrepare(game));
        }
        result.err().map(|reason| Event::DownloadFailed {
            request_id: *request_id,
            hash: *hash,
            reason,
        })
    }

    /// Opens the install journal and resumes the release chains and updates
    /// the player started, then reads TON: a newer release of an installed
    /// game is offered on its page and downloads nothing.
    pub fn resume(&self, paths: &Paths) -> Result<(), String> {
        self.open_library(paths)?;
        {
            let _serial = self.serial()?;
            if let Err(error) = self.cleanup_local_games() {
                eprintln!("local game cleanup: {error}");
            }
            let games = self.with_library(|library| {
                Ok(library.releases().keys().copied().collect::<Vec<_>>())
            })?;
            for id in games {
                self.prune_local_game(id);
            }
        }
        // A transient initial journal error may have recovered here. Start
        // public sharing only after that succeeds, before any TON reads.
        if self.requested.load(Ordering::Acquire) {
            self.start_saved_sharing();
        }
        let games = self
            .with_library(|library| Ok(library.releases().keys().copied().collect::<Vec<_>>()))?;
        // What the player cancelled waits for «Скачать». One game that cannot
        // go on (no room, say) stops neither the others nor the watch below.
        let cancelled = self.with_library(|library| {
            Ok(games.iter().copied().filter(|&game| library.is_cancelled(game)).collect::<Vec<_>>())
        })?;
        for &game in games.iter().filter(|game| !cancelled.contains(game)) {
            if let Err(error) = self.queue_release(game) {
                eprintln!("resume {game}: {error}");
            }
        }
        // TON is the source of truth; an offline read only skips the check.
        let mut missed: Vec<GameKey> = crate::ton_reads::in_background(|| {
            games
                .iter()
                .copied()
                .filter(|&game| !self.recheck_release(game, crate::ton_reads::release_record))
                .collect()
        });
        // Policy §2: a started release is enabled once a fresh read allows
        // it, a newer one is offered and alarms reach the installer while
        // the launcher runs. Only missed records retry early (with backoff
        // 60 -> 120 -> 240 -> 300 s); healthy records wait the full 10-min
        // WATCH interval.
        let watch = self.clone();
        thread::Builder::new()
            .name("dodged-release-watch".into())
            .spawn(move || {
                let mut next_full = Instant::now() + releases::WATCH + crate::work::jitter(30);
                let mut retry_strikes: u32 = 0;
                loop {
                    let now = Instant::now();
                    let backoff = retry_backoff(retry_strikes);
                    if missed.is_empty() || now + backoff >= next_full {
                        let wait = next_full.saturating_duration_since(now);
                        if !wait.is_zero() {
                            thread::sleep(wait);
                        }
                        let prev_missed = missed.len();
                        missed = crate::ton_reads::in_background(|| {
                            watch.watch_releases_step(None, crate::ton_reads::release_record)
                        });
                        if missed.is_empty() || missed.len() < prev_missed {
                            retry_strikes = 0;
                        }
                        next_full = Instant::now() + releases::WATCH + crate::work::jitter(30);
                    } else {
                        thread::sleep(backoff);
                        let filter: HashSet<GameKey> = missed.iter().copied().collect();
                        missed = crate::ton_reads::in_background(|| {
                            watch.watch_releases_step(
                                Some(&filter),
                                crate::ton_reads::release_record,
                            )
                        });
                        retry_strikes = if missed.is_empty() {
                            0
                        } else {
                            retry_strikes.saturating_add(1)
                        };
                    }
                }
            })
            .map_err(|error| format!("start release watch: {error}"))?;
        Ok(())
    }

    /// Reads the record of a library game and keeps the read: its page
    /// offers a newer release from it, and the gate counts from it.
    /// Nothing is downloaded and the library does not change. A game that is
    /// not in the library is not read.
    pub(crate) fn check_release(
        &self,
        game: GameKey,
        read_release: impl FnOnce(GameKey) -> anyhow::Result<Read>,
    ) -> Result<(), String> {
        if !self.with_library(|library| Ok(library.releases().contains_key(&game)))? {
            return Ok(());
        }
        let removal = self.game_removal(game)?;
        let read =
            read_release(game).map_err(|error| format!("релиз игры {game} в TON: {error:#}"))?;
        if self.game_removal(game)? != removal {
            return Ok(());
        }
        self.note_release(game, read)
    }

    /// What the player started goes on by the last fresh read of the record;
    /// no release of an installed game is started here.
    /// - An update TON no longer names is dropped: it would never be enabled,
    ///   and the release TON names now is offered instead. A read older than
    ///   the update (a lagging liteserver) drops nothing.
    /// - A first download that TON replaced before anything of the game was
    ///   installed moves to the current release, downloaded or not: the
    ///   replaced one would never be enabled, and its seeders move on.
    /// - Otherwise the missing objects of an installed or fully downloaded
    ///   chain are queued, and a chain with nothing missing is switched to
    ///   when the gate allows.
    pub(super) fn continue_started(&self, game: GameKey) -> Result<(), String> {
        let read = super::lock(&self.releases).read(game).cloned();
        let _serial = self.serial()?;
        // A download the player cancelled is not started again by itself.
        let (cancelled, complete) = self.with_library(|library| {
            let complete = library.releases().get(&game).is_some_and(|release| {
                release.installed
                    || (!release.packs.is_empty() && library.missing_packs(game).is_empty())
            });
            Ok((library.is_cancelled(game), complete))
        })?;
        if cancelled {
            return Ok(());
        }
        let current = read.and_then(|read| Some((release_manifest(game, &read).ok()?, read)));
        if let Some(((current, release_id), read)) = current {
            let (superseded, replaced_first) = self.with_library(|library| {
                let update = library.updates().get(&game);
                let superseded = update.is_some_and(|update| {
                    update.manifest != current && update.release_id < release_id
                });
                let replaced_first = library.releases().get(&game).is_some_and(|release| {
                    update.is_none()
                        && !release.installed
                        && release.manifest != current
                        && release.release_id <= release_id
                });
                Ok((superseded, replaced_first))
            })?;
            if superseded {
                return self.drop_update_locked(game);
            }
            if replaced_first {
                return self.start_locked(game, &read, Click::Download);
            }
        }
        if !complete {
            return Ok(());
        }
        self.queue_release_locked(game)
    }

    /// «Скачать» and its retry (§7.3): the first download of the game's
    /// current release in TON, or what is left of a download that was
    /// started. It never starts an update of an installed game.
    pub(crate) fn download_release(
        &self,
        game: GameKey,
        read_release: impl FnOnce(GameKey) -> anyhow::Result<Read>,
    ) -> Result<(), String> {
        super::lock(&self.auto_seed).insert(game);
        let result = self.click(game, Click::Download, read_release);
        if result.is_err() {
            super::lock(&self.auto_seed).remove(&game);
        }
        result
    }

    /// «Обновить»: the installed game downloads the current release in TON
    /// and switches to it.
    pub(crate) fn update_release(
        &self,
        game: GameKey,
        read_release: impl FnOnce(GameKey) -> anyhow::Result<Read>,
    ) -> Result<(), String> {
        super::lock(&self.auto_seed).insert(game);
        let result = self.click(game, Click::Update, read_release);
        if result.is_err() {
            super::lock(&self.auto_seed).remove(&game);
        }
        result
    }

    /// A click reads TON and starts the chain of the current release. A game
    /// removed while TON was read is not created again.
    pub(super) fn click(
        &self,
        game: GameKey,
        click: Click,
        read_release: impl FnOnce(GameKey) -> anyhow::Result<Read>,
    ) -> Result<(), String> {
        let removal = self.game_removal(game)?;
        let read =
            read_release(game).map_err(|error| format!("релиз игры {game} в TON: {error:#}"))?;
        release_manifest(game, &read)?;
        self.note_release(game, read.clone())?;
        let _serial = self.serial()?;
        if self.game_removal(game)? != removal {
            return Ok(());
        }
        self.start_locked(game, &read, click)
    }

    /// The chain of the current release of `read` is put into the journal
    /// and queued: a first download, an update of an installed game, or the
    /// rollback of an unfinished one. Called with [`Self::serial`] held and
    /// `read` noted.
    fn start_locked(&self, game: GameKey, read: &Read, click: Click) -> Result<(), String> {
        let (manifest, release_id) = release_manifest(game, read)?;
        let (installed, known) = self.with_library(|library| {
            let installed = library.releases().get(&game).filter(|r| r.installed);
            Ok((installed.map(|r| r.manifest), library.chain(game).is_some()))
        })?;
        let update = installed.is_some_and(|installed| installed != manifest);
        if update && click == Click::Download {
            return self.queue_release_locked(game);
        }
        // Protocol §3.7 and policy §2: a frozen record starts no new
        // download; a chain already there stays held.
        if let stop @ Gate::Frozen = self.release_gate(game, &manifest) {
            return if known && click == Click::Download {
                Ok(())
            } else {
                Err(stop.message())
            };
        }
        if self.manifest_requires_seeding(&manifest) {
            let auto = super::lock(&self.auto_seed).contains(&game);
            self.check_seeding_gate(auto)?;
        }
        self.with_library(|library| library.set_cancelled(game, false))?;
        let metadata = self.catalog_metadata(game);
        let (installed, changed, dropped) = self.with_library(|library| {
            let previous = library.chain(game).map(|c| c.manifest);
            library.bind_identity(game, crate::ton_reads::game_identity(game))?;
            // A new install goes to the library of «Ставить новые игры в».
            if previous.is_none() {
                let root = install_library(library.paths());
                let title = metadata.as_ref().map_or("", |metadata| metadata.title.as_str());
                library
                    .assign_folder(game, &root, title, read.game_id)
                    .with_context(|| format!("Папка библиотеки недоступна: {}", root.display()))?;
            }
            let installed = library.start_release(game, manifest, release_id)?;
            // A chain replaced before it was installed is not announced.
            let kept = release_roots(library, game);
            let dropped = previous.filter(|previous| !kept.contains(previous));
            Ok((installed, previous != Some(manifest), dropped))
        })?;
        if changed {
            self.invalidate_game_operation(game)?;
            self.cancel_release_downloads(game)?;
        }
        if let Some(root) = dropped {
            self.unannounce(root);
        }
        // Display hints must never interrupt a committed release transition.
        if let Some(metadata) = metadata.clone() {
            if let Err(error) = self.with_library(|library| library.remember_game(game, metadata)) {
                eprintln!("library catalogue metadata: {error}");
            }
        }
        if installed {
            // A rolled-back update leaves packs nothing references.
            self.switch_release(game)
        } else {
            self.queue_release_locked(game)
        }
    }

    /// The update of `game` that was started is forgotten — the player
    /// cancelled it, or TON names another release: its downloads stop and
    /// the packs only it used leave the library. The installed release
    /// stays as it was. Called with [`Self::serial`] held.
    pub(super) fn drop_update_locked(&self, game: GameKey) -> Result<(), String> {
        let (root, removed) = self.with_library(|library| {
            let root = library.updates().get(&game).map(|update| update.manifest);
            Ok((root, library.drop_update(game)?))
        })?;
        let Some(root) = root else {
            return Ok(());
        };
        self.invalidate_game_operation(game)?;
        self.cancel_release_downloads(game)?;
        for hash in removed {
            let _ = self.send_request(Request::RemoveObject { hash });
        }
        self.unannounce(root);
        self.prune_local_game(game);
        Ok(())
    }

    /// Queues what the game's chain still needs: the manifest or the packs
    /// missing from the library. With nothing missing, a downloaded update is
    /// switched to. A chain that is downloading already is left alone.
    pub(super) fn queue_release(&self, game: GameKey) -> Result<(), String> {
        let _serial = self.serial()?;
        self.queue_release_locked(game)
    }

    fn queue_release_locked(&self, game: GameKey) -> Result<(), String> {
        let pending = self.pending_downloads(game)?;
        if pending.is_empty() {
            return self.switch_release(game);
        }
        let chain_manifest =
            self.with_library(|library| Ok(library.chain(game).map(|c| c.manifest)))?;
        if chain_manifest.is_some_and(|manifest| self.manifest_requires_seeding(&manifest)) {
            let auto = super::lock(&self.auto_seed).contains(&game);
            self.check_seeding_gate(auto)?;
        }
        self.ensure_release_space(game)?;
        self.start_role()?;
        let Some(reserved) = self.reserve_release(game, pending)? else {
            return Ok(());
        };
        let sent = reserved
            .into_iter()
            .map(|(request_id, hash, size)| self.send_download(request_id, Some(game), hash, size));
        sent.collect::<Vec<_>>().into_iter().collect()
    }

    /// One atomic journal write switches the game to its downloaded update;
    /// packs that no game uses any more leave the library and the role.
    pub(super) fn switch_release(&self, game: GameKey) -> Result<(), String> {
        // Policy §2: a candidate (an update, or a first install) is enabled
        // only when the gate allows it; the rest of the step still runs.
        let candidate = self.with_library(|library| Ok(candidate(library, game)))?;
        let allowed =
            candidate.is_none_or(|manifest| self.release_gate(game, &manifest) == Gate::Enable);
        let (removed, installed, replaced) = self.with_library(|library| {
            let before = library.releases().get(&game).map(|r| r.manifest);
            let removed = if allowed {
                library.commit_update(game)?
            } else {
                library.prune()?
            };
            let current = library.chain(game).map(|r| r.manifest);
            let installed = library.chain(game).filter(|r| r.installed);
            let replaced = before.filter(|before| current != Some(*before));
            Ok((removed, installed.map(|r| r.manifest), replaced))
        })?;
            self.state_epoch.fetch_add(1, std::sync::atomic::Ordering::Release);
            // Compact pure-Raw packs of the now-active installed release onto its
        // materialized files ONLY AFTER `commit_update` succeeded (so a gate
        // hold or dropped update never rewrites active v1's `.slices` into v2),
        // and BEFORE `prune_local_game` deletes the replaced v1 generation.
        if let Some(root) = installed {
            if let Ok(compacted) =
                self.with_library(|library| library.compact_raw_packs(game, &root))
            {
                if !compacted.is_empty() {
                    self.commit_slices_written(&compacted);
                    let _ = self.with_library(|library| {
                        library.drop_compacted_packs(&compacted);
                        Ok(())
                    });
                }
            }
        }
        for hash in removed {
            let _ = self.send_request(Request::RemoveObject { hash });
        }
        // Policy §5: the public node announces the installed release, not
        // the one it replaced.
        if let Some(root) = replaced {
            self.unannounce(root);
            // A release this launcher published is shared on from its kept packs.
            if let Ok(store) = managed_pack_root() {
                self.announce_seeded(&store);
            }
        }
        if let Some(root) = installed {
            self.announce(root);
        }
        let installed = installed.is_some();
        self.prune_local_game(game);
        if installed {
            super::lock(&self.auto_seed).remove(&game);
            // A retry may only need the journal commit/cleanup, without a
            // new DownloadComplete event to replace the previous error.
            if let Ok(mut network) = self.network.lock() {
                let NetworkSnapshot {
                    downloads,
                    manifests,
                    ..
                } = &mut *network;
                downloads.retain(|_, d| d.game != Some(game) || d.state != DownloadState::Failed);
                manifests.retain(|id, _| downloads.contains_key(id));
            }
        }
        Ok(())
    }

    /// Checks, before a pack of the game's chain is requested, that the disk
    /// of its library has room for the whole release ([`release_space`]).
    /// Nothing to check while the packs are not known yet or none is missing.
    fn ensure_release_space(&self, game: GameKey) -> Result<(), String> {
        let (missing, files, library) = self.with_library(|library| {
            let root = library.game_library(game);
            let cache = library.paths().downloads_of(&root);
            // A pack the cache holds already (preallocated or complete)
            // has its space; include `.obao` tree overhead (~size/256) for
            // missing packs.
            let missing = library.missing_packs(game).into_iter().map(|(hash, size)| {
                let on_disk = object_bytes_on_disk(&cache, ObjectId::from_bytes(hash));
                let obao = if on_disk == 0 {
                    size.div_ceil(16 * 1024).saturating_mul(64)
                } else {
                    0
                };
                size.saturating_sub(on_disk).saturating_add(obao)
            });
            let missing = missing.fold(0u64, u64::saturating_add);
            let files = match library.chain(game) {
                Some(chain) if missing > 0 => {
                    let dirs = library.paths().object_dirs();
                    // Only pure-Raw packs that will actually be stream-deleted
                    // as `.pack` files (not pinned, not kept, not already
                    // `.slices`) save space during materialization.
                    let packs = chain.packs.iter().map(|pack| pack.1);
                    release_file_info(&dirs, &chain.manifest)
                        .map(|(total, package)| {
                            let releasable: std::collections::BTreeSet<ObjectHash> = library
                                .releasable_raw_packs_of(game, &chain.manifest, &package.content)
                                .into_iter()
                                .filter(|hash| !library.paths().slices_file(hash).is_file())
                                .collect();
                            release_extra_space_of(total, &package.content, &releasable)
                        })
                        .unwrap_or_else(|| packs.fold(0, u64::saturating_add))
                }
                _ => 0,
            };
            Ok((missing, files, root))
        })?;
        if missing == 0 {
            return Ok(());
        }
        let available = available_space(&library).map_err(|error| {
            format!(
                "Не удалось узнать свободное место в папке библиотеки {}: {error}",
                library.display()
            )
        })?;
        release_space(missing, files, available)
            .map_err(|error| format!("{error}. Папка библиотеки: {}", library.display()))
    }

    /// What the game's unfinished chain (release or update) still needs:
    /// its manifest, else the packs missing from the library.
    pub(super) fn pending_downloads(
        &self,
        game: GameKey,
    ) -> Result<Vec<(ObjectHash, ObjectSize)>, String> {
        self.with_library(|library| {
            let pending = match library.chain(game) {
                Some(chain) if chain.installed => Vec::new(),
                Some(chain) if chain.packs.is_empty() => {
                    let size = ObjectSize::Bounded(dodged_package::MAX_MANIFEST_BYTES);
                    vec![(chain.manifest, size)]
                }
                Some(_) => library
                    .missing_packs(game)
                    .into_iter()
                    .map(|(hash, size)| (hash, ObjectSize::Exact(size)))
                    .collect(),
                None => Vec::new(),
            };
            Ok(pending)
        })
    }
}

/// The bytes of the files of the release `manifest` found in `dirs`: what
/// its install lays out, and what its preparation makes from the originals.
/// Packs hold the files compressed (`blocks/1`), so their sizes do not say it.
#[cfg(test)]
pub(super) fn release_files(dirs: &[PathBuf], manifest: &ObjectHash) -> Option<u64> {
    let (total, _) = release_file_info(dirs, manifest)?;
    Some(total)
}

fn release_file_info(dirs: &[PathBuf], manifest: &ObjectHash) -> Option<(u64, dodged_package::Package)> {
    let package = dodged_core::game::read_package(dirs, manifest).ok()?;
    let declaration = dodged_core::game::declaration_in(dirs, &package).ok()?;
    let outputs = declaration.iter().flat_map(|declaration| &declaration.outputs);
    let total = package
        .files()
        .iter()
        .chain(outputs)
        .map(|file| file.size)
        .fold(0u64, u64::saturating_add);
    Some((total, package))
}

/// Extra bytes needed beyond the downloaded packs during installation:
/// compressed, shared, or already-`.slices` packs keep full target file space,
/// while unique pure-Raw packs in `releasable` are stream-deleted as they
/// materialize (requiring at most one single releasable pack of headroom).
#[cfg(test)]
pub(super) fn release_extra_space(
    dirs: &[PathBuf],
    manifest: &ObjectHash,
    releasable: &std::collections::BTreeSet<ObjectHash>,
) -> Option<u64> {
    let (total, package) = release_file_info(dirs, manifest)?;
    Some(release_extra_space_of(total, &package.content, releasable))
}

fn release_extra_space_of(
    total: u64,
    content: &dodged_package::Content,
    releasable: &std::collections::BTreeSet<ObjectHash>,
) -> u64 {
    let mut seen = std::collections::BTreeSet::new();
    let mut saved_stream = 0u64;
    let mut max_stream = 0u64;
    for (idx, pack) in content.packs.iter().enumerate() {
        if releasable.contains(&pack.blake3)
            && seen.insert(pack.blake3)
            && content.raw_pack_slices(idx).is_some()
        {
            saved_stream = saved_stream.saturating_add(pack.size);
            max_stream = max_stream.max(pack.size);
        }
    }
    total.saturating_sub(saved_stream).saturating_add(max_stream)
}

/// Room for a whole release before its first pack is requested: the bytes of
/// its packs still to download (`missing`), the bytes of its `files`, which
/// the install lays out beside the packs, and the reserve of the download
/// cache. Without it the shortage shows only after hours of download.
pub(super) fn release_space(missing: u64, files: u64, available: u64) -> Result<(), String> {
    let needed = missing
        .saturating_add(files)
        .saturating_add(FREE_SPACE_RESERVE);
    if available >= needed {
        return Ok(());
    }
    let gib = |bytes: u64| bytes as f64 / (1u64 << 30) as f64;
    Err(format!(
        "Недостаточно места на диске: игре нужно {:.1} ГБ (загрузка и установка), свободно {:.1} ГБ",
        gib(needed),
        gib(available)
    ))
}

/// The library new games go to: «Ставить новые игры в» of the settings
/// while it is one of the libraries, else the default one.
pub(super) fn install_library(paths: &Paths) -> PathBuf {
    let saved = dodged_core::PreferencesService::new(&paths.app_data)
        .and_then(|preferences| preferences.status());
    let chosen = saved.ok().and_then(|saved| saved.install_library);
    chosen
        .filter(|chosen| {
            paths
                .libraries
                .iter()
                .any(|lib| dodged_core::libraries::same_folder(lib, chosen))
        })
        .unwrap_or_else(|| paths.library.clone())
}

/// What the player pressed to start a release chain.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Click {
    /// «Скачать» and its retry: never an update of an installed game.
    Download,
    /// «Обновить».
    Update,
}

/// Release chain step 1 (§7.3): `manifestHash` and `releaseId` of the game's
/// current release in a proven record read (`ton_reads::release_record` or a
/// test source).
pub(super) fn release_manifest(game: GameKey, read: &Read) -> Result<(ObjectHash, u32), String> {
    read.record
        .current
        .as_ref()
        .context("нет опубликованного релиза")
        .and_then(|release| Ok((release.manifest_root()?, release.release_id)))
        .map_err(|error| format!("релиз игры {game} в TON: {error:#}"))
}

/// The release of `game` waiting to be enabled: an update, or a first
/// install not finished yet.
pub(super) fn candidate(library: &PackLibrary, game: GameKey) -> Option<ObjectHash> {
    let installed = library.releases().get(&game).filter(|r| r.installed);
    library
        .chain(game)
        .filter(|chain| installed.is_none_or(|active| active.manifest != chain.manifest))
        .map(|chain| chain.manifest)
}

/// What a release needs after its root (§4).
#[derive(Debug, Eq, PartialEq)]
pub(super) enum ReleasePlan {
    /// `content.json` and the declaration, before the packs are known.
    Descriptors(Vec<(ObjectHash, u64)>),
    /// Every object of the release, the root included.
    Objects(Vec<(ObjectHash, u64)>),
}

/// The plan of a root found in `dirs` (the library, then the download
/// cache). The root must name the record it was read for.
pub(super) fn release_plan(
    dirs: &[PathBuf],
    manifest_hash: &ObjectHash,
    game_key: &dodged_package::Hash,
) -> Result<ReleasePlan, String> {
    (|| -> anyhow::Result<ReleasePlan> {
        let (manifest, size) = dodged_core::game::read_manifest(dirs, manifest_hash)?;
        manifest.check_record(game_key)?;
        let game = manifest.game().context("not a game manifest")?;
        let missing: Vec<_> = std::iter::once(game.content)
            .chain(game.original_assets)
            .filter(|object| {
                !dirs.iter().any(|dir| {
                    sealed_object_path(dir, ObjectId::from_bytes(object.blake3)).is_file()
                })
            })
            .map(|object| (object.blake3, object.size))
            .collect();
        if !missing.is_empty() {
            return Ok(ReleasePlan::Descriptors(missing));
        }
        let package = dodged_core::game::read_package(dirs, manifest_hash)?;
        // A declaration that does not read refuses the release before its
        // packs, not after them.
        dodged_core::game::declaration_in(dirs, &package).context("original-assets.json")?;
        let mut objects: Vec<_> = package
            .objects()
            .into_iter()
            .map(|object| (object.blake3, object.size))
            .collect();
        // Keep the exact hash-bound root across restarts/offline use; CAS
        // reference counting and sharing already own its life.
        objects.push((*manifest_hash, size));
        Ok(ReleasePlan::Objects(objects))
    })()
    .map_err(|error| format!("манифест релиза: {error:#}"))
}

/// Exponential backoff for retrying a missed release record:
/// `60 s -> 120 s -> 240 s -> 300 s` (capped at 5 min).
pub(super) fn retry_backoff(strikes: u32) -> Duration {
    releases::RETRY
        .saturating_mul(1u32 << strikes.min(3))
        .min(Duration::from_secs(300))
}
