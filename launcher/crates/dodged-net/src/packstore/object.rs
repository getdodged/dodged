//! One object of the PackStore on disk: its files, the map of verified groups
//! with its checkpoint and WAL, the seal and the recovery after a kill.
//! Data is hashed here once, on arrival; the seal checks only the tree root.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use anyhow::{bail, ensure, Context, Result};
use bao_tree::{
    io::{
        mixed::ReadBytesAt,
        outboard::PreOrderOutboard,
        sync::{valid_ranges, CreateOutboard, OutboardMut, ReadAt},
    },
    BaoTree, ChunkNum, ChunkRanges,
};
use bytes::Bytes;
use dodged_package::{ResolvedSlices, SlicesReader};
use serde::{Deserialize, Serialize};

use iroh_blobs::store::IROH_BLOCK_SIZE;

use super::{
    note_hashed, ByteRange, ObjectId, ObjectState, ObjectStatus, CHECKPOINT_BYTES,
    CHECKPOINT_INTERVAL, FORMAT_VERSION, GROUP_SIZE, WAL_RECORD_LEN,
};

#[derive(Clone, Debug)]
pub(super) enum Installed {
    File(PathBuf),
    Slices(Arc<ResolvedSlices>),
}

/// Read-only view of an object's bytes: either a single file (`.part`/`.pack`)
/// or ordered slices of installed game files (`.slices`).
pub struct ObjectData {
    inner: ObjectDataInner,
}

enum ObjectDataInner {
    File(File),
    Slices(SlicesReader<fn(&Path) -> io::Result<File>>),
}

pub(crate) fn open_shared_read(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
        };
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        let mut info = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "slice target is a reparse point",
            ));
        }
    }
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "installed object target is not a regular file",
        ));
    }
    Ok(file)
}

impl ObjectData {
    pub fn len(&self) -> io::Result<u64> {
        match &self.inner {
            ObjectDataInner::File(file) => Ok(file.metadata()?.len()),
            ObjectDataInner::Slices(reader) => Ok(reader.len()),
        }
    }

    pub fn is_empty(&self) -> io::Result<bool> {
        Ok(self.len()? == 0)
    }

    pub(super) fn from_installed(installed: &Installed) -> Result<Self> {
        match installed {
            Installed::File(path) => Ok(Self {
                inner: ObjectDataInner::File(open_shared_read(path)?),
            }),
            Installed::Slices(slices) => Ok(Self {
                inner: ObjectDataInner::Slices(SlicesReader::new(
                    slices.clone(),
                    open_shared_read as fn(&Path) -> io::Result<File>,
                )),
            }),
        }
    }
}

impl Installed {
    /// Whether the underlying `.pack` (matching `expected_size`) or every file
    /// referenced by `.slices` opens with `open_shared_read` and covers its byte range.
    pub(super) fn is_accessible(&self, expected_size: u64) -> bool {
        match self {
            Installed::File(path) => open_shared_read(path)
                .and_then(|file| file.metadata())
                .is_ok_and(|meta| meta.len() == expected_size),
            Installed::Slices(slices) => slices.verify_backing(open_shared_read),
        }
    }
}

impl ReadAt for ObjectData {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        match &self.inner {
            ObjectDataInner::File(file) => ReadAt::read_at(file, offset, buf),
            ObjectDataInner::Slices(reader) => reader.read_at(offset, buf),
        }
    }
}

impl ReadBytesAt for ObjectData {
    fn read_bytes_at(&self, offset: u64, size: usize) -> io::Result<Bytes> {
        let mut buf = vec![0u8; size];
        ReadAt::read_exact_at(self, offset, &mut buf)?;
        Ok(buf.into())
    }
}

impl Read for ObjectData {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &mut self.inner {
            ObjectDataInner::File(file) => file.read(buf),
            ObjectDataInner::Slices(reader) => reader.read(buf),
        }
    }
}

impl Seek for ObjectData {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        match &mut self.inner {
            ObjectDataInner::File(file) => file.seek(from),
            ObjectDataInner::Slices(reader) => reader.seek(from),
        }
    }
}

