//! What the publisher wizard asks of `Delivery`: the publish journal and
//! handing a release to the role, which takes it into its store while it
//! runs.

use super::{lock, Delivery};
use crate::releases::Book;
use dodged_ipc::{AcceptObject, ObjectHash, Reachability, Refusal, Request, MAX_ACCEPT_OBJECTS};
use dodged_net::managed_pack_root;
use dodged_net::{sealed_object_path, ObjectId, STAGING_DIR};
use dodged_sdk_proto::ids::GameKey;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

pub(super) fn seeded_in(book: &Book, stores: &[PathBuf]) -> Vec<ObjectHash> {
    let lies = |root: &ObjectHash| {
        let id = ObjectId::from_bytes(*root);
        stores.iter().any(|store| sealed_object_path(store, id).is_file())
    };
    book.journal_games()
        .into_iter()
        .flat_map(|game| book.published(game))
        .filter(lies)
        .collect()
}

/// One layout at a time: the folder `staging` of the role's store is one,
/// and a second publisher step (a vote while a game is laid out) waits for
/// the first.
static LAYOUT: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The role answers an `Accept` within this time and the time it takes to
/// read the objects at [`CHECKED_PER_SECOND`], counted from its last answer.
const ACCEPT_ANSWER: Duration = Duration::from_secs(60);
/// The slowest the role is expected to read and hash a laid out object.
const CHECKED_PER_SECOND: u64 = 4 * 1024 * 1024;

/// The data files a layout left in `staging`: the objects the role is asked
/// to accept, each with the size of its file. What the layout did not copy
/// (the store holds it already) is not there and is not asked for.
fn laid_out(staging: &Path) -> std::io::Result<Vec<AcceptObject>> {
    let mut objects = Vec::new();
    for entry in std::fs::read_dir(staging)? {
        let entry = entry?;
        let name = entry.file_name();
        let hash = name.to_str().and_then(|name| name.strip_suffix(".pack"));
        let hash = hash.and_then(|hash| hex::decode(hash).ok()?.try_into().ok());
        if let Some(hash) = hash {
            let size = entry.metadata()?.len();
            objects.push(AcceptObject { hash, size });
        }
    }
    Ok(objects)
}

fn refresh_staging_acls(staging: &Path, objects: &[AcceptObject]) -> std::io::Result<()> {
    dodged_roles::sandbox::inherit_parent_acl(staging)?;
    for object in objects {
        let path = staging.join(format!("{}.pack", hex::encode(object.hash)));
        dodged_roles::sandbox::inherit_parent_acl(&path)?;
    }
    Ok(())
}

/// A refusal of the role, as the publisher reads it; which object and why
/// goes to the log.
fn refused(hash: ObjectHash, reason: Refusal) -> String {
    eprintln!(
        "net role: object {} not accepted: {reason:?}",
        hex::encode(hash)
    );
    let shown = match reason {
        Refusal::NotStarted => {
            "Сетевая роль перезапустилась, пока принимала файлы релиза. Повторите публикацию."
        }
        Refusal::Busy => {
            "Сетевая роль занята проверкой других файлов. Повторите публикацию чуть позже."
        }
        Refusal::Missing | Refusal::NotAFile | Refusal::WrongSize | Refusal::WrongHash => {
            "Сетевая роль не приняла файл релиза: он не совпал с тем, что о нём записано. \
             Повторите публикацию."
        }
        Refusal::Store => {
            "Сетевая роль не смогла положить файл релиза в своё хранилище. \
             Проверьте свободное место на диске и повторите публикацию."
        }
    };
    shown.to_owned()
}

