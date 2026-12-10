//! Position-based PackStore used by the network role.
//!
//! A `.part` file is allocated at its final size. Writes are aligned to
//! 16 KiB groups. The verified-group bitmap lives in memory and is
//! checkpointed every 256 MiB or 45 s as a compact postcard state with
//! generation and checksum. A WAL of written ranges is appended before the
//! data, so recovery rechecks only those ranges. Completed files are sealed in
//! place as `.pack` and are served read-only.
//!
//! The only tree of hashes is one pre-order bao outboard per object (`.obao`):
//! parent nodes received with bao-verified data are written as they arrive,
//! and `import_partial` brings the complete tree of an update. The seal does
//! not reread the data: groups were verified on arrival, so it checks only
//! the root of the tree in `.obao`; data written without its tree gets the
//! tree in one hashing pass. Recovery and `validate` recheck data with
//! `valid_ranges` against this tree (§5). `create` marks `.part` sparse on
//! NTFS (`FSCTL_SET_SPARSE`) so far writes allocate only written extents
//! without synchronous zero-fill, falling back to a single tail rewrite on
//! filesystems without sparse support.
//!
//! A kill at any step leaves a recoverable object: seal and `validate` rename
//! the data file before their checkpoint, and `load` takes it under either
//! name.
//!
//! After `InstallCommitted` the sealed data lives in the library
//! (`<library>/<hex>.pack`, moved there by the main process). The role only
//! reads it there, share-read/deny-write; state and outboard stay in the cache.
//!
//! One store may have several roots, a cache with its library each (one per
//! library folder of the player): a new object goes to the root
//! [`PackStore::place`] named for it, else to the first; an installed copy is
//! looked for in every library.
//!
//! What the player publishes reaches a running store through its `staging`
//! folder ([`STAGING_DIR`]): the main process lays the data files out there
//! and [`PackStore::adopt`] takes each one after reading it whole.
//!
//! Locking: one mutex per object. The global mutex guards only the object
//! table and is never held while an object is locked. Status readers (async
//! `BlobStatus`, Observe, swarm progress) never take the object mutex: every
//! change publishes a status snapshot to a watch channel.

mod object;

pub use object::{
    object_bytes_on_disk, sealed_object_bytes, sealed_object_bytes_in, sealed_object_path,
    slices_object_path, ObjectData,
};
pub(crate) use object::open_shared_read;

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use bao_tree::{
    io::{outboard::PreOrderOutboard, sync::valid_outboard_ranges},
    BaoTree, ChunkNum, ChunkRanges,
};
use dodged_ipc::{BasePiece, ObjectHash, Refusal};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use iroh_blobs::store::IROH_BLOCK_SIZE;

use object::{
    allocate_fast, allocate_part, build_outboard, covers, group_count, group_range, groups,
    load_installed, load_installed_from, read_at, truncate_wal, write_state_atomic,
    write_state_initial, Object, ObjectPaths, StateFile,
};

pub const GROUP_SIZE: u64 = 16 * 1024;
const FORMAT_VERSION: u32 = 2;
pub const FREE_SPACE_RESERVE: u64 = 1024 * 1024 * 1024;
const CHECKPOINT_BYTES: u64 = 256 * 1024 * 1024;
const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(45);
const WAL_RECORD_LEN: usize = 16;
/// The folder inside a store where the main process lays out the objects the
/// player publishes, as `<hex>.pack`; [`PackStore::adopt`] takes them from
/// there. A store never loads a folder, so what lies here is not served.
pub const STAGING_DIR: &str = "staging";

/// BLAKE3 object identity used by manifests and iroh-blobs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ObjectId(pub [u8; 32]);

impl ObjectId {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
    pub fn hex(&self) -> String {
        blake3::Hash::from_bytes(self.0).to_hex().to_string()
    }
}

impl std::fmt::Display for ObjectId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.hex())
    }
}

impl std::str::FromStr for ObjectId {
    type Err = anyhow::Error;
    fn from_str(value: &str) -> Result<Self> {
        let hash = blake3::Hash::from_hex(value)
            .map_err(|error| anyhow::anyhow!("object id must be 32 bytes in hex: {error}"))?;
        Ok(Self(*hash.as_bytes()))
    }
}

impl From<blake3::Hash> for ObjectId {
    fn from(value: blake3::Hash) -> Self {
        Self(*value.as_bytes())
    }
}

/// Half-open byte range `[start, end)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