/// Validates and loads an installed copy (`<hex>.pack` or `<hex>.slices`).
/// When `expected_size` is `Some(size)`, verifies the total byte length equals it.
/// When `common_roots` is `Some(roots)`, confines `.slices` bases inside those roots.
pub(super) fn load_installed(
    path: &Path,
    expected_size: Option<u64>,
    common_roots: Option<&[PathBuf]>,
) -> Result<Installed> {
    if path.extension().and_then(|e| e.to_str()) == Some("slices") {
        let resolved = ResolvedSlices::load(path, expected_size, common_roots)?;
        Ok(Installed::Slices(Arc::new(resolved)))
    } else {
        let Some(meta) = dodged_package::link_free(path)? else {
            bail!("missing installed pack {}", path.display());
        };
        ensure!(meta.is_file(), "installed pack is not a file: {}", path.display());
        let len = meta.len();
        if let Some(expected) = expected_size {
            ensure!(
                len == expected,
                "installed pack size ({len}) does not match state ({expected})"
            );
        }
        Ok(Installed::File(path.to_path_buf()))
    }
}

/// Tries every candidate installed copy of `id` across `libraries` (`.slices`
/// first, then `.pack`), returning the first valid copy so a dangling `.slices`
/// falls back cleanly to a valid `.pack` or another library.
pub(super) fn load_installed_from(
    libraries: &[PathBuf],
    common_roots: Option<&[PathBuf]>,
    id: ObjectId,
    expected_size: Option<u64>,
) -> Result<Installed> {
    let mut last_err = None;
    for candidate in libraries
        .iter()
        .map(|dir| slices_object_path(dir, id))
        .chain(libraries.iter().map(|dir| sealed_object_path(dir, id)))
    {
        if !candidate.is_file() {
            continue;
        }
        match load_installed(&candidate, expected_size, common_roots) {
            Ok(installed) => return Ok(installed),
            Err(error) => last_err = Some(error),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("missing installed object {id}")))
}

pub(super) struct Object {
    pub(super) paths: ObjectPaths,
    pub(super) state: StateFile,
    /// Library copy of a sealed object after `InstallCommitted`: either a
    /// `.pack` file or a `.slices` map into materialized game files.
    pub(super) installed: Option<Installed>,
    /// The object left the store and its files are gone: a writer that still
    /// holds it writes nothing, the paths may belong to a new object.
    pub(super) discarded: bool,
    unsynced: u64,
    checkpointed: Instant,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct StateFile {
    pub(super) version: u32,
    pub(super) id: ObjectId,
    pub(super) size: u64,
    pub(super) generation: u64,
    pub(super) state: ObjectState,
    /// Bitmap of verified 16 KiB groups.
    pub(super) verified: Vec<u64>,
}

impl Object {
    pub(super) fn new(paths: ObjectPaths, state: StateFile) -> Self {
        Self {
            paths,
            state,
            installed: None,
            discarded: false,
            unsynced: 0,
            checkpointed: Instant::now(),
        }
    }

    /// Whether this is still the store's object of `size`: groups verified
    /// under one size are never written into an object of another.
    pub(super) fn is_current(&self, size: u64) -> bool {
        !self.discarded && self.state.size == size
    }

    /// The map is used only when its checksum, identity and file size agree.
    pub(super) fn load(
        paths: ObjectPaths,
        libraries: &[PathBuf],
        common_roots: Option<&[PathBuf]>,
    ) -> Result<Self> {
        let state = read_state(&paths.state)?;
        // A kill between the rename of a seal or `validate` and its
        // checkpoint leaves the data under the other name.
        let (expected, other) = match state.state {
            ObjectState::Partial => (&paths.part, &paths.pack),
            ObjectState::Complete => (&paths.pack, &paths.part),
        };
        if !expected.exists() && other.exists() {
            fs::rename(other, expected)?;
        }
        let mut object = Self::new(paths, state);
        if object.state.state == ObjectState::Complete && !object.paths.pack.exists() && !libraries.is_empty() {
            object.installed = Some(load_installed_from(
                libraries,
                common_roots,
                object.state.id,
                Some(object.state.size),
            )?);
        }
        if object.installed.is_none() {
            ensure!(
                fs::metadata(object.cache_data_path())?.len() == object.state.size,
                "PackStore data size does not match state for {}",
                object.state.id
            );
        }
        ensure!(
            fs::metadata(&object.paths.obao).map_or(0, |meta| meta.len())
                == BaoTree::new(object.state.size, IROH_BLOCK_SIZE).outboard_size(),
            "PackStore bao tree size does not match state for {}",
            object.state.id
        );
        Ok(object)
    }