/// The publisher side (policy §8): the publish journal and the release
/// objects the wizard hands to the role.
impl Delivery {
    /// Records a `Publish` in the publish journal before it is signed; a
    /// release the role already holds is announced from now on.
    pub(crate) fn journal_publish(
        &self,
        game: GameKey,
        manifest: ObjectHash,
    ) -> Result<(), String> {
        lock(&self.releases)
            .journal_publish(game, manifest)
            .map_err(|error| format!("{error:#}"))?;
        if let Ok(store) = managed_pack_root() {
            self.announce_seeded(&store);
        }
        Ok(())
    }

    /// Every pack store this launcher uses across all libraries (installed
    /// packs and download caches).
    pub(crate) fn pack_stores(&self) -> Vec<PathBuf> {
        self.with_library(|library| Ok(library.paths().object_dirs()))
            .unwrap_or_else(|_| managed_pack_root().into_iter().collect())
    }

    /// Chosen install library («Ставить новые игры в») when it is an added
    /// library rather than the default one on `app_data`.
    pub(crate) fn publish_library(&self) -> Option<PathBuf> {
        self.with_library(|library| {
            let paths = library.paths();
            let chosen = super::release::install_library(paths);
            Ok((!dodged_core::libraries::same_folder(&chosen, &paths.library)).then_some(chosen))
        })
        .ok()
        .flatten()
    }

    /// Asks the role to announce every root of the publish journal that lies
    /// in its stores or `store`; one it announces already is not asked for again.
    pub(super) fn announce_seeded(&self, store: &Path) {
        let mut stores = self.pack_stores();
        if !stores.iter().any(|dir| dir == store) {
            stores.push(store.to_path_buf());
        }
        let roots = seeded_in(&lock(&self.releases), &stores);
        for root in roots {
            self.announce(root);
        }
    }

    /// The records of the publish journal, each with its number once the
    /// launcher has read it («Мои записи»).
    pub(crate) fn journal_records(&self) -> BTreeMap<GameKey, Option<u64>> {
        let book = lock(&self.releases);
        let number = |game| book.last_read(game).map(|read| read.game_id);
        book.journal_games()
            .into_iter()
            .map(|game| (game, number(game)))
            .collect()
    }

    /// «Раздавать» is on.
    pub(crate) fn sharing_requested(&self) -> bool {
        self.requested.load(Ordering::Acquire)
    }

    /// The public node reports no address that others can reach (a node
    /// behind NAT): nobody downloads a release from it. The role's last
    /// status; false while the role is not public or has not reported.
    pub(crate) fn closed_from_outside(&self) -> bool {
        let network = lock(&self.network);
        network.active && network.reachability == Some(Reachability::Closed)
    }

    /// Hands a release to the role into the store of `library` (or the default
    /// store when `library` is `None` or not an added library of the role).
    /// `stage` lays it out — copies/moves and hashes it — into the empty
    /// folder `staging` of that store, and receives `(staging, library_packs)`.
    /// The role is then asked to accept what was laid out (`Request::Accept`)
    /// into that same store without copying across disks or restarting.
    /// Lays a release out in the default store's `staging` folder and hands it
    /// to the running role (wrappers such as `sources::propose` use this).
    pub(crate) fn seed_release<T>(
        &self,
        stage: impl FnOnce(&Path) -> Result<T, String>,
        give_back: impl FnOnce(&Path),
    ) -> Result<T, String> {
        self.seed_release_in(None, |staging, _| stage(staging), give_back)
    }

    pub(crate) fn seed_release_in<T>(
        &self,
        library: Option<&Path>,
        stage: impl FnOnce(&Path, Option<&Path>) -> Result<T, String>,
        give_back: impl FnOnce(&Path),
    ) -> Result<T, String> {
        if let Some(lib) = library {
            let index = self.ensure_role_store(lib)?;
            let (store, packs) = self.with_library(|library| {
                let paths = library.paths();
                Ok((paths.downloads_of(lib), paths.packs_of(lib)))
            })?;
            return self.seed_into_store(
                &store,
                index,
                |staging| stage(staging, Some(&packs)),
                give_back,
            );
        }
        let store = managed_pack_root().map_err(|error| format!("{error:#}"))?;
        let packs = self
            .with_library(|library| Ok(library.paths().library_packs()))
            .ok();
        self.seed_into_store(
            &store,
            0,
            |staging| stage(staging, packs.as_deref()),
            give_back,
        )
    }

