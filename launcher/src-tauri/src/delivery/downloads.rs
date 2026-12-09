//! The download queue: every object download has an entry under a request id
//! that main allocates; sizes come from verified manifests, never from the
//! WebView. Reserving, sending, cancelling and failing entries live here.

use super::{Delivery, DownloadSnapshot, DownloadState, NetworkSnapshot, Notice};
use dodged_core::PackLibrary;
use dodged_ipc::{DownloadSpec, Event, ObjectHash, ObjectSize, Request};
use dodged_sdk_proto::ids::GameKey;
use serde::Serialize;
use std::collections::BTreeSet;

/// Finished downloads kept for the UI; older ones are forgotten.
pub(super) const FINISHED_KEPT: usize = 64;

impl NetworkSnapshot {
    pub(super) fn release_install_receipts(&mut self, game: GameKey) {
        for download in self.downloads.values_mut().filter(|d| d.game == Some(game)) {
            download.retain_for_install = false;
        }
        self.trim_finished();
    }
    pub(super) fn trim_finished(&mut self) {
        let active = self
            .downloads
            .values()
            .filter(|d| {
                d.state == DownloadState::Downloading
                    || d.installing
                    || (d.state == DownloadState::Completed && d.retain_for_install)
            })
            .map(|d| d.game)
            .collect::<BTreeSet<_>>();
        let finished = self
            .downloads
            .values()
            .filter(|d| d.state != DownloadState::Downloading && !active.contains(&d.game))
            .map(|d| d.request_id)
            .collect::<Vec<_>>();
        for request_id in &finished[..finished.len().saturating_sub(FINISHED_KEPT)] {
            self.downloads.remove(request_id);
            self.manifests.remove(request_id);
        }
    }

    /// Records one object download under a new request id; main allocates
    /// it, the WebView never chooses one. Finished entries of games with
    /// nothing downloading only inform the UI: the last few stay.
    pub(super) fn reserve(
        &mut self,
        game: Option<GameKey>,
        hash: ObjectHash,
        size: ObjectSize,
    ) -> u64 {
        if let Some(g) = game {
            self.downloads.retain(|_, d| {
                !(d.game == Some(g)
                    && matches!(d.state, DownloadState::Paused | DownloadState::Failed))
            });
        }
        self.trim_finished();
        self.last_request_id += 1;
        let request_id = self.last_request_id;
        let snapshot = DownloadSnapshot::new(request_id, game, hash, size);
        self.downloads.insert(request_id, snapshot);
        // A bounded root object of a game is its release manifest; the
        // catalog index has no game.
        if let (ObjectSize::Bounded(_), Some(game)) = (size, game) {
            self.manifests.insert(request_id, (game, hash));
        }
        request_id
    }

    /// The request of `game` that downloads `hash` now, if there is one.
    fn running(&self, game: GameKey, hash: &ObjectHash) -> Option<u64> {
        let hash = hex::encode(hash);
        let mut downloads = self.downloads.values();
        let running = downloads.find(|d| {
            d.game == Some(game) && d.state == DownloadState::Downloading && d.hash == hash
        });
        running.map(|d| d.request_id)
    }
}

impl DownloadSnapshot {
    pub(super) fn new(
        request_id: u64,
        game: Option<GameKey>,
        hash: ObjectHash,
        size: ObjectSize,
    ) -> Self {
        Self {
            request_id,
            game,
            hash: hex::encode(hash),
            state: DownloadState::Downloading,
            verified_bytes: 0,
            total_bytes: size.exact().unwrap_or(0),
            downloaded_bytes: 0,
            providers_used: 0,
            peers: 0,
            error: None,
            installing: false,
            retain_for_install: game.is_some(),
            size,
            root: None,
        }
    }
}

impl Delivery {
    /// Queues one object download. Sizes come from the verified manifest and
    /// peers from the DHT (§4.3), never from the WebView. An object the game
    /// downloads already is not queued again: each descriptor of a root
    /// finishes with the same plan.
    pub(super) fn queue_download(
        &self,
        game: Option<GameKey>,
        hash: ObjectHash,
        size: ObjectSize,
    ) -> Result<(), String> {
        let mut network = self
            .network
            .lock()
            .map_err(|_| "sharing network state poisoned")?;
        if game.is_some_and(|game| network.running(game, &hash).is_some()) {
            return Ok(());
        }
        let request_id = network.reserve(game, hash, size);
        drop(network);
        self.send_download(request_id, game, hash, size)
    }