    fn cache_data_path(&self) -> &Path {
        match self.state.state {
            ObjectState::Partial => &self.paths.part,
            ObjectState::Complete => &self.paths.pack,
        }
    }

    /// Installed data is opened share-read/deny-write (§5); share-delete lets
    /// the main process uninstall or compact it.
    pub(super) fn open_data(&self) -> Result<ObjectData> {
        if let (ObjectState::Complete, Some(installed)) = (self.state.state, &self.installed) {
            return ObjectData::from_installed(installed);
        }
        Ok(ObjectData {
            inner: ObjectDataInner::File(File::open(self.cache_data_path())?),
        })
    }

    pub(super) fn status(&self) -> ObjectStatus {
        ObjectStatus {
            id: self.state.id,
            size: self.state.size,
            generation: self.state.generation,
            state: self.state.state,
            verified_bytes: self.state.verified_bytes(),
        }
    }

    /// Byte ranges within `ranges` whose data matches the bao tree in `.obao`
    /// (`valid_ranges`, §5). Missing tree nodes leave their groups out.
    pub(super) fn valid_ranges(&self, ranges: &ChunkRanges) -> Result<Vec<ByteRange>> {
        let size = self.state.size;
        let outboard = PreOrderOutboard {
            root: blake3::Hash::from_bytes(self.state.id.0),
            tree: BaoTree::new(size, IROH_BLOCK_SIZE),
            data: OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .read(true)
                .open(&self.paths.obao)?,
        };
        valid_ranges(outboard, self.open_data()?, ranges)
            .into_iter()
            .map(|range| {
                let range = range?;
                Ok(ByteRange {
                    start: range.start.to_bytes(),
                    end: range.end.to_bytes().min(size),
                })
            })
            .collect()
    }

    /// Writes group-aligned bytes; the range is reserved in the WAL first.
    pub(super) fn write(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        ensure!(
            self.state.state == ObjectState::Partial,
            "object is already complete"
        );
        let end = offset
            .checked_add(bytes.len() as u64)
            .context("write range overflow")?;
        ensure!(end <= self.state.size, "write range exceeds object size");
        ensure!(
            offset.is_multiple_of(GROUP_SIZE)
                && (end.is_multiple_of(GROUP_SIZE) || end == self.state.size),
            "write range must align to 16 KiB groups"
        );
        append_wal(&self.paths.wal, ByteRange { start: offset, end })?;
        write_at(&self.paths.part, offset, bytes)?;
        let written = groups(ByteRange { start: offset, end });
        for index in written.clone() {
            self.state.set_verified(index, true);
        }
        self.unsynced += bytes.len() as u64;
        if self.state.all_verified() {
            if !self.seal()? {
                for index in written {
                    self.state.set_verified(index, false);
                }
                bail!("completed object root does not match ObjectId");
            }
        } else if self.unsynced >= CHECKPOINT_BYTES
            || self.checkpointed.elapsed() >= CHECKPOINT_INTERVAL
        {
            self.checkpoint()?;
        }
        Ok(())
    }

    /// Final root check, then seal and checkpoint. Returns `false` without
    /// changes when the root does not match.
    pub(super) fn seal(&mut self) -> Result<bool> {
        // Every group passed bao with its parents, so the tree is complete
        // when its root matches. Data written without the tree is hashed once.
        if !self.tree_root_matches()? {
            let data = File::open(&self.paths.part)?;
            if !build_outboard(data, self.state.size, &self.paths.obao, self.state.id)? {
                return Ok(false);
            }
        }
        fs::rename(&self.paths.part, &self.paths.pack)?;
        self.state.state = ObjectState::Complete;
        self.checkpoint()?;
        Ok(true)
    }