    /// [`Self::seed_release_in`] into the default PackStore folder `store`.
    pub(super) fn seed_into<T>(
        &self,
        store: &Path,
        stage: impl FnOnce(&Path) -> Result<T, String>,
        give_back: impl FnOnce(&Path),
    ) -> Result<T, String> {
        self.seed_into_store(store, 0, stage, give_back)
    }

    fn seed_into_store<T>(
        &self,
        store: &Path,
        library: u32,
        stage: impl FnOnce(&Path) -> Result<T, String>,
        give_back: impl FnOnce(&Path),
    ) -> Result<T, String> {
        let io = |error: std::io::Error| format!("Релиз не разложен для раздачи: {error}");
        let _one = lock(&LAYOUT);
        let staging = store.join(STAGING_DIR);
        // What a launcher closed in the middle of a layout left behind.
        if staging.exists() {
            std::fs::remove_dir_all(&staging).map_err(io)?;
        }
        std::fs::create_dir_all(&staging).map_err(io)?;
        let staged = stage(&staging).and_then(|staged| {
            self.accept(library, &staging, laid_out(&staging).map_err(io)?)?;
            Ok(staged)
        });
        if staged.is_err() {
            give_back(&staging);
        }
        let _ = std::fs::remove_dir_all(&staging);
        if staged.is_ok() {
            self.announce_seeded(store);
        }
        staged
    }

    /// Asks the role to accept `objects` from `staging` of store `library`
    /// and waits until it holds every one. The role is started when it does
    /// not run; a refusal, a role that restarted meanwhile or one that does
    /// not answer ends the wait with the reason.
    fn accept(
        &self,
        library: u32,
        staging: &Path,
        objects: Vec<AcceptObject>,
    ) -> Result<(), String> {
        if objects.is_empty() {
            return Ok(());
        }
        self.start_role()?;
        // Same-volume NTFS `fs::rename` from `publish/.../packs` into `staging`
        // keeps the source file's DACL instead of inheriting the net role's
        // AppContainer grant from the store directory. Refresh inherited ACLs
        // after `start_role` has ensured the store grant is in place.
        refresh_staging_acls(staging, &objects)
            .map_err(|error| format!("Релиз не разложен для раздачи: {error}"))?;
        for request in objects.chunks(MAX_ACCEPT_OBJECTS) {
            let (answers, answered) = std::sync::mpsc::channel();
            let request_id = lock(&self.acceptances).wait(answers)?;
            let sent = self.send_request(Request::Accept {
                request_id,
                objects: request.to_vec(),
                library,
            });
            let accepted = sent.and_then(|()| {
                let bytes = request.iter().map(|object| object.size).sum::<u64>();
                let patience = ACCEPT_ANSWER + Duration::from_secs(bytes / CHECKED_PER_SECOND);
                let mut left: BTreeSet<_> = request.iter().map(|object| object.hash).collect();
                while !left.is_empty() {
                    match answered.recv_timeout(patience) {
                        Ok((hash, Ok(()))) => drop(left.remove(&hash)),
                        Ok((hash, Err(reason))) => return Err(refused(hash, reason)),
                        Err(RecvTimeoutError::Timeout) => {
                            return Err(super::role::NO_ANSWER.to_owned())
                        }
                        // A new process of the role knows nothing of the request.
                        Err(RecvTimeoutError::Disconnected) => {
                            return Err(refused([0; 32], Refusal::NotStarted))
                        }
                    }
                }
                Ok(())
            });
            lock(&self.acceptances).waiting.remove(&request_id);
            accepted?;
        }
        Ok(())
    }
}