impl ByteRange {
    pub fn new(start: u64, end: u64) -> Result<Self> {
        ensure!(start < end, "range must be non-empty");
        Ok(Self { start, end })
    }
    pub fn len(self) -> u64 {
        self.end - self.start
    }
    pub fn is_empty(self) -> bool {
        self.start >= self.end
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ObjectState {
    Partial,
    Complete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectStatus {
    pub id: ObjectId,
    pub size: u64,
    pub generation: u64,
    pub state: ObjectState,
    pub verified_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationReport {
    pub id: ObjectId,
    pub size: u64,
    pub valid_ranges: Vec<ByteRange>,
    pub corrupt_ranges: Vec<ByteRange>,
    pub missing_ranges: Vec<ByteRange>,
    pub state: ObjectState,
}

#[derive(Clone)]
pub struct PackStore {
    /// The cache of every root with its read-only library; the first one is
    /// the root of `staging` and of an object nobody placed.
    roots: Arc<Vec<(PathBuf, Option<PathBuf>)>>,
    /// When set (always in `net_role`), `.slices` maps are confined to these
    /// `<library>/common` directories.
    common_roots: Arc<Option<Vec<PathBuf>>>,
    /// The root a new object goes to ([`Self::place`]), until it is registered.
    placements: Arc<Mutex<HashMap<ObjectId, usize>>>,
    free_space_reserve: u64,
    objects: Arc<Mutex<HashMap<ObjectId, Arc<Slot>>>>,
    /// Per-object creation gates so `register` and `adopt_in` run disk I/O
    /// outside the global `objects` table lock without racing each other for
    /// the same `ObjectId`.
    creating: Arc<Mutex<HashMap<ObjectId, Arc<Mutex<()>>>>>,
    /// Bytes reserved by in-flight `register` calls per cache root until the
    /// new `Slot` enters `objects` (prevents parallel sparse overcommit).
    inflight_alloc: Arc<Mutex<HashMap<PathBuf, u64>>>,
}

struct Slot {
    /// Cache root owning this object's `.part`/`.pack` files (immutable).
    root: PathBuf,
    /// Whether this slot's `.part` file is sparse on disk (unwritten bytes are
    /// not yet deducted from OS `available_space`).
    part_sparse: AtomicBool,
    object: Mutex<Object>,
    /// Snapshot published after every change of the object.
    status: watch::Sender<Snapshot>,
}

/// RAII per-object mutex gate shared by `register` and `adopt_in`.
struct CreateGate {
    table: Arc<Mutex<HashMap<ObjectId, Arc<Mutex<()>>>>>,
    id: ObjectId,
    gate: Arc<Mutex<()>>,
}

impl CreateGate {
    fn new(table: &Arc<Mutex<HashMap<ObjectId, Arc<Mutex<()>>>>>, id: ObjectId) -> Self {
        let gate = {
            let mut map = lock(table);
            map.entry(id)
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        Self {
            table: table.clone(),
            id,
            gate,
        }
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        lock(&self.gate)
    }
}

impl Drop for CreateGate {
    fn drop(&mut self) {
        let mut map = lock(&self.table);
        if map
            .get(&self.id)
            .is_some_and(|current| Arc::ptr_eq(current, &self.gate) && Arc::strong_count(current) == 2)
        {
            map.remove(&self.id);
        }
    }
}

/// RAII reservation in `PackStore::inflight_alloc` held across disk allocation
/// until the new `Slot` is inserted into `objects` or creation fails.
struct AllocReservation {
    table: Arc<Mutex<HashMap<PathBuf, u64>>>,
    root: PathBuf,
    bytes: u64,
}

impl Drop for AllocReservation {
    fn drop(&mut self) {
        let mut map = lock(&self.table);
        if let Some(entry) = map.get_mut(&self.root) {
            *entry = entry.saturating_sub(self.bytes);
            if *entry == 0 {
                map.remove(&self.root);
            }
        }
    }
}

/// Status and verified ranges of an object: readers never take its mutex,
/// so a long seal or `validate` does not hold them up (§5).
#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
    pub status: ObjectStatus,
    pub ranges: Arc<Vec<ByteRange>>,
}

impl PackStore {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        Self::open_with_library(root, None)
    }

    /// Like `open`; sealed objects missing from the cache are looked up in
    /// the read-only `library`.
    pub fn open_with_library(root: impl Into<PathBuf>, library: Option<PathBuf>) -> Result<Self> {
        Self::open_roots(vec![(root.into(), library)])
    }

    /// A store of several roots, each a cache with its read-only library
    /// (the role's: one per library folder of the player). An object found
    /// in two caches is taken from the first.
    pub fn open_roots(roots: Vec<(PathBuf, Option<PathBuf>)>) -> Result<Self> {
        Self::open_roots_inner(roots, None)
    }

    /// Like [`Self::open_roots`], confining `.slices` maps to `common_roots`.
    pub fn open_roots_with_common(
        roots: Vec<(PathBuf, Option<PathBuf>)>,
        common_roots: Vec<PathBuf>,
    ) -> Result<Self> {
        Self::open_roots_inner(roots, Some(common_roots))
    }

    fn open_roots_inner(
        roots: Vec<(PathBuf, Option<PathBuf>)>,
        common_roots: Option<Vec<PathBuf>>,
    ) -> Result<Self> {
        ensure!(!roots.is_empty(), "PackStore needs a root");
        let libraries: Vec<PathBuf> = roots
            .iter()
            .filter_map(|(_, library)| library.clone())
            .collect();
        let mut objects = HashMap::new();
        for (root, _) in &roots {
            open_root(root, &libraries, common_roots.as_deref(), &mut objects)?;
        }
        Ok(Self {
            roots: Arc::new(roots),
            common_roots: Arc::new(common_roots),
            placements: Default::default(),
            free_space_reserve: FREE_SPACE_RESERVE,
            objects: Arc::new(Mutex::new(objects)),
            creating: Default::default(),
            inflight_alloc: Default::default(),
        })
    }

    /// A new object `id` goes to the root `root` (its place in
    /// [`Self::open_roots`]); an object the store holds already stays where
    /// it is.
    pub fn place(&self, id: ObjectId, root: u32) -> Result<()> {
        let root = root as usize;
        ensure!(root < self.roots.len(), "the store has no root {root}");
        lock(&self.placements).insert(id, root);
        Ok(())
    }

    /// Override the extra free-space reserve. Production uses 1 GiB.
    pub fn with_free_space_reserve(mut self, bytes: u64) -> Self {
        self.free_space_reserve = bytes;
        self
    }
    /// The first root: the one of `staging`.
    pub fn root(&self) -> &Path {
        &self.roots[0].0
    }
    /// The download-cache root that owns `id` (from `place` or an existing
    /// slot), falling back to the default root.
    pub(crate) fn root_for(&self, id: ObjectId) -> PathBuf {
        if let Some(root) = lock(&self.placements).get(&id).copied() {
            if let Some((path, _)) = self.roots.get(root) {
                return path.clone();
            }
        }
        if let Ok(slot) = self.slot(id) {
            return slot.root.clone();
        }
        self.roots[0].0.clone()
    }
    /// The library of the first root.
    fn library(&self) -> Option<&Path> {
        self.roots[0].1.as_deref()
    }
    /// Read-only library pack directories of every root.
    fn libraries(&self) -> Vec<PathBuf> {
        self.roots
            .iter()
            .filter_map(|(_, library)| library.clone())
            .collect()
    }

    fn common_roots(&self) -> Option<&[PathBuf]> {
        (*self.common_roots).as_deref()
    }

    /// Whether `id` has a valid installed backing (`.pack` or `.slices`) in
    /// any configured library directory.
    pub(crate) fn has_installed_source(&self, id: ObjectId) -> bool {
        load_installed_from(&self.libraries(), self.common_roots(), id, None).is_ok()
    }

    /// Whether `id` is available locally either in an installed library (`.pack`
    /// or `.slices`) or as a live complete object in the download cache.
    pub(crate) fn has_base_source(&self, id: ObjectId) -> bool {
        self.has_installed_source(id) || self.has_complete_data(id, |_| true)
    }

    fn live_complete_size(&self, id: ObjectId) -> Option<u64> {
        let slot = self.slot(id).ok()?;
        let status = slot.status.borrow().status.clone();
        if status.state != ObjectState::Complete {
            return None;
        }
        let stale = {
            let object = lock(&slot.object);
            object
                .installed
                .as_ref()
                .is_some_and(|src| !src.is_accessible(status.size))
        };
        if stale {
            self.discard(id, &slot, |object| object.installed.is_some());
            return None;
        }
        Some(status.size)
    }

    /// Whether `id` is complete with a size accepted by `size_ok` AND its
    /// backing data can still be opened. If an installed copy (`.pack` or
    /// `.slices`) was deleted or damaged externally, evicts the stale slot so a
    /// download can re-fetch cleanly instead of deadlocking.
    pub(crate) fn has_complete_data(
        &self,
        id: ObjectId,
        size_ok: impl FnOnce(u64) -> bool,
    ) -> bool {
        self.live_complete_size(id).is_some_and(size_ok)
    }

    /// Objects known to this store, complete or not.
    pub fn objects(&self) -> Vec<ObjectId> {
        lock(&self.objects).keys().copied().collect()
    }

    /// Registers the object and preallocates its `.part` (§5) before any
    /// group is fetched; for a known partial object only the preallocation
    /// is repeated, which is instant once done.
    pub fn create(&self, id: ObjectId, size: u64) -> Result<ObjectStatus> {
        let status = self.register(id, size)?;
        let slot = self.slot(id)?;
        let mut object = lock(&slot.object);
        if object.state.state == ObjectState::Partial {
            object.preallocate()?;
            slot.part_sparse.store(object.part_sparse, Ordering::Release);
        }
        Ok(status)
    }

    /// A size binds the store only when the hash tree proved it: a complete
    /// object and one with a verified group refuse another size. A partial
    /// object without a verified group was registered on somebody's word
    /// (sizes come from publishers), so a request with another size drops it
    /// and registers the object anew.
    fn register(&self, id: ObjectId, size: u64) -> Result<ObjectStatus> {
        if let Ok(slot) = self.slot(id) {
            let status = slot.status.borrow().status.clone();
            if status.size == size {
                return Ok(status);
            }
        }
        let gate = CreateGate::new(&self.creating, id);
        let _create_guard = gate.lock();
        if let Ok(slot) = self.slot(id) {
            let status = slot.status.borrow().status.clone();
            if status.size == size {
                return Ok(status);
            }
            let unproven = |object: &Object| {
                object.state.state == ObjectState::Partial && object.state.verified_count() == 0
            };
            ensure!(
                self.discard(id, &slot, unproven),
                "object already exists with different shape"
            );
        }
        let placed = lock(&self.placements).get(&id).copied().unwrap_or(0);
        let root = self.roots[placed].0.clone();
        let outboard_size = BaoTree::new(size, IROH_BLOCK_SIZE).outboard_size();
        let _alloc = self.ensure_capacity(&root, size.saturating_add(outboard_size))?;
        // Files of an object outside the table are orphans and are replaced.
        let paths = ObjectPaths::new(&root, id);
        let created = (|| -> Result<Object> {
            let part_sparse = allocate_part(&paths.part, size)?;
            allocate_fast(&paths.obao, outboard_size)?;
            let mut object = Object::new(
                paths.clone(),
                StateFile {
                    version: FORMAT_VERSION,
                    id,
                    size,
                    generation: 1,
                    state: ObjectState::Partial,
                    verified: vec![0; group_count(size).div_ceil(64) as usize],
                },
            );
            object.part_sparse = part_sparse;
            object.preallocated = part_sparse;
            write_state_initial(&object.paths.state, &object.state)?;
            File::create(&object.paths.wal)?;
            Ok(object)
        })();
        let object = match created {
            Ok(object) => object,
            Err(error) => {
                paths.remove_all();
                return Err(error);
            }
        };
        let status = object.status();
        let mut objects = lock(&self.objects);
        if let Some(slot) = objects.get(&id) {
            let existing = slot.status.borrow().status.clone();
            ensure!(
                existing.size == size,
                "object already exists with different shape"
            );
            return Ok(existing);
        }
        objects.insert(id, Arc::new(Slot::new(root, object)));
        lock(&self.placements).remove(&id);
        Ok(status)
    }

    /// Status snapshot: no disk I/O and no wait for a write, seal or
    /// `validate` of the object.
    pub fn status(&self, id: ObjectId) -> Result<ObjectStatus> {
        Ok(self.slot(id)?.status.borrow().status.clone())
    }

    /// Snapshots of `id`, the current one first; the channel closes when the
    /// object leaves the store.
    pub(crate) fn subscribe(&self, id: ObjectId) -> Result<watch::Receiver<Snapshot>> {
        Ok(self.slot(id)?.status.subscribe())
    }

    /// Verified byte ranges from the snapshot: no disk I/O, no object lock.
    pub fn verified_ranges(&self, id: ObjectId) -> Result<Vec<ByteRange>> {
        Ok(self.slot(id)?.status.borrow().ranges.to_vec())
    }

    /// Write a verified, group-aligned range; the file is not read back.
    pub fn write_range(&self, id: ObjectId, offset: u64, bytes: &[u8]) -> Result<ObjectStatus> {
        ensure!(!bytes.is_empty(), "cannot write an empty range");
        self.write(id, None, &[], offset, bytes)
    }

    /// Write bao-verified groups together with their parent nodes, given as
    /// pre-order outboard indices. The parents make the verified ranges of a
    /// partial object servable through `ExportBao`. A write that arrives after
    /// another source completed the object is ignored. `size` is the size the
    /// groups were verified under: an object registered anew with another
    /// size since then takes none of them.
    pub fn write_bao(
        &self,
        id: ObjectId,
        size: u64,
        parents: &[(u64, [u8; 64])],
        offset: u64,
        bytes: &[u8],
    ) -> Result<ObjectStatus> {
        self.write(id, Some(size), parents, offset, bytes)
    }

    fn write(
        &self,
        id: ObjectId,
        size: Option<u64>,
        parents: &[(u64, [u8; 64])],
        offset: u64,
        bytes: &[u8],
    ) -> Result<ObjectStatus> {
        let slot = self.slot(id)?;
        let mut object = lock(&slot.object);
        ensure!(
            object.is_current(size.unwrap_or(object.state.size)),
            "object {id} was removed or registered anew with another size"
        );
        if object.state.state == ObjectState::Complete {
            return Ok(object.status());
        }
        if !parents.is_empty() {
            object.write_parents(parents)?;
        }
        let written = if bytes.is_empty() {
            Ok(())
        } else {
            object.write(offset, bytes)
        };
        slot.publish(&object);
        written.map(|()| object.status())
    }

    /// Local read (main reads sealed objects; tests). Peers get data only
    /// through bao, which serves verified ranges.
    pub fn read_range(&self, id: ObjectId, range: ByteRange) -> Result<Vec<u8>> {
        ensure!(range.start < range.end, "requested range must not be empty");
        // The handle is opened under the object lock, so a concurrent seal or
        // repair rename cannot race the open; the read itself runs unlocked.
        let mut file = {
            let slot = self.slot(id)?;
            let object = lock(&slot.object);
            ensure!(
                range.end <= object.state.size,
                "read range exceeds object size"
            );
            object.open_data()?
        };
        let mut out = vec![0u8; range.len() as usize];
        read_at(&mut file, range.start, &mut out)?;
        Ok(out)
    }

    /// Full recheck ("Проверить файлы"): verified groups are rechecked with
    /// `valid_ranges` against the bao tree; corrupted groups leave the map.
    /// The map changes only after the step that can fail: an error leaves the
    /// object as it was, never "complete with holes".
    pub fn validate(&self, id: ObjectId) -> Result<ValidationReport> {
        let slot = self.slot(id)?;
        let mut object = lock(&slot.object);
        let size = object.state.size;
        let valid = match object.valid_ranges(&ChunkRanges::all()) {
            Ok(valid) => valid,
            Err(error) => {
                // An installed `.pack` or `.slices` disappeared on disk (e.g.
                // cancelled materialization or deleted game file): evict the
                // stale cache slot so the next download fetches cleanly.
                let is_installed = object.installed.is_some();
                drop(object);
                if is_installed {
                    self.discard(id, &slot, |object| object.installed.is_some());
                }
                return Err(error);
            }
        };
        let mut valid_ranges = Vec::new();
        let mut corrupt_ranges = Vec::new();
        let mut missing_ranges = Vec::new();
        for index in 0..group_count(size) {
            let range = group_range(index, size);
            if !object.state.is_verified(index) {
                missing_ranges.push(range);
            } else if covers(&valid, range) {
                valid_ranges.push(range);
            } else {
                corrupt_ranges.push(range);
            }
        }
        let repaired = (|| {
            if corrupt_ranges.is_empty() {
                return Ok(());
            }
            ensure!(
                object.installed.is_none(),
                "installed pack {id} is damaged; reinstall the game"
            );
            if object.state.state == ObjectState::Complete {
                // The outboard was built from data whose root matched, so it
                // stays valid and keeps the remaining verified ranges servable.
                object.close_handles();
                fs::rename(&object.paths.pack, &object.paths.part)?;
                object.state.state = ObjectState::Partial;
            }
            for range in &corrupt_ranges {
                for index in groups(*range) {
                    object.state.set_verified(index, false);
                }
            }
            object.checkpoint()
        })();
        slot.publish(&object);
        repaired.map(|()| ValidationReport {
            id,
            size,
            valid_ranges,
            corrupt_ranges,
            missing_ranges,
            state: object.state.state,
        })
    }

    /// §5 `import_partial` for an update. `outboard` is the complete bao tree
    /// of `id` from a peer and is used only when every node chains to the
    /// root. Each of `pieces` is copied from its installed pack of the
    /// library into the new `.part`; a 16 KiB group the pieces cover whole
    /// and the tree confirms counts as verified, the swarm fetches the rest.
    /// A piece is a hint: one whose pack is not installed or is shorter, or
    /// that does not fit the object, is skipped, and one with other bytes
    /// verifies nothing. The map changes once, after the last piece: a kill
    /// before that leaves an object without verified groups, and the import
    /// runs again. An object whose map is already in use is left as it is.
    pub fn import_partial(
        &self,
        id: ObjectId,
        size: u64,
        pieces: &[BasePiece],
        outboard: &Path,
    ) -> Result<ObjectStatus> {
        let tree = BaoTree::new(size, IROH_BLOCK_SIZE);
        ensure!(
            fs::metadata(outboard)?.len() == tree.outboard_size(),
            "bao tree size does not match the object"
        );
        if tree.blocks() > 1 {
            let candidate = PreOrderOutboard {
                root: blake3::Hash::from_bytes(id.0),
                tree,
                data: File::open(outboard)?,
            };
            let mut chained = ChunkRanges::empty();
            for range in valid_outboard_ranges(candidate, &ChunkRanges::all()) {
                chained |= ChunkRanges::from(range?);
            }
            ensure!(
                chained == ChunkRanges::from(ChunkNum(0)..tree.chunks()),
                "bao tree does not match the object root"
            );
        }
        // The copy below writes the file; no preallocation first.
        self.register(id, size)?;
        let slot = self.slot(id)?;
        let mut object = lock(&slot.object);
        ensure!(
            object.is_current(size),
            "object {id} was removed or registered anew with another size"
        );
        if object.state.state == ObjectState::Complete || object.state.verified_count() > 0 {
            return Ok(object.status());
        }
        object.close_handles();
        fs::copy(outboard, &object.paths.obao)?;
        let covered = self.copy_pieces(id, pieces, &object.paths.part, size)?;
        if !covered.is_empty() {
            for range in object.valid_ranges(&covered)? {
                for index in groups(range) {
                    object.state.set_verified(index, true);
                }
            }
        }
        let sealed = if object.state.all_verified() {
            object.seal().and_then(|sealed| {
                ensure!(sealed, "imported object root does not match ObjectId");
                Ok(())
            })
        } else {
            object.checkpoint()
        };
        slot.publish(&object);
        sealed.map(|()| object.status())
    }

    /// Copies the pieces that can be taken into `part`, the data file of an
    /// object of `size` bytes, and returns the 16 KiB groups they cover
    /// whole (the last group of the object ends at `size`).
    fn copy_pieces(
        &self,
        id: ObjectId,
        pieces: &[BasePiece],
        part: &Path,
        size: u64,
    ) -> Result<ChunkRanges> {
        let mut part = OpenOptions::new().write(true).open(part)?;
        // The source of the previous piece stays open: pieces of one pack
        // come in runs. `None`: that pack is not installed.
        let mut source: Option<(ObjectHash, Option<(ObjectData, u64)>)> = None;
        let mut written = Vec::new();
        for piece in pieces {
            if piece.pack == id.0 {
                continue;
            }
            let ends = piece
                .to
                .checked_add(piece.len)
                .zip(piece.from.checked_add(piece.len));
            let Some((end, source_end)) = ends.filter(|(end, _)| piece.len > 0 && *end <= size)
            else {
                continue;
            };
            if source.as_ref().map(|(pack, _)| *pack) != Some(piece.pack) {
                let opened = self
                    .base_pack_data(ObjectId::from_bytes(piece.pack))
                    .and_then(|data| {
                        let len = data.len().ok()?;
                        Some((data, len))
                    });
                source = Some((piece.pack, opened));
            }
            let Some((_, Some((file, len)))) = &mut source else {
                continue;
            };
            if source_end > *len {
                continue;
            }
            file.seek(SeekFrom::Start(piece.from))?;
            part.seek(SeekFrom::Start(piece.to))?;
            let copied = std::io::copy(&mut (&mut *file).take(piece.len), &mut part)?;
            // A source that ended early left a hole: its groups do not count.
            if copied == piece.len {
                written.push(ByteRange {
                    start: piece.to,
                    end,
                });
            }
        }
        drop(part);
        // Groups inside one run of touching pieces, whatever their sources.
        written.sort_by_key(|range| range.start);
        let mut covered = ChunkRanges::empty();
        let mut runs = written.into_iter().peekable();
        while let Some(mut run) = runs.next() {
            while let Some(next) = runs.next_if(|next| next.start <= run.end) {
                run.end = run.end.max(next.end);
            }
            let first = run.start.div_ceil(GROUP_SIZE);
            let last = match run.end == size {
                true => group_count(size),
                false => run.end / GROUP_SIZE,
            };
            if first < last {
                covered |= ChunkRanges::from(
                    ChunkNum::full_chunks(first * GROUP_SIZE)
                        ..ChunkNum::chunks((last * GROUP_SIZE).min(size)),
                );
            }
        }
        Ok(covered)
    }

    /// The main process moved this sealed object into the library
    /// (`InstallCommitted`): it is served from there read-only from now on.
    /// Returns `false` for an object this store does not know.
    pub fn commit_install(&self, id: ObjectId) -> Result<bool> {
        let libraries = self.libraries();
        ensure!(!libraries.is_empty(), "PackStore has no library");
        let Ok(slot) = self.slot(id) else {
            return Ok(false);
        };
        let mut object = lock(&slot.object);
        ensure!(
            object.state.state == ObjectState::Complete,
            "cannot install a partial object"
        );
        object.installed = Some(load_installed_from(
            &libraries,
            self.common_roots(),
            id,
            Some(object.state.size),
        )?);
        Ok(true)
    }

    /// Takes object `id` of `size` bytes from the `staging` folder of this
    /// store into the store, while it serves and downloads.
    /// - What the caller says is not believed: `staging/<hex>.pack` must be a
    ///   plain file of `size` bytes, and its BLAKE3, computed here in one
    ///   streamed pass that also builds the bao tree, must be `id`. Nothing
    ///   else of the folder is read.
    /// - The checked files move into the store by renames and the object
    ///   enters the table as an object does when the store opens
    ///   ([`restore`]); a partial object of the same id gives way.
    /// - An object the store already holds complete is taken without work.
    ///
    /// A refusal leaves the table as it was; its detail goes to the log.
    pub fn adopt(&self, id: ObjectId, size: u64) -> std::result::Result<(), Refusal> {
        self.adopt_in(0, id, size)
    }

    /// Like [`Self::adopt`], taking `id` from `staging` of root `root` into
    /// that same root (its place in [`Self::open_roots`]).
    pub fn adopt_in(&self, root: u32, id: ObjectId, size: u64) -> std::result::Result<(), Refusal> {
        let Some((store_root, _)) = self.roots.get(root as usize) else {
            return Err(Refusal::Store);
        };
        let refuse = |reason: Refusal, detail: &dyn std::fmt::Display| {
            eprintln!("PackStore: object {id} not adopted: {reason:?}: {detail}");
            reason
        };
        let accept_held = |held_size: u64| match held_size == size {
            true => Ok(()),
            false => Err(refuse(Refusal::WrongSize, &held_size)),
        };
        if let Some(held_size) = self.live_complete_size(id) {
            return accept_held(held_size);
        }
        let staged = ObjectPaths::new(&store_root.join(STAGING_DIR), id);
        let plain = match dodged_package::link_free(&staged.pack) {
            Ok(Some(meta)) if meta.is_file() => meta,
            Ok(Some(_)) => return Err(refuse(Refusal::NotAFile, &"not a regular file")),
            Ok(None) => return Err(refuse(Refusal::Missing, &"missing staged pack")),
            Err(error) => return Err(refuse(Refusal::NotAFile, &error)),
        };
        if plain.len() != size {
            return Err(refuse(Refusal::WrongSize, &plain.len()));
        }
        // The tree and the map are this store's own: what lies beside the
        // data file is replaced unread.
        let checked = (|| {
            for other in [&staged.state, &staged.part, &staged.wal, &staged.obao] {
                match fs::remove_file(other) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                        return Err(error.into())
                    }
                    _ => {}
                }
            }
            let data = File::open(&staged.pack)?;
            ensure!(data.metadata()?.len() == size, "the file changed its size");
            if !build_outboard(data, size, &staged.obao, id)? {
                return Ok(false);
            }
            let mut state = StateFile {
                version: FORMAT_VERSION,
                id,
                size,
                generation: 1,
                state: ObjectState::Complete,
                verified: vec![0; group_count(size).div_ceil(64) as usize],
            };
            (0..group_count(size)).for_each(|index| state.set_verified(index, true));
            write_state_atomic(&staged.state, &state)?;
            truncate_wal(&staged.wal)?;
            Ok(true)
        })();
        match checked {
            Ok(true) => {}
            Ok(false) => return Err(refuse(Refusal::WrongHash, &"BLAKE3 of the file")),
            Err(error) => return Err(refuse(Refusal::Store, &format!("{error:#}"))),
        }
        // Serialize against any concurrent `register` for the same `ObjectId`
        // so staged renames cannot collide with `.part`/`.obao`/`.state` writes.
        let gate = CreateGate::new(&self.creating, id);
        let _create_guard = gate.lock();
        // A download of the same object in flight: its partial files give
        // way, its writer writes nothing more (`discarded`).
        if let Ok(slot) = self.slot(id) {
            self.discard(id, &slot, |object| {
                object.state.state == ObjectState::Partial
            });
        }
        let mut objects = lock(&self.objects);
        if let Some(slot) = objects.get(&id).cloned() {
            // Completed or registered anew since the check above.
            let status = slot.status.borrow().status.clone();
            if status.state != ObjectState::Complete {
                return Err(refuse(Refusal::Busy, &"the object is being downloaded"));
            }
            drop(objects);
            if let Some(held_size) = self.live_complete_size(id) {
                return accept_held(held_size);
            }
            objects = lock(&self.objects);
            if let Some(slot) = objects.get(&id) {
                let status = slot.status.borrow().status.clone();
                if status.state == ObjectState::Complete {
                    return accept_held(status.size);
                }
                return Err(refuse(Refusal::Busy, &"the object is being downloaded"));
            }
        }
        let paths = ObjectPaths::new(store_root, id);
        // Files of an object outside the table are orphans and are replaced.
        paths.remove_all();
        let moved = (|| {
            for (from, to) in [
                (&staged.pack, &paths.pack),
                (&staged.obao, &paths.obao),
                (&staged.wal, &paths.wal),
                (&staged.state, &paths.state),
            ] {
                fs::rename(from, to)?;
            }
            restore(store_root, &self.libraries(), self.common_roots(), id)
        })();
        match moved {
            Ok(object) => {
                objects.insert(id, Arc::new(Slot::new(store_root.clone(), object)));
                Ok(())
            }
            Err(error) => {
                paths.remove_all();
                Err(refuse(Refusal::Store, &format!("{error:#}")))
            }
        }
    }

    /// For a layout in the `staging` folder of a store (what the main process
    /// opens to lay a release out): whether that store already holds `id`
    /// sealed with this size — its data (in the store or, installed, in the
    /// library this layout was opened with) and its map, as the store loads
    /// them — so the layout need not copy it. False for any other store.
    pub fn laid_out_for_holds(&self, id: ObjectId, size: u64) -> bool {
        let root = self.root();
        let staging = root.file_name().and_then(|name| name.to_str()) == Some(STAGING_DIR);
        let Some(store) = root.parent().filter(|_| staging) else {
            return false;
        };
        let paths = ObjectPaths::new(store, id);
        let sealed = |path: &PathBuf| {
            dodged_package::link_free(path)
                .ok()
                .flatten()
                .is_some_and(|file| file.is_file() && file.len() == size)
        };
        let installed = self.library().is_some_and(|dir| {
            sealed(&sealed_object_path(dir, id))
                || load_installed(&slices_object_path(dir, id), Some(size), self.common_roots())
                    .is_ok()
        });
        let state_ok = object::read_state(&paths.state).is_ok_and(|state| {
            state.state == ObjectState::Complete && state.id == id && state.size == size
        });
        let obao_ok = paths.obao.metadata().is_ok_and(|meta| {
            meta.is_file() && meta.len() == BaoTree::new(size, IROH_BLOCK_SIZE).outboard_size()
        });
        (sealed(&paths.pack) || installed) && state_ok && obao_ok
    }

    /// Opens an installed library copy of `id` whose exact byte size is `size`.
    pub(crate) fn open_installed(&self, id: ObjectId, size: u64) -> Result<ObjectData> {
        let libraries = self.libraries();
        let installed = load_installed_from(&libraries, self.common_roots(), id, Some(size))?;
        ObjectData::from_installed(&installed)
    }

    /// Opens the installed library copy of `id` (`.slices` or `.pack`) for reading.
    fn library_pack_data(&self, id: ObjectId) -> Option<ObjectData> {
        let libraries = self.libraries();
        let installed = load_installed_from(&libraries, self.common_roots(), id, None).ok()?;
        ObjectData::from_installed(&installed).ok()
    }

    /// Opens an installed library copy or complete cached object for `import_partial`.
    fn base_pack_data(&self, id: ObjectId) -> Option<ObjectData> {
        if let Some(data) = self.library_pack_data(id) {
            return Some(data);
        }
        let slot = self.slot(id).ok()?;
        let object = lock(&slot.object);
        (object.state.state == ObjectState::Complete)
            .then(|| object.open_data().ok())
            .flatten()
    }

    /// Forget an object and delete its cache files. An installed pack in the
    /// library belongs to the main process and is left alone.
    pub fn remove(&self, id: ObjectId) {
        if let Ok(slot) = self.slot(id) {
            self.discard(id, &slot, |_| true);
        }
    }

    /// Deletes the files of the object in `slot` and takes it out of the
    /// table, when `leaves` agrees; `false` when it does not.
    fn discard(
        &self,
        id: ObjectId,
        slot: &Arc<Slot>,
        leaves: impl FnOnce(&Object) -> bool,
    ) -> bool {
        // The wait for the object (a seal or `validate` may hold it) happens
        // without the table lock; the object leaves the table once its files
        // are gone, so a `register` in between cannot lose new files.
        {
            let mut object = lock(&slot.object);
            if !object.discarded {
                if !leaves(&object) {
                    return false;
                }
                object.close_handles();
                object.paths.remove_all();
                object.discarded = true;
            }
        }
        let mut objects = lock(&self.objects);
        if objects.get(&id).is_some_and(|now| Arc::ptr_eq(now, slot)) {
            objects.remove(&id);
        }
        true
    }

    /// Data and outboard handles for serving verified ranges with bao, also of
    /// a partial object. A sealed object always has its complete outboard.
    pub fn open_bao(&self, id: ObjectId) -> Result<(ObjectData, File)> {
        let slot = self.slot(id)?;
        let object = lock(&slot.object);
        Ok((
            object.open_data()?,
            File::open(&object.paths.obao).context("object has no bao outboard")?,
        ))
    }

    fn slot(&self, id: ObjectId) -> Result<Arc<Slot>> {
        lock(&self.objects)
            .get(&id)
            .cloned()
            .with_context(|| format!("object {id} is not in PackStore"))
    }

    fn reserved_partial_bytes(&self, root: &Path) -> u64 {
        let slots: Vec<Arc<Slot>> = lock(&self.objects).values().cloned().collect();
        let mut reserved = 0u64;
        for slot in slots {
            if slot.root != root || !slot.part_sparse.load(Ordering::Acquire) {
                continue;
            }
            let status = slot.status.borrow().status.clone();
            if status.state == ObjectState::Partial {
                reserved = reserved.saturating_add(status.size.saturating_sub(status.verified_bytes));
            }
        }
        reserved
    }

    fn ensure_capacity(&self, root: &Path, size: u64) -> Result<AllocReservation> {
        let mut inflight = lock(&self.inflight_alloc);
        let pending = inflight.get(root).copied().unwrap_or(0);
        let available = available_space(root)
            .context("cannot query download-cache free space")?
            .saturating_sub(self.reserved_partial_bytes(root))
            .saturating_sub(pending);
        ensure!(
            available >= size.saturating_add(self.free_space_reserve),
            "insufficient disk space: need {} bytes plus reserve, have {}",
            size,
            available
        );
        *inflight.entry(root.to_path_buf()).or_insert(0) = pending.saturating_add(size);
        Ok(AllocReservation {
            table: self.inflight_alloc.clone(),
            root: root.to_path_buf(),
            bytes: size,
        })
    }
}

/// The objects of the cache `root` into `objects`: what a kill left without
/// a map is removed, each map is checked against its files ([`restore`]).
fn open_root(
    root: &Path,
    libraries: &[PathBuf],
    common_roots: Option<&[PathBuf]>,
    objects: &mut HashMap<ObjectId, Arc<Slot>>,
) -> Result<()> {
    fs::create_dir_all(root)?;
    let paths = fs::read_dir(root)?
        .map(|entry| Ok(entry?.path()))
        .collect::<Result<Vec<_>>>()?;
    // Cache files of an object without `.state` (a kill inside `create`)
    // and temporary trees (`*.obao.in` of `import_from_base`) are
    // orphans. A `.pack` is left alone: main may still take it.
    fn name(path: &Path) -> Option<(&str, &str)> {
        path.file_name()?.to_str()?.split_once('.')
    }
    let states = paths
        .iter()
        .filter_map(|path| name(path).filter(|(_, ext)| *ext == "state"))
        .map(|(stem, _)| stem.to_owned())
        .collect::<HashSet<_>>();
    for path in &paths {
        if let Some((stem, ext)) = name(path) {
            if stem.parse::<ObjectId>().is_ok()
                && (ext.ends_with(".obao.in")
                    || !states.contains(stem) && !matches!(ext, "state" | "pack"))
            {
                let _ = fs::remove_file(path);
            }
        }
    }
    for path in paths {
        if path.extension().and_then(|value| value.to_str()) != Some("state") {
            continue;
        }
        let id: ObjectId = path
            .file_stem()
            .and_then(|value| value.to_str())
            .context("PackStore state file name")?
            .parse()?;
        // A map with a bad checksum, an old format or a mismatched file
        // size is not trusted: the object is dropped and fetched again.
        // So is an object whose recovery fails: one bad object must not
        // keep the role from starting.
        if objects.contains_key(&id) {
            continue;
        }
        match restore(root, libraries, common_roots, id) {
            Ok(object) => objects.insert(id, Arc::new(Slot::new(root.to_path_buf(), object))),
            Err(error) => {
                eprintln!("PackStore: object {id} dropped: {error:#}");
                ObjectPaths::new(root, id).remove_all();
                continue;
            }
        };
    }
    Ok(())
}

/// An object of `root` as the store takes it into its table, at its opening
/// and from `adopt`: the map is read and checked against the files
/// ([`Object::load`]) and what the WAL names is checked again.
fn restore(
    root: &Path,
    libraries: &[PathBuf],
    common_roots: Option<&[PathBuf]>,
    id: ObjectId,
) -> Result<Object> {
    let mut object = Object::load(ObjectPaths::new(root, id), libraries, common_roots)?;
    object.recover()?;
    Ok(object)
}

/// Free space of the volume of `path`. Queries the directory itself: fs2's
/// Windows implementation resolves the volume root and queries C:\, which a
/// lowbox cannot access.
#[cfg(windows)]
pub fn available_space(path: &Path) -> std::io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let path = path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    let mut available = 0;
    if unsafe {
        GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(available)
}

#[cfg(not(windows))]
pub fn available_space(path: &Path) -> std::io::Result<u64> {
    fs2::available_space(path)
}

impl Slot {
    fn new(root: PathBuf, object: Object) -> Self {
        Self {
            root,
            part_sparse: AtomicBool::new(object.part_sparse),
            status: watch::Sender::new(Snapshot {
                status: object.status(),
                ranges: Arc::new(object.state.verified_ranges()),
            }),
            object: Mutex::new(object),
        }
    }

    /// The map changes only together with the status (verified bytes,
    /// state, generation), so the ranges are rebuilt only then.
    fn publish(&self, object: &Object) {
        let status = object.status();
        self.status.send_if_modified(|current| {
            if current.status == status {
                return false;
            }
            *current = Snapshot {
                status,
                ranges: Arc::new(object.state.verified_ranges()),
            };
            true
        });
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().expect("PackStore lock poisoned")
}

/// Test-only accounting of hashed payload bytes; a no-op in production.
#[inline(always)]
fn note_hashed(_bytes: usize) {
    #[cfg(test)]
    tests::HASHED.with(|counter| counter.set(counter.get() + _bytes as u64));
}

#[cfg(test)]
mod tests;