    /// `Download` of a reserved request: the roots to look up (policy §5)
    /// and, for a pack of an update, its `import_partial` base. The request's
    /// entry remembers the first root, announced from its first verified group.
    pub(super) fn download_request(
        &self,
        request_id: u64,
        game: Option<GameKey>,
        hash: ObjectHash,
        size: ObjectSize,
    ) -> Request {
        let (base, roots, root) = match game {
            Some(game) => self
                .with_library(|library| {
                    // Reuse is optional: without the descriptors of the
                    // release the whole object is fetched.
                    let base = library.update_base(game, &hash);
                    let root = library.game_library(game);
                    Ok((base, release_roots(library, game), Some(root)))
                })
                .unwrap_or_default(),
            // A showcase object: under the release root reserved with it.
            None => {
                let root = self
                    .network
                    .lock()
                    .ok()
                    .and_then(|network| network.downloads.get(&request_id)?.root);
                (Vec::new(), vec![root.unwrap_or(hash)], None)
            }
        };
        // The object goes into the store of the game's library; one the role
        // has no store for refuses the download there.
        let library = match root {
            Some(root) => self.role_store(&root).unwrap_or(u32::MAX),
            None => 0,
        };
        if let Ok(mut network) = self.network.lock() {
            if let Some(entry) = network.downloads.get_mut(&request_id) {
                entry.root = roots.first().copied();
            }
        }
        Request::Download(DownloadSpec {
            request_id,
            hash,
            size,
            peers: Vec::new(),
            base,
            roots,
            library,
        })
    }

    pub(super) fn send_download(
        &self,
        request_id: u64,
        game: Option<GameKey>,
        hash: ObjectHash,
        size: ObjectSize,
    ) -> Result<(), String> {
        let ready = match game {
            Some(game) => self
                .with_library(|library| Ok(library.game_library(game)))
                .and_then(|root| self.ensure_role_store(&root).map(drop)),
            None => Ok(()),
        };
        let result = ready.and_then(|()| {
            self.send_request(self.download_request(request_id, game, hash, size))
        });
        if let Err(error) = &result {
            self.apply_event(Event::DownloadFailed {
                request_id,
                hash,
                reason: error.clone(),
            });
        }
        result
    }

    /// `content.json` or the declaration of a root: its completion continues
    /// the release like the root's own (`continue_release`).
    pub(super) fn queue_descriptor(
        &self,
        game: GameKey,
        manifest: ObjectHash,
        hash: ObjectHash,
        size: u64,
    ) -> Result<(), String> {
        let size = ObjectSize::Exact(size);
        let mut network = self
            .network
            .lock()
            .map_err(|_| "sharing network state poisoned")?;
        // The first descriptor to finish still misses the other one: the
        // request that downloads it continues the release, not a second one.
        if let Some(running) = network.running(game, &hash) {
            network.manifests.insert(running, (game, manifest));
            return Ok(());
        }
        let request_id = network.reserve(Some(game), hash, size);
        network.manifests.insert(request_id, (game, manifest));
        drop(network);
        self.send_download(request_id, Some(game), hash, size)
    }

    /// Detach the previous generation before dispatching its cancellation.
    /// Its buffered terminal/progress events cannot affect the new release.
    pub(super) fn cancel_release_downloads(&self, game: GameKey) -> Result<(), String> {
        let active = {
            let mut network = self
                .network
                .lock()
                .map_err(|_| "sharing network state poisoned")?;
            let active = network
                .downloads
                .values()
                .filter(|d| d.game == Some(game) && d.state == DownloadState::Downloading)
                .map(|d| d.request_id)
                .collect::<Vec<_>>();
            network.downloads.retain(|_, d| d.game != Some(game));
            network.manifests.retain(|_, (other, _)| *other != game);
            active
        };
        for request_id in active {
            let _ = self.send_request(Request::CancelDownload { request_id });
        }
        Ok(())
    }

    /// Checks that the game's chain is not downloading and reserves its
    /// pending objects under one lock: a resume and a click never both
    /// queue a release. `None` while it downloads already.
    #[allow(clippy::type_complexity)]
    pub(super) fn reserve_release(
        &self,
        game: GameKey,
        pending: Vec<(ObjectHash, ObjectSize)>,
    ) -> Result<Option<Vec<(u64, ObjectHash, ObjectSize)>>, String> {
        let mut network = self
            .network
            .lock()
            .map_err(|_| "sharing network state poisoned")?;
        if network.downloads.values().any(|download| {
            download.game == Some(game)
                && (download.state == DownloadState::Downloading || download.installing)
        }) {
            return Ok(None);
        }
        let reserved = pending.into_iter().map(|(hash, size)| {
            let request_id = network.reserve(Some(game), hash, size);
            (request_id, hash, size)
        });
        Ok(Some(reserved.collect()))
    }

