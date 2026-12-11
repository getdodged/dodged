//! Delivery and the showcase (policy §6). The objects of the showcase come
//! from the role like release objects, and leave its cache through here: the
//! showcase chooses what it no longer needs, delivery refuses what is a
//! game's. The one thing delivery needs of the showcase — the display hints
//! of a game — `main` passes down once.

use super::{lock, Delivery, DownloadState};
use dodged_core::GameMetadata;
use dodged_ipc::{ObjectHash, ObjectSize, Request};
use dodged_sdk_proto::ids::GameKey;
use std::collections::BTreeSet;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Display hints a library game keeps, asked from the showcase.
pub(super) type Hints = Box<dyn Fn(GameKey) -> Option<GameMetadata> + Send + Sync>;

/// What the launcher shares beside games (policy §2): the roots it
/// announces like a game's release and the objects of them, which the
/// showcase never removes. Two parts: the updater's — the versions whose
/// sources it got and checked, the current lists of the marked reviewers —
/// and the showcase's — the shown lists of the subscriptions.
#[derive(Default)]
pub(super) struct LauncherShare {
    /// Every root announced here, of both parts.
    pub(super) roots: BTreeSet<ObjectHash>,
    updater: Shared,
    lists: Shared,
}

/// One part of [`LauncherShare`]: its roots and their objects.
#[derive(Default)]
struct Shared {
    roots: BTreeSet<ObjectHash>,
    objects: BTreeSet<ObjectHash>,
}

impl Delivery {
    /// `main` passes the hints of the showcase, once.
    pub(crate) fn set_showcase_hints(
        &self,
        hints: impl Fn(GameKey) -> Option<GameMetadata> + Send + Sync + 'static,
    ) {
        let _ = self.showcase.set(Box::new(hints));
    }

    pub(super) fn catalog_metadata(&self, game: GameKey) -> Option<GameMetadata> {
        (self.showcase.get()?)(game)
    }

    /// The games whose current release is installed: always live on the
    /// showcase. None while the library cannot say.
    pub(crate) fn installed_games(&self) -> BTreeSet<GameKey> {
        let games = self.with_library(|library| Ok(library.installed_games()));
        games.map(|games| games.into_iter().collect()).unwrap_or_default()
    }

    /// The role could not enter the DHT: the showcase cannot tell a game
    /// nobody seeds, so nothing leaves it.
    pub(crate) fn dht_unreachable(&self) -> bool {
        lock(&self.network).dht_unreachable
    }

    /// [`Self::fetch_object_awaited`] with no one waiting: the tests' way.
    #[cfg(test)]
    pub(crate) fn fetch_object(
        &self,
        hash: ObjectHash,
        size: ObjectSize,
        root: ObjectHash,
    ) -> Result<u64, String> {
        self.fetch_object_awaited(hash, size, root, |_| {})
    }

    /// One showcase object (a root, a list, an image), looked up under the
    /// release `root` whose providers have it; `awaited` gets the request id
    /// before the request leaves, so the answer never comes to a caller not
    /// yet waiting.
    pub(crate) fn fetch_object_awaited(
        &self,
        hash: ObjectHash,
        size: ObjectSize,
        root: ObjectHash,
        awaited: impl FnOnce(u64),
    ) -> Result<u64, String> {
        self.start_role()?;
        let request_id = {
            let mut network = lock(&self.network);
            let request_id = network.reserve(None, hash, size);
            if let Some(entry) = network.downloads.get_mut(&request_id) {
                entry.root = Some(root);
            }
            request_id
        };
        awaited(request_id);
        self.send_showcase_download(request_id, hash, size, root)?;
        Ok(request_id)
    }