    /// Data and outboard → flush → new map generation → WAL truncated.
    pub(super) fn checkpoint(&mut self) -> Result<()> {
        // The role never opens library data for writing.
        if self.installed.is_none() {
            OpenOptions::new()
                .write(true)
                .open(self.cache_data_path())?
                .sync_data()?;
        }
        if let Ok(outboard) = OpenOptions::new().write(true).open(&self.paths.obao) {
            outboard.sync_data()?;
        }
        self.state.generation = self.state.generation.saturating_add(1);
        write_state_atomic(&self.paths.state, &self.state)?;
        truncate_wal(&self.paths.wal)?;
        self.unsynced = 0;
        self.checkpointed = Instant::now();
        Ok(())
    }

    /// Writes the last 4 KiB of `.part` back. NTFS zero-fills the file up to
    /// them once, here, and moves the valid data length to the end: no far
    /// write stalls the download later, and a full disk shows at once. A
    /// one-byte write does not do it (measured); repeated, it is instant.
    pub(super) fn preallocate(&self) -> Result<()> {
        let start = self.state.size.saturating_sub(4096);
        let mut tail = vec![0u8; (self.state.size - start) as usize];
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.paths.part)?;
        read_at(&mut file, start, &mut tail)?;
        file.seek(SeekFrom::Start(start))?;
        file.write_all(&tail)?;
        file.sync_data()?;
        Ok(())
    }

    /// The root of the tree in `.obao` (its first node) against the id.
    fn tree_root_matches(&self) -> Result<bool> {
        if BaoTree::new(self.state.size, IROH_BLOCK_SIZE).blocks() <= 1 {
            return Ok(false);
        }
        let mut pair = [0u8; 64];
        read_at(&mut File::open(&self.paths.obao)?, 0, &mut pair)?;
        let (left, right) = pair.split_at(32);
        let root = blake3::hazmat::merge_subtrees_root(
            left.try_into()?,
            right.try_into()?,
            blake3::hazmat::Mode::Hash,
        );
        Ok(root.as_bytes() == self.state.id.as_bytes())
    }

    /// Rechecks only the WAL ranges written after the last checkpoint, by
    /// `valid_ranges` against the bao tree.
    pub(super) fn recover(&mut self) -> Result<()> {
        let records = read_wal(&self.paths.wal)?;
        if records.is_empty() {
            return Ok(());
        }
        if self.state.state == ObjectState::Partial {
            let mut written = ChunkRanges::empty();
            for record in records.iter().filter(|record| record.start < record.end) {
                written |= ChunkRanges::from(
                    ChunkNum::full_chunks(record.start)..ChunkNum::chunks(record.end),
                );
            }
            let mut recovered = Vec::new();
            for range in self.valid_ranges(&written)? {
                for index in groups(range) {
                    if !self.state.is_verified(index) {
                        self.state.set_verified(index, true);
                        recovered.push(index);
                    }
                }
            }
            if self.state.all_verified() && !self.seal()? {
                for index in recovered {
                    self.state.set_verified(index, false);
                }
            }
        }
        self.checkpoint()
    }
}

impl StateFile {
    pub(super) fn is_verified(&self, index: u64) -> bool {
        self.verified[(index / 64) as usize] & (1 << (index % 64)) != 0
    }
    pub(super) fn set_verified(&mut self, index: u64, value: bool) {
        let word = &mut self.verified[(index / 64) as usize];
        let bit = 1u64 << (index % 64);
        if value {
            *word |= bit;
        } else {
            *word &= !bit;
        }
    }
    pub(super) fn verified_count(&self) -> u64 {
        self.verified
            .iter()
            .map(|word| u64::from(word.count_ones()))
            .sum()
    }
    pub(super) fn all_verified(&self) -> bool {
        self.size > 0 && self.verified_count() == group_count(self.size)
    }