    pub(super) fn cancel_download(&self, request_id: u64) -> Result<(), String> {
        let _serial = self.serial()?;
        let download = super::lock(&self.network)
            .downloads
            .get(&request_id)
            .cloned()
            .ok_or("Загрузка уже удалена")?;
        // A cancelled update is forgotten whole: the installed release stays
        // and the update is offered again, it does not resume by itself.
        if let Some(game) = download.game {
            super::lock(&self.auto_seed).remove(&game);
            if self.with_library(|library| Ok(library.updates().contains_key(&game)))? {
                return self.drop_update_locked(game);
            }
        }
        if download.state == DownloadState::Failed {
            return Ok(());
        }
        if download.state == DownloadState::Completed
            && match download.game {
                Some(game) => self
                    .with_library(|library| Ok(library.chain(game).is_some_and(|r| r.installed)))?,
                None => true,
            }
        {
            return Ok(()); // The installation already committed.
        }
        // The role can already have buffered Complete. Record cancellation
        // before IPC so neither that event nor role recovery revives it.
        if let Some(game) = download.game {
            self.invalidate_game_operation(game)?;
        }
        let active = {
            let mut network = super::lock(&self.network);
            let mut active = Vec::new();
            for entry in network
                .downloads
                .values_mut()
                .filter(|entry| match download.game {
                    Some(game) => entry.game == Some(game),
                    None => entry.request_id == request_id,
                })
            {
                if entry.state == DownloadState::Downloading {
                    active.push(entry.request_id);
                }
                entry.state = DownloadState::Failed;
                entry.error = Some(
                    if download.game.is_some() {
                        "Установка отменена"
                    } else {
                        "Загрузка отменена"
                    }
                    .to_owned(),
                );
            }
            network
                .manifests
                .retain(|id, (game, _)| match download.game {
                    Some(cancelled_game) => *game != cancelled_game,
                    None => *id != request_id,
                });
            active
        };
        drop(_serial);
        for request_id in active {
            if let Err(error) = self.send_request(Request::CancelDownload { request_id }) {
                eprintln!("cancel network download: {error}");
            }
        }
        // After the role was told: the showcase asks to remove what the
        // cancelled download left, and the role stops the download first.
        let Some(game) = download.game else {
            self.tell(Notice::Cancelled(request_id));
            return Ok(());
        };
        // Kept across restarts: the next start does not resume what the
        // player cancelled; «Скачать» does (policy §2).
        self.with_library(|library| library.set_cancelled(game, true))
    }

    /// Pauses every active transfer of `game` without discarding already
    /// downloaded packs or marking the transfer as failed.
    pub(crate) fn pause_game_download(&self, game: GameKey) -> Result<(), String> {
        let _serial = self.serial()?;
        self.invalidate_game_operation(game)?;
        let active = {
            let mut network = super::lock(&self.network);
            let mut active = Vec::new();
            for entry in network
                .downloads
                .values_mut()
                .filter(|entry| entry.game == Some(game))
            {
                if entry.state == DownloadState::Downloading {
                    active.push(entry.request_id);
                    entry.state = DownloadState::Paused;
                    entry.peers = 0;
                    entry.error = None;
                }
            }
            network.manifests.retain(|_, (g, _)| *g != game);
            active
        };
        drop(_serial);
        for request_id in active {
            if let Err(error) = self.send_request(Request::CancelDownload { request_id }) {
                eprintln!("pause network download: {error}");
            }
        }
        self.with_library(|library| library.set_cancelled(game, true))
    }

    /// Whether `game` has a paused incomplete download waiting for «Продолжить».
    pub(crate) fn is_download_paused(&self, game: GameKey) -> bool {
        let paused_in_queue = {
            let network = super::lock(&self.network);
            let has_active = network.downloads.values().any(|d| {
                d.game == Some(game) && (d.state == DownloadState::Downloading || d.installing)
            });
            if has_active {
                return false;
            }
            network
                .downloads
                .values()
                .any(|d| d.game == Some(game) && d.state == DownloadState::Paused)
        };
        if paused_in_queue {
            return true;
        }
        self.with_library(|library| {
            Ok(library.is_cancelled(game)
                && library.chain(game).is_some()
                && !library.missing_packs(game).is_empty())
        })
        .unwrap_or(false)
    }