    /// One object under release `root`, fetched and waited for at most
    /// `limit`: the role sealed it (in `dodged_net::managed_pack_root`), or
    /// why not. A blocking call, for the threads of the updater and of the
    /// page of a game.
    pub(crate) fn fetch_and_wait(
        &self,
        hash: ObjectHash,
        size: ObjectSize,
        root: ObjectHash,
        limit: Duration,
    ) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        let mut reserved = None;
        let awaited = |request| {
            reserved = Some(request);
            lock(&self.awaited).insert(request, tx);
        };
        let request = match self.fetch_object_awaited(hash, size, root, awaited) {
            Ok(request) => request,
            Err(error) => {
                if let Some(request) = reserved {
                    lock(&self.awaited).remove(&request);
                }
                return Err(error);
            }
        };
        let sealed = || {
            self.pack_stores()
                .iter()
                .any(|store| dodged_net::tree::object_path(store, &hash).is_file())
        };
        let started = Instant::now();
        let result = loop {
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(result) => break result,
                Err(_) if sealed() => break Ok(()),
                Err(_) if started.elapsed() > limit => {
                    self.cancel_object(request);
                    break Err(format!(
                        "не получен за {} с: нет раздающих",
                        limit.as_secs()
                    ));
                }
                Err(_) => {}
            }
        };
        lock(&self.awaited).remove(&request);
        result
    }

    /// The end of an object someone waits for: a role event or the
    /// player's cancel on the downloads page ([`super::notices`]).
    pub(super) fn end_wait(&self, request: u64, result: Result<(), String>) {
        if let Some(waiter) = lock(&self.awaited).remove(&request) {
            let _ = waiter.send(result);
        }
    }

    /// The updater's pass passes what it shares now: a root it no longer
    /// names stops being announced, a new one is announced (the role does
    /// so while sharing is on), and a role started later is told them all
    /// ([`Self::restore_requests`]).
    pub(crate) fn share_launcher(
        &self,
        roots: BTreeSet<ObjectHash>,
        objects: BTreeSet<ObjectHash>,
    ) {
        self.share(|share| &mut share.updater, Shared { roots, objects });
    }

    /// The showcase passes the shown lists of the subscriptions, as
    /// [`Self::share_launcher`]: the role announces them while «Раздавать»
    /// is on (policy §2).
    pub(crate) fn share_lists(&self, roots: BTreeSet<ObjectHash>, objects: BTreeSet<ObjectHash>) {
        self.share(|share| &mut share.lists, Shared { roots, objects });
    }

    /// One part of what is shared becomes `shared`: a root neither part
    /// names any more stops being announced, the others are announced.
    fn share(&self, part: impl Fn(&mut LauncherShare) -> &mut Shared, shared: Shared) {
        let games = self.game_roots();
        let (old, roots) = {
            let mut share = lock(&self.launcher);
            *part(&mut share) = shared;
            let (updater, lists) = (&share.updater.roots, &share.lists.roots);
            let roots: BTreeSet<_> = updater.union(lists).copied().collect();
            (std::mem::replace(&mut share.roots, roots.clone()), roots)
        };
        // A root a game announces too (the wizard published this launcher
        // release, say) stays announced.
        for root in old.difference(&roots) {
            if !games.contains(root) {
                self.unannounce(*root);
            }
        }
        for root in roots {
            self.announce(root);
        }
    }

    pub(crate) fn cancel_object(&self, request_id: u64) {
        if let Err(error) = self.cancel_download(request_id) {
            eprintln!("cancel showcase object: {error}");
        }
    }

    /// Library games' active manifest hashes + cached display metadata for
    /// cold-start offline showcase hydration (`catalog::snapshot`).
    pub(crate) fn library_manifests(
        &self,
    ) -> Vec<(GameKey, ObjectHash, Option<dodged_core::GameMetadata>)> {
        self.with_library(|library| {
            Ok(library
                .releases()
                .iter()
                .map(|(&game, release)| {
                    (game, release.manifest, library.game_metadata(game).cloned())
                })
                .collect())
        })
        .unwrap_or_default()
    }

    /// What in the role's cache is not the showcase's to remove: the roots and
    /// objects of the releases and updates of the library, the roots and
    /// objects of the publish journal, what the launcher's updater shares,
    /// every object a game asked for and every download that still runs.
    /// `None` while the library cannot say.
    pub(crate) fn held_objects(&self) -> Option<BTreeSet<ObjectHash>> {
        let (mut held, library_roots, library_packs) = self
            .with_library(|library| {
                let releases: Vec<_> = library
                    .releases()
                    .values()
                    .chain(library.updates().values())
                    .collect();
                let roots: Vec<ObjectHash> = releases.iter().map(|r| r.manifest).collect();
                let mut objects: BTreeSet<ObjectHash> = releases
                    .into_iter()
                    .flat_map(|release| {
                        let packs = release.packs.iter().map(|(hash, _)| *hash);
                        packs.chain([release.manifest])
                    })
                    .collect();
                objects.extend(library.installed_packs());
                Ok((objects, roots, library.paths().object_dirs()))
            })
            .ok()?;
        let dirs = library_packs;
        // Keep installed/updating games' artwork (cover, header, hero, screenshots)
        // pinned out of the 256 MiB showcase LRU sweep so offline Library & game
        // pages never lose their images.
        for root in library_roots {
            if let Ok((manifest, _)) = dodged_core::game::read_manifest(&dirs, &root) {
                held.extend(manifest.page.images().map(|image| image.blake3));
            }
        }
        let published_roots: Vec<ObjectHash> = {
            let book = lock(&self.releases);
            book.journal_games()
                .into_iter()
                .flat_map(|game| book.published(game))
                .collect()
        };
        for root in published_roots {
            held.insert(root);
            if let Ok((manifest, _)) = dodged_core::game::read_manifest(&dirs, &root) {
                held.extend(manifest.page.images().map(|image| image.blake3));
                match &manifest.payload {
                    dodged_package::Payload::CuratorList(list) => {
                        held.insert(list.list.blake3);
                        held.extend(list.objects.iter().map(|o| o.blake3));
                    }
                    dodged_package::Payload::Game(game) => {
                        held.insert(game.content.blake3);
                        held.extend(game.original_assets.map(|o| o.blake3));
                        held.extend(game.source.map(|o| o.blake3));
                        if let Ok(pkg) =
                            dodged_core::game::read_package_with_manifest(&dirs, manifest)
                        {
                            held.extend(pkg.objects().into_iter().map(|o| o.blake3));
                        }
                    }
                }
            }
        }
        let shared = lock(&self.launcher);
        held.extend(shared.roots.iter());
        held.extend(shared.updater.objects.iter().chain(&shared.lists.objects));
        drop(shared);
        let network = lock(&self.network);
        let downloads = network.downloads.values();
        let asked = downloads.filter(|d| d.game.is_some() || d.state == DownloadState::Downloading);
        held.extend(asked.filter_map(|d| ObjectHash::try_from(hex::decode(&d.hash).ok()?).ok()));
        Some(held)
    }

    /// Asks the role to remove showcase objects from its cache and returns
    /// those it was asked for. An object delivery holds
    /// ([`Self::held_objects`]) is never asked for; the check and the
    /// requests are one transition of [`Self::serial`], like the start of a
    /// release.
    pub(crate) fn remove_objects(&self, objects: &[ObjectHash]) -> Vec<ObjectHash> {
        if objects.is_empty() {
            return Vec::new();
        }
        let Ok(_serial) = self.serial() else {
            return Vec::new();
        };
        let Some(held) = self.held_objects() else {
            return Vec::new();
        };
        let free = objects.iter().filter(|hash| !held.contains(*hash));
        let asked = free.filter(|hash| {
            self.send_request(Request::RemoveObject { hash: **hash })
                .is_ok()
        });
        asked.copied().collect()
    }

    /// The games the library owns: the showcase gives their display hints.
    pub(crate) fn library_games(&self) -> Vec<GameKey> {
        self.with_library(|library| Ok(library.releases().keys().copied().collect::<Vec<_>>()))
            .unwrap_or_default()
    }

    /// Cheap membership check without cloning the full library key list.
    pub(crate) fn has_library_game(&self, game: GameKey) -> bool {
        self.with_library(|library| Ok(library.releases().contains_key(&game)))
            .unwrap_or(false)
    }

    /// Backfills `GameMetadata.cover` from a locally verified library manifest
    /// without touching price or triggering disk writes if already stored.
    pub(crate) fn remember_cover(&self, game: GameKey, cover: dodged_package::ObjectRef) {
        if let Err(error) = self.with_library(|library| library.remember_cover(game, cover)) {
            eprintln!("library cover backfill: {error}");
        }
    }

    /// Display hints of the showcase for the games the library owns.
    pub(crate) fn remember_games(&self, known: Vec<(GameKey, GameMetadata)>) {
        if !known.is_empty() {
            if let Err(error) = self.with_library(|library| library.remember_games(known)) {
                eprintln!("library catalogue metadata: {error}");
            }
        }
    }
}