    fn verified_bytes(&self) -> u64 {
        let count = group_count(self.size);
        let mut bytes = self.verified_count() * GROUP_SIZE;
        if count > 0 && self.is_verified(count - 1) {
            bytes -= GROUP_SIZE - group_range(count - 1, self.size).len();
        }
        bytes
    }
    /// Runs of verified groups, read a bitmap word at a time.
    pub(super) fn verified_ranges(&self) -> Vec<ByteRange> {
        let (count, mut index) = (group_count(self.size), 0);
        let mut ranges: Vec<ByteRange> = Vec::new();
        while index < count {
            let word = self.verified[(index / 64) as usize] >> (index % 64);
            let verified = word & 1 == 1;
            let run = if verified {
                word.trailing_ones()
            } else {
                word.trailing_zeros()
            };
            let run = u64::from(run).min(64 - index % 64).min(count - index);
            if verified {
                let end = group_range(index + run - 1, self.size).end;
                match ranges.last_mut() {
                    Some(last) if last.end == index * GROUP_SIZE => last.end = end,
                    _ => ranges.push(ByteRange {
                        start: index * GROUP_SIZE,
                        end,
                    }),
                }
            }
            index += run;
        }
        ranges
    }
}

#[derive(Clone, Debug)]
pub(super) struct ObjectPaths {
    pub(super) state: PathBuf,
    pub(super) part: PathBuf,
    pub(super) pack: PathBuf,
    pub(super) wal: PathBuf,
    pub(super) obao: PathBuf,
}

/// Path of a sealed object inside a PackStore root. The main process only
/// reads it (the release manifest) and checks the hash itself.
pub fn sealed_object_path(root: &Path, id: ObjectId) -> PathBuf {
    ObjectPaths::new(root, id).pack
}

/// Path of a slice-backed raw pack map (`<hex>.slices`) inside a library's
/// `packs` directory.
pub fn slices_object_path(root: &Path, id: ObjectId) -> PathBuf {
    root.join(format!("{}.slices", id.hex()))
}

/// The bytes of the sealed object `hash` of at most `limit` bytes, checked
/// against the hash; `None` when it is not there, is larger or is damaged.
pub fn sealed_object_bytes(root: &Path, hash: &[u8; 32], limit: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let path = sealed_object_path(root, ObjectId::from_bytes(*hash));
    let file = fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > limit {
        return None;
    }
    // The role may write this folder: a file grown after the size check is
    // read only up to the limit, and then refused (22.11).
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    (blake3::hash(&bytes).as_bytes() == hash).then_some(bytes)
}

/// Like [`sealed_object_bytes`], searching every directory in `roots` in order.
pub fn sealed_object_bytes_in(roots: &[PathBuf], hash: &[u8; 32], limit: u64) -> Option<Vec<u8>> {
    roots
        .iter()
        .find_map(|root| sealed_object_bytes(root, hash, limit))
}

/// Disk space object `id` already takes in the PackStore at `root`: its
/// preallocated partial file, or its sealed pack.
pub fn object_bytes_on_disk(root: &Path, id: ObjectId) -> u64 {
    let paths = ObjectPaths::new(root, id);
    let length = |path: &Path| fs::metadata(path).map_or(0, |file| file.len());
    length(&paths.part).max(length(&paths.pack))
}

impl ObjectPaths {
    pub(super) fn new(root: &Path, id: ObjectId) -> Self {
        let stem = id.hex();
        Self {
            state: root.join(format!("{stem}.state")),
            part: root.join(format!("{stem}.part")),
            pack: root.join(format!("{stem}.pack")),
            wal: root.join(format!("{stem}.wal")),
            obao: root.join(format!("{stem}.obao")),
        }
    }
    pub(super) fn remove_all(&self) {
        for path in [&self.state, &self.part, &self.pack, &self.wal, &self.obao] {
            let _ = fs::remove_file(path);
        }
    }
}