    /// What a game page shows of the transfers of `game` that still run or
    /// are being installed; none when there are none. Completed objects still
    /// held for the same install (`retain_for_install`) stay in the totals so
    /// the progress denominator never shrinks as packs finish.
    pub(crate) fn download_progress(
        &self,
        game: GameKey,
    ) -> Result<Option<DownloadProgress>, String> {
        let network = super::lock(&self.network);
        let active: Vec<_> = network
            .downloads
            .values()
            .filter(|d| {
                d.game == Some(game) && (d.state == DownloadState::Downloading || d.installing)
            })
            .collect();
        if active.is_empty() {
            return Ok(None);
        }
        let batch: Vec<_> = network
            .downloads
            .values()
            .filter(|d| {
                d.game == Some(game)
                    && (d.state == DownloadState::Downloading
                        || d.installing
                        || (d.state == DownloadState::Completed && d.retain_for_install))
            })
            .collect();
        let checking = active.iter().any(|d| d.installing);
        let waiting = active.iter().all(|d| d.peers == 0 && !d.installing);
        let peers = active.iter().map(|d| d.peers).max().unwrap_or(0);
        Ok(Some(DownloadProgress {
            files: batch.len(),
            checking,
            waiting_for_peers: waiting,
            bytes_per_second: network.rates.download_bytes_per_second,
            peers,
            verified_bytes: batch
                .iter()
                .fold(0u64, |sum, d| sum.saturating_add(d.verified_bytes)),
            total_bytes: batch.iter().all(|d| d.total_bytes > 0).then(|| {
                batch
                    .iter()
                    .fold(0u64, |sum, d| sum.saturating_add(d.total_bytes))
            }),
        }))
    }

    /// Most recent download failure for `game`, shown on its page when no
    /// transfer of `game` is currently active and its files are incomplete.
    pub(crate) fn last_download_error(&self, game: GameKey) -> Option<String> {
        let network = super::lock(&self.network);
        network
            .downloads
            .values()
            .filter(|d| d.game == Some(game) && d.state == DownloadState::Failed)
            .max_by_key(|d| d.request_id)
            .and_then(|d| d.error.clone())
    }

    /// Stops active downloads of `game` because sharing was turned off without
    /// VIP for a release with mandatory seeding. Called with [`Self::serial`] held.
    pub(super) fn stop_seeding_required_download(&self, game: GameKey) {
        let _ = self.invalidate_game_operation(game);
        let active = {
            let mut network = super::lock(&self.network);
            let mut active = Vec::new();
            for entry in network
                .downloads
                .values_mut()
                .filter(|entry| entry.game == Some(game))
            {
                if entry.state == DownloadState::Downloading {
                    active.push(entry.request_id);
                    entry.state = DownloadState::Failed;
                    entry.error = Some(super::SEEDING_STOPPED_DOWNLOAD.to_owned());
                }
            }
            network.manifests.retain(|_, (other, _)| *other != game);
            network.release_install_receipts(game);
            active
        };
        for request_id in active {
            let _ = self.send_request(Request::CancelDownload { request_id });
        }
        let _ = self.with_library(|library| library.set_cancelled(game, true));
    }

    pub(super) fn fail_downloads(&self, hash: &ObjectHash, reason: &str) {
        if let Ok(mut network) = self.network.lock() {
            let hash = hex::encode(hash);
            for download in network.downloads.values_mut() {
                if download.hash == hash {
                    download.state = DownloadState::Failed;
                    download.error = Some(reason.to_owned());
                }
            }
        }
    }
}

/// The transfers of one game together, for its page.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DownloadProgress {
    pub(crate) files: usize,
    pub(crate) verified_bytes: u64,
    pub(crate) total_bytes: Option<u64>,
    pub(crate) checking: bool,
    pub(crate) waiting_for_peers: bool,
    pub(crate) bytes_per_second: u64,
    pub(crate) peers: u16,
}

/// Release roots whose providers a download of `game` looks up (policy
/// §5): the chain it fills, then the installed release it updates.
pub(super) fn release_roots(library: &PackLibrary, game: GameKey) -> Vec<ObjectHash> {
    let chains = [library.chain(game), library.releases().get(&game)];
    let mut roots = Vec::new();
    for release in chains.into_iter().flatten() {
        if !roots.contains(&release.manifest) {
            roots.push(release.manifest);
        }
    }
    roots
}