pub(super) fn group_count(size: u64) -> u64 {
    size.div_ceil(GROUP_SIZE)
}
/// Indices of the 16 KiB groups `range` touches.
pub(super) fn groups(range: ByteRange) -> std::ops::Range<u64> {
    range.start / GROUP_SIZE..range.end.div_ceil(GROUP_SIZE)
}
/// Whether sorted, disjoint `ranges` contain all of `range`.
pub(super) fn covers(ranges: &[ByteRange], range: ByteRange) -> bool {
    let next = ranges.partition_point(|candidate| candidate.end <= range.start);
    ranges
        .get(next)
        .is_some_and(|candidate| candidate.start <= range.start && range.end <= candidate.end)
}
pub(super) fn group_range(index: u64, size: u64) -> ByteRange {
    let start = index * GROUP_SIZE;
    ByteRange {
        start,
        end: (start + GROUP_SIZE).min(size),
    }
}

/// State file: postcard body followed by its BLAKE3 checksum.
pub(super) fn read_state(path: &Path) -> Result<StateFile> {
    let bytes = fs::read(path)?;
    ensure!(bytes.len() > 32, "PackStore state is truncated");
    let (body, checksum) = bytes.split_at(bytes.len() - 32);
    ensure!(
        blake3::hash(body).as_bytes() == checksum,
        "PackStore state checksum mismatch"
    );
    let state: StateFile = postcard::from_bytes(body)?;
    ensure!(
        state.version == FORMAT_VERSION,
        "unsupported PackStore state version {}",
        state.version
    );
    ensure!(
        state.verified.len() as u64 == group_count(state.size).div_ceil(64),
        "PackStore group map does not match object size"
    );
    Ok(state)
}
pub(super) fn write_state_atomic(path: &Path, state: &StateFile) -> Result<()> {
    let mut bytes = postcard::to_allocvec(state)?;
    let checksum = blake3::hash(&bytes);
    bytes.extend_from_slice(checksum.as_bytes());
    dodged_package::replace_file(path, &bytes)
}
/// WAL record: little-endian `start`, `end`. A torn tail record is ignored.
pub(super) fn append_wal(path: &Path, range: ByteRange) -> Result<()> {
    let mut record = [0u8; WAL_RECORD_LEN];
    record[..8].copy_from_slice(&range.start.to_le_bytes());
    record[8..].copy_from_slice(&range.end.to_le_bytes());
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(&record)?;
    Ok(())
}
fn read_wal(path: &Path) -> Result<Vec<ByteRange>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    Ok(bytes
        .chunks_exact(WAL_RECORD_LEN)
        .map(|record| ByteRange {
            start: u64::from_le_bytes(record[..8].try_into().expect("8 bytes")),
            end: u64::from_le_bytes(record[8..].try_into().expect("8 bytes")),
        })
        .collect())
}
pub(super) fn truncate_wal(path: &Path) -> Result<()> {
    File::create(path)?.sync_all()?;
    Ok(())
}
pub(super) fn read_at(file: &mut (impl Read + Seek), offset: u64, buffer: &mut [u8]) -> Result<()> {
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(buffer)?;
    Ok(())
}
/// A new file of `size` bytes; an orphan of the same name is replaced.
pub(super) fn allocate(path: &Path, size: u64) -> Result<()> {
    let file = File::create(path)?;
    file.set_len(size)?;
    file.sync_all()?;
    Ok(())
}
pub(super) fn write_at(path: &Path, offset: u64, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new().write(true).open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(bytes)?;
    Ok(())
}

/// Builds the pre-order outboard of `data` in a temporary file and moves it
/// to `obao` only when the computed root equals `id`.
pub(super) fn build_outboard(mut data: File, size: u64, obao: &Path, id: ObjectId) -> Result<bool> {
    let tree = BaoTree::new(size, IROH_BLOCK_SIZE);
    let tmp = obao.with_extension("obao.tmp");
    let outboard_file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(&tmp)?;
    outboard_file.set_len(tree.outboard_size())?;
    let mut outboard = PreOrderOutboard {
        root: blake3::hash(&[]),
        tree,
        data: outboard_file,
    };
    outboard.init_from(&mut data)?;
    note_hashed(size as usize);
    if outboard.root.as_bytes() != id.as_bytes() {
        drop(outboard);
        let _ = fs::remove_file(&tmp);
        return Ok(false);
    }
    outboard.sync()?;
    drop(outboard);
    fs::rename(&tmp, obao)?;
    Ok(true)
}
