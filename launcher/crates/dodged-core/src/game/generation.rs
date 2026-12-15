//! Files of one generation: materialized from the blocks of the release in
//! the packs of the library, every block and every file checked against its
//! declared hash, then verified against the manifest before every use.

use crate::{
    paths::{ensure_dir, reject_link},
    Paths,
};
use anyhow::{bail, ensure, Context, Result};
use dodged_package::{
    empty_hash, path_key, Block, Codec, Content, Hash, PackSlices, Package, PackageFile,
    ResolvedSlices, SlicesReader, MAX_BLOCK_BYTES,
};
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap},
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

use super::cleanup::remove_generation;
use super::{
    cancelled, join_relative, open_read, open_read_mode, profile_name, validate_ancestors, Layout,
    PreparationProgress, Ready, NATIVE,
};

/// How much of a tree [`verify_tree`] reads.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Check {
    /// Every byte: a tree found on disk, after preparing, and before a
    /// preparer runs.
    Whole,
    /// Before every launch and after materializing (the placer hashed each
    /// file already): every executable, and every byte of a small tree.
    Launch,
}

/// A tree up to this declared size is hashed whole at every launch too.
const SMALL_TREE: u64 = 64 * 1024 * 1024;

/// Pack-store side effects emitted during materialization so the caller can
/// synchronize the network role immediately.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PackEvent {
    /// Stream-deleted `.pack` files were replaced by `.slices` maps pointing at
    /// the newly committed generation; the role should `InstallCommitted` them.
    SlicesWritten(Vec<Hash>),
    /// `.pack` or `.slices` files were deleted during a failed/cancelled
    /// materialization or damaged-generation repair; the role should forget
    /// them (`RemoveObject`) so retry re-downloads cleanly.
    PacksDropped(Vec<Hash>),
}

#[cfg(test)]
pub(super) fn materialize(
    paths: &Paths,
    layout: &Layout,
    hash: &Hash,
    package: &Package,
    cancel: &AtomicBool,
) -> Result<PathBuf> {
    materialize_releasing(
        paths,
        layout,
        hash,
        package,
        None,
        &|_| false,
        &mut |_| {},
        cancel,
        &mut |_| {},
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn materialize_releasing(
    paths: &Paths,
    layout: &Layout,
    hash: &Hash,
    package: &Package,
    previous_manifest: Option<&Hash>,
    can_release: &dyn Fn(Hash) -> bool,
    on_pack_event: &mut dyn FnMut(PackEvent),
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(PreparationProgress),
) -> Result<PathBuf> {
    let payload_files = package.files();
    let old_code = previous_manifest
        .filter(|prev| *prev != hash)
        .map(|prev| layout.releases.join(hex::encode(prev)).join("files"))
        .filter(|dir| dir.is_dir() && validate_ancestors(dir).is_ok())
        .and_then(|dir| fs::canonicalize(dir).ok());
    let generation = layout.releases.join(hex::encode(hash));
    let code = generation.join("files");
    if generation.try_exists()? {
        if verify_tree(&code, payload_files, cancel, Check::Whole).is_ok() {
            #[cfg(windows)]
            let _ = dodged_roles::sandbox::inherit_parent_acl(&generation);
            return Ok(code);
        }
        cancelled(cancel)?;
        let dropped = drop_slices_for_generation(paths, &package.content, &code);
        if !dropped.is_empty() {
            on_pack_event(PackEvent::PacksDropped(dropped));
        }
        remove_generation(&layout.releases, &generation)?;
    }
    let stage = layout.work_dir("release-")?;
    let files = stage.path().join("files");
    ensure_dir(&files)?;
    // Only a speed-up: the launch grants the game the code folder itself, so
    // a failure here leaves that work to the first launch.
    let _ =
        dodged_roles::sandbox::pregrant_directory(&profile_name(NATIVE, &layout.key), &files, true);
    let (reused, reused_bytes) =
        copy_reusable_files(old_code.as_deref(), &files, payload_files, cancel, progress)?;
    let skip_blocks = reused_block_mask(payload_files, &reused, &package.content.blocks);
    let allow_release = paths.game_folders.contains_key(&layout.key);
    let total_bytes: u64 = payload_files.iter().map(|file| file.size).sum();
    let mut placer = Placer {
        root: &files,
        files: payload_files,
        reused: &reused,
        next_file: 0,
        active: None,
    };
    let content = &package.content;
    let mut released = Vec::new();
    let mut dropped_broken = Vec::new();
    let mut throttle = ProgressThrottle::start(
        "installing",
        "Распаковка файлов на диск…",
        reused_bytes,
        total_bytes,
        progress,
    );
    let work = (|| -> Result<()> {
        decoded(
            paths,
            content,
            0..content.blocks.len(),
            Some(&skip_blocks),
            &|pack_hash| allow_release && can_release(pack_hash),
            &mut released,
            &mut dropped_broken,
            cancel,
            &mut |chunk| match chunk {
                DecodeChunk::Data(bytes) => {
                    let written = placer.write(bytes)?;
                    throttle.add(written, progress);
                    Ok(())
                }
                DecodeChunk::Skip(bytes) => placer.skip(bytes),
            },
        )?;
        placer.finish()?;
        throttle.finish(progress);
        // The placer and copier hashed every file: check shape and executables now.
        drop(verify_tree(&files, payload_files, cancel, Check::Launch)?);
        if let Err(error) = fs::rename(stage.path(), &generation) {
            if !generation.try_exists()? {
                return Err(error.into());
            }
            drop(verify_tree(&code, payload_files, cancel, Check::Whole)?);
        }
        // `stage` lived in `runtime/work/` outside `common/`. On Windows NTFS a
        // same-volume rename preserves its source DACL instead of inheriting
        // `common/`'s read-only `DODGED.Net` ACE, which breaks `.slices` seeding
        // with `os error 5`. Propagate `releases/`'s inherited ACEs down.
        #[cfg(windows)]
        let _ = dodged_roles::sandbox::inherit_parent_acl(&generation);
        Ok(())
    })();
    if let Err(error) = work {
        let mut dropped: Vec<Hash> = released.into_iter().map(|(_, h)| h).collect();
        dropped.extend(dropped_broken);
        if !dropped.is_empty() {
            on_pack_event(PackEvent::PacksDropped(dropped));
        }
        return Err(error);
    }
    if !dropped_broken.is_empty() {
        on_pack_event(PackEvent::PacksDropped(dropped_broken));
    }
    if !released.is_empty() {
        let written = match write_released_slices(paths, layout, content, &code, &released) {
            Ok(written) => written,
            Err(error) => {
                on_pack_event(PackEvent::PacksDropped(
                    released.into_iter().map(|(_, h)| h).collect(),
                ));
                return Err(error);
            }
        };
        if !written.is_empty() {
            on_pack_event(PackEvent::SlicesWritten(written));
        }
    }
    Ok(code)
}

struct ProgressThrottle {
    phase: &'static str,
    label: &'static str,
    done: u64,
    total: u64,
    last_emit: Instant,
}

impl ProgressThrottle {
    fn start(
        phase: &'static str,
        label: &'static str,
        initial: u64,
        total: u64,
        progress: &mut dyn FnMut(PreparationProgress),
    ) -> Self {
        progress(PreparationProgress::counted(phase, label, initial, total));
        Self {
            phase,
            label,
            done: initial,
            total,
            last_emit: Instant::now(),
        }
    }

    fn add(&mut self, delta: u64, progress: &mut dyn FnMut(PreparationProgress)) {
        self.done = self.done.saturating_add(delta);
        if self.last_emit.elapsed() >= Duration::from_millis(120) {
            progress(PreparationProgress::counted(
                self.phase,
                self.label,
                self.done,
                self.total,
            ));
            self.last_emit = Instant::now();
        }
    }

    fn finish(self, progress: &mut dyn FnMut(PreparationProgress)) {
        progress(PreparationProgress::counted(
            self.phase,
            self.label,
            self.total,
            self.total,
        ));
    }
}

fn copy_verified_file(
    old_root: &Path,
    files_root: &Path,
    file: &PackageFile,
    buffer: &mut [u8],
    cancel: &AtomicBool,
) -> Result<bool> {
    let old_path = join_relative(old_root, &file.path);
    let Ok(mut src) = open_read(&old_path) else {
        return Ok(false);
    };
    if !src
        .metadata()
        .is_ok_and(|meta| meta.len() == file.size)
    {
        return Ok(false);
    }
    let target = join_relative(files_root, &file.path);
    ensure_dir(target.parent().context("missing native parent")?)?;
    let mut dst = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&target)?;
    let mut digest = blake3::Hasher::new();
    let mut copied = 0u64;
    let copy_res = (|| -> Result<bool> {
        loop {
            cancelled(cancel)?;
            let Ok(n) = src.read(buffer) else {
                return Ok(false);
            };
            if n == 0 {
                break;
            }
            dst.write_all(&buffer[..n])?;
            digest.update(&buffer[..n]);
            copied += n as u64;
        }
        Ok(copied == file.size && digest.finalize().as_bytes() == &file.blake3)
    })();
    match copy_res {
        Ok(true) => Ok(true),
        Ok(false) => {
            drop(dst);
            let _ = fs::remove_file(&target);
            Ok(false)
        }
        Err(err) => {
            drop(dst);
            let _ = fs::remove_file(&target);
            Err(err)
        }
    }
}

/// Single-pass copy of unchanged payload files from `old_code` into `files_root`,
/// verifying ancestors, reparse/link freedom, size, and BLAKE3 digest in one read.
fn copy_reusable_files(
    old_code: Option<&Path>,
    files_root: &Path,
    payload_files: &[PackageFile],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(PreparationProgress),
) -> Result<(Vec<bool>, u64)> {
    let mut reused = vec![false; payload_files.len()];
    let Some(old_root) = old_code else {
        return Ok((reused, 0));
    };
    let total_bytes: u64 = payload_files.iter().map(|file| file.size).sum();
    let mut throttle = ProgressThrottle::start(
        "verifying",
        "Проверка файлов на диске…",
        0,
        total_bytes,
        progress,
    );
    let mut buffer = vec![0u8; 256 * 1024];
    let mut reused_bytes = 0u64;
    for (slot, file) in reused.iter_mut().zip(payload_files) {
        cancelled(cancel)?;
        if file.size > 0 && copy_verified_file(old_root, files_root, file, &mut buffer, cancel)? {
            *slot = true;
            reused_bytes = reused_bytes.saturating_add(file.size);
        }
        throttle.add(file.size, progress);
    }
    throttle.finish(progress);
    Ok((reused, reused_bytes))
}

fn reused_block_mask(files: &[PackageFile], reused: &[bool], blocks: &[Block]) -> Vec<bool> {
    let mut mask = Vec::with_capacity(blocks.len());
    let mut f_idx = 0usize;
    let mut f_off = 0u64;
    let mut pos = 0u64;
    for block in blocks {
        let block_start = pos;
        let block_end = pos.saturating_add(block.size);
        pos = block_end;
        if block.size == 0 {
            mask.push(false);
            continue;
        }
        let mut all_reused = true;
        let mut covered = block_start;
        while f_idx < files.len() && f_off < block_end {
            let file = &files[f_idx];
            let f_end = f_off.saturating_add(file.size);
            if file.size > 0 && f_end > block_start {
                if reused[f_idx] {
                    covered = block_end.min(f_end);
                } else {
                    all_reused = false;
                }
            }
            if f_end <= block_end {
                f_idx += 1;
                f_off = f_end;
            } else {
                break;
            }
        }
        mask.push(all_reused && covered == block_end);
    }
    mask
}

/// Removes any `<hash>.slices` map pointing into a damaged generation that is
/// about to be deleted, returning the removed hashes so the network role can
/// forget them and re-download cleanly.
fn drop_slices_for_generation(paths: &Paths, content: &Content, code: &Path) -> Vec<Hash> {
    let target = fs::canonicalize(code).unwrap_or_else(|_| code.to_path_buf());
    let mut dropped = BTreeSet::new();
    for pack in &content.packs {
        for dir in paths.pack_dirs() {
            let slices_path = dir.join(format!("{}.slices", hex::encode(pack.blake3)));
            let Ok(map) = PackSlices::read_file(&slices_path) else {
                continue;
            };
            let base = fs::canonicalize(&map.base).unwrap_or(map.base);
            if crate::libraries::same_folder(&base, &target)
                && matches!(crate::library::remove_pack_file(&slices_path), Ok(true))
            {
                dropped.insert(pack.blake3);
            }
        }
    }
    dropped.into_iter().collect()
}

/// Writes `<packs_dir>/<hash>.slices` mapping pure-Raw `pack_index` onto the
/// canonicalized `code` directory; returns `true` when written.
pub(crate) fn write_slices_file(
    packs_dir: &Path,
    code: &Path,
    content: &Content,
    pack_index: usize,
) -> Result<bool> {
    let Some(pack) = content.packs.get(pack_index) else {
        return Ok(false);
    };
    let Some(slices) = content.raw_pack_slices(pack_index) else {
        return Ok(false);
    };
    let map = PackSlices {
        base: code.to_path_buf(),
        slices,
    };
    let target = packs_dir.join(format!("{}.slices", hex::encode(pack.blake3)));
    dodged_package::replace_file(&target, &serde_json::to_vec(&map)?)?;
    Ok(true)
}

/// Immediately writes `<hash>.slices` maps for pure-Raw packs whose `.pack`
/// copy was stream-deleted during `materialize`, so there is no gap once the
/// generation directory is committed.
fn write_released_slices(
    paths: &Paths,
    layout: &Layout,
    content: &Content,
    code: &Path,
    released: &[(usize, Hash)],
) -> Result<Vec<Hash>> {
    let packs_dir = paths.packs_of(&paths.game_library(&layout.key));
    ensure_dir(&packs_dir)?;
    let base = fs::canonicalize(code)?;
    let mut written = Vec::new();
    let mut written_paths = Vec::new();
    for &(pack_index, hash) in released {
        match write_slices_file(&packs_dir, &base, content, pack_index) {
            Ok(true) => {
                written.push(hash);
                written_paths.push(packs_dir.join(format!("{}.slices", hex::encode(hash))));
            }
            Ok(false) => {}
            Err(error) => {
                for path in &written_paths {
                    let _ = crate::library::remove_pack_file(path);
                }
                return Err(error);
            }
        }
    }
    Ok(written)
}
/// A copy of the entry EXE in its own `entry-` folder of `work/`, both
/// removed when it drops (or by `prune` after a crash).
pub struct EntryCopy {
    path: PathBuf,
    _folder: tempfile::TempDir,
}
impl std::ops::Deref for EntryCopy {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.path
    }
}
impl AsRef<Path> for EntryCopy {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

/// A copy of the entry EXE of a release with its declared size and hash:
/// from the placed files of the release when they are there, else from its
/// packs in the library. The launcher only reads the Authenticode signature
/// of the copy (policy §1); nothing runs it.
pub fn entry_executable_copy(
    paths: &Paths,
    identity: &super::GameIdentity,
    hash: &Hash,
    package: &Package,
) -> Result<EntryCopy> {
    let files = package.files();
    let entry = path_key(
        package
            .game()
            .entrypoint
            .as_deref()
            .context("the release has no entry EXE")?,
    );
    let (member, expected) = files
        .iter()
        .enumerate()
        .find(|(_, file)| path_key(&file.path) == entry)
        .context("the entry EXE is not a file of the release")?;
    let layout = Layout::new(paths, identity)?;
    let placed = join_relative(
        &layout.releases.join(hex::encode(hash)).join("files"),
        &expected.path,
    );
    let folder = layout.work_dir("entry-")?;
    let path = folder.path().join("entry.exe");
    let mut copy = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    let mut digest = blake3::Hasher::new();
    // In the placed file the bytes are the file itself. In the blocks that
    // hold the file (the same bytes as in `materialize`) they are `left`
    // bytes after the first `skip`.
    let from_blocks = !placed.is_file();
    let (mut skip, mut left) = (0u64, expected.size);
    let mut blocks = 0..0;
    if from_blocks {
        let start: u64 = files[..member].iter().map(|file| file.size).sum();
        let mut at = 0u64;
        for (index, block) in package.content.blocks.iter().enumerate() {
            let end = at + block.size;
            if end > start && at < start + expected.size {
                if blocks.is_empty() {
                    (blocks.start, skip) = (index, start - at);
                }
                blocks.end = index + 1;
            }
            at = end;
        }
    }
    let mut put = |chunk: DecodeChunk<'_>| -> Result<()> {
        let DecodeChunk::Data(bytes) = chunk else {
            unreachable!("entry copy never skips blocks");
        };
        let skipped = bytes.len().min(cap(skip));
        skip -= skipped as u64;
        let bytes = &bytes[skipped..];
        let bytes = &bytes[..bytes.len().min(cap(left))];
        left -= bytes.len() as u64;
        digest.update(bytes);
        Ok(copy.write_all(bytes)?)
    };
    if from_blocks {
        let never = AtomicBool::new(false);
        let mut unused_rel = Vec::new();
        let mut unused_drop = Vec::new();
        decoded(
            paths,
            &package.content,
            blocks,
            None,
            &|_| false,
            &mut unused_rel,
            &mut unused_drop,
            &never,
            &mut put,
        )?;
    } else {
        let mut input = open_read(&placed)?.take(expected.size);
        let mut buffer = vec![0u8; 128 * 1024];
        loop {
            let count = input.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            put(DecodeChunk::Data(&buffer[..count]))?;
        }
    }
    ensure!(
        left == 0 && digest.finalize().as_bytes() == &expected.blake3,
        "entry EXE hash mismatch"
    );
    // Closed, so that the reader of the signature may open it.
    drop(copy);
    Ok(EntryCopy {
        path,
        _folder: folder,
    })
}
/// As many bytes as fit a slice.
fn cap(bytes: u64) -> usize {
    usize::try_from(bytes).unwrap_or(usize::MAX)
}

/// Blocks decoded together: at most this many, and at most this many bytes
/// held for them. A block costs its stored and its decoded bytes, a `zstd`
/// block also the window of its decoder, which is no bigger than a block.
const WINDOW_BLOCKS: usize = 8;
const WINDOW_BYTES: u64 = 192 * 1024 * 1024;
/// A window of fewer decoded bytes is not worth its threads.
const PARALLEL_FROM: u64 = 1024 * 1024;

/// How many of the first `blocks` are decoded together: the memory of an
/// install is bounded by [`WINDOW_BYTES`], whatever the size of a file.
pub(super) fn window(blocks: &[Block]) -> usize {
    let mut cost = 0u64;
    let fits = |block: &&Block| {
        let decoder = u64::from(block.codec == Codec::Zstd);
        cost = cost
            .saturating_add(block.stored)
            .saturating_add(block.size.saturating_mul(1 + decoder));
        block.stored <= MAX_BLOCK_BYTES && cost <= WINDOW_BYTES
    };
    let count = blocks.iter().take(WINDOW_BLOCKS).take_while(fits).count();
    count.max(1)
}

fn decode<'a>((index, block, stored): (usize, &Block, &'a [u8])) -> Result<Cow<'a, [u8]>> {
    block
        .decode(stored)
        .with_context(|| format!("native block {index} mismatch"))
}

/// The decoded bytes of `blocks` of the content, in order, to `sink`: every
/// block is read from its pack in the library and checked against its
/// declared size and BLAKE3, so the pack is not hashed whole. Blocks are read
/// and decoded a [`window`] at a time. A raw block bigger than
/// `MAX_BLOCK_BYTES` (a whole file of the old form) is passed on as it is
/// read and its hash is known only after its last byte: the caller drops
/// what `sink` took when this fails.
///
/// When `blocks` covers the full content and `releasable` is non-empty, each
/// pack in `releasable` whose `.pack` file is on disk is deleted right after
/// its last block is decoded and written to `sink`, keeping peak disk usage
/// bounded to ~1 pack during materialization. Returns the `(pack_index, hash)`
/// pairs released this way.
enum DecodeChunk<'a> {
    Data(&'a [u8]),
    Skip(u64),
}

#[allow(clippy::too_many_arguments)]
fn decoded(
    paths: &Paths,
    content: &Content,
    blocks: Range<usize>,
    skip_blocks: Option<&[bool]>,
    can_release: &dyn Fn(Hash) -> bool,
    released: &mut Vec<(usize, Hash)>,
    dropped_broken: &mut Vec<Hash>,
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(DecodeChunk<'_>) -> Result<()>,
) -> Result<()> {
    let full_pass = blocks.start == 0 && blocks.end == content.blocks.len();
    // Track the final block and pure-Raw status per pack *hash* (not index),
    // so compressed or duplicate-hash packs never delete `.pack` improperly.
    let mut last_block_of_hash: HashMap<Hash, usize> = HashMap::new();
    let pure_raw_hashes = if full_pass {
        for (index, block) in content.blocks.iter().enumerate() {
            if let Some(pack) = content.packs.get(block.pack as usize) {
                last_block_of_hash.insert(pack.blake3, index);
            }
        }
        crate::library::PackLibrary::pure_raw_hashes(content)
    } else {
        BTreeSet::new()
    };
    let mut packs = Packs {
        paths,
        content,
        offsets: content.offsets()?,
        open: None,
    };
    let mut release_if_done = |packs: &mut Packs, index: usize| {
        if !full_pass {
            return;
        }
        let pack_num = content.blocks[index].pack;
        let pack_idx = pack_num as usize;
        let Some(pack) = content.packs.get(pack_idx) else {
            return;
        };
        let hash = pack.blake3;
        if last_block_of_hash.get(&hash) != Some(&index)
            || !pure_raw_hashes.contains(&hash)
            || !can_release(hash)
        {
            return;
        }
        if packs.open.as_ref().is_some_and(|(open, _)| {
            content
                .packs
                .get(*open as usize)
                .is_some_and(|p| p.blake3 == hash)
        }) {
            packs.open = None;
        }
        let name = format!("{}.pack", hex::encode(hash));
        let mut deleted = false;
        for dir in paths.pack_dirs() {
            let path = dir.join(&name);
            if matches!(crate::library::remove_pack_file(&path), Ok(true)) {
                deleted = true;
            }
        }
        if deleted {
            released.push((pack_idx, hash));
        }
    };
    let mut drop_if_broken_slices = |index: usize| {
        if let Some(pack) = content
            .blocks
            .get(index)
            .and_then(|b| content.packs.get(b.pack as usize))
        {
            if !paths.pack_file(&pack.blake3).is_file() {
                let slices_path = paths.slices_file(&pack.blake3);
                if matches!(crate::library::remove_pack_file(&slices_path), Ok(true)) {
                    dropped_broken.push(pack.blake3);
                }
            }
        }
    };
    let mut next = blocks.start;
    while next < blocks.end {
        cancelled(cancel)?;
        let block = &content.blocks[next];
        if skip_blocks.is_some_and(|skip| skip[next]) {
            sink(DecodeChunk::Skip(block.size))?;
            release_if_done(&mut packs, next);
            next += 1;
            continue;
        }
        if block.stored > MAX_BLOCK_BYTES {
            ensure!(
                block.codec == Codec::Raw,
                "a zstd block is stored in more than {MAX_BLOCK_BYTES} bytes"
            );
            let mut input = match packs.at(next) {
                Ok(reader) => reader.take(block.size),
                Err(error) => {
                    drop_if_broken_slices(next);
                    return Err(error);
                }
            };
            let mut digest = blake3::Hasher::new();
            let mut buffer = vec![0u8; 128 * 1024];
            let mut read = 0u64;
            loop {
                cancelled(cancel)?;
                let count = match input.read(&mut buffer) {
                    Ok(count) => count,
                    Err(error) => {
                        drop_if_broken_slices(next);
                        return Err(error.into());
                    }
                };
                if count == 0 {
                    break;
                }
                read += count as u64;
                digest.update(&buffer[..count]);
                sink(DecodeChunk::Data(&buffer[..count]))?;
            }
            if read != block.size || digest.finalize().as_bytes() != &block.blake3 {
                drop_if_broken_slices(next);
                bail!("native block {next} mismatch");
            }
            release_if_done(&mut packs, next);
            next += 1;
            continue;
        }
        let unskipped_end = skip_blocks
            .and_then(|skip| skip[next..blocks.end].iter().position(|&skipped| skipped))
            .map_or(blocks.end, |rel| next + rel);
        let group = next..next + window(&content.blocks[next..unskipped_end]);
        let mut stored = Vec::with_capacity(group.len());
        for index in group.clone() {
            let mut bytes = vec![0u8; cap(content.blocks[index].stored)];
            let read_res = packs
                .at(index)
                .and_then(|reader| {
                    reader
                        .read_exact(&mut bytes)
                        .with_context(|| format!("read native block {index}"))
                });
            if let Err(error) = read_res {
                drop_if_broken_slices(index);
                return Err(error);
            }
            stored.push(bytes);
        }
        let jobs = group
            .clone()
            .zip(&stored)
            .map(|(index, stored)| (index, &content.blocks[index], stored.as_slice()));
        let size: u64 = content.blocks[group.clone()].iter().map(|b| b.size).sum();
        let results: Vec<Result<Cow<[u8]>>> = if group.len() == 1 || size < PARALLEL_FROM {
            jobs.map(decode).collect()
        } else {
            thread::scope(|scope| {
                let workers: Vec<_> = jobs.map(|job| scope.spawn(move || decode(job))).collect();
                let join = |worker: thread::ScopedJoinHandle<'_, _>| {
                    let panicked = |_| Err(anyhow::anyhow!("block decoder panicked"));
                    worker.join().unwrap_or_else(panicked)
                };
                workers.into_iter().map(join).collect()
            })
        };
        for (index, bytes) in group.clone().zip(results) {
            cancelled(cancel)?;
            let bytes = match bytes {
                Ok(bytes) => bytes,
                Err(error) => {
                    drop_if_broken_slices(index);
                    return Err(error);
                }
            };
            sink(DecodeChunk::Data(&bytes))?;
            release_if_done(&mut packs, index);
        }
        next = group.end;
    }
    Ok(())
}

fn open_slice_file(path: &Path) -> std::io::Result<File> {
    open_read(path).map_err(|error| std::io::Error::other(format!("{error:#}")))
}

/// Read-only handle to a library pack: either a `.pack` file or a `.slices`
/// map into an already-materialized generation's files (shared `SlicesReader`).
enum PackReader {
    File(File),
    Slices(SlicesReader<fn(&Path) -> std::io::Result<File>>),
}

impl Read for PackReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            PackReader::File(file) => file.read(buf),
            PackReader::Slices(reader) => reader.read(buf),
        }
    }
}

impl Seek for PackReader {
    fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
        match self {
            PackReader::File(file) => file.seek(from),
            PackReader::Slices(reader) => reader.seek(from),
        }
    }
}

/// The packs of a content in the library, one open at a time: blocks of one
/// pack mostly follow each other, and a release may have more packs than a
/// process has handles.
struct Packs<'a> {
    paths: &'a Paths,
    content: &'a Content,
    offsets: Vec<u64>,
    open: Option<(u32, PackReader)>,
}

impl Packs<'_> {
    /// The pack of block `index`, at the first byte of the block. A pack of
    /// another length than declared is refused.
    fn at(&mut self, index: usize) -> Result<&mut PackReader> {
        let number = self.content.blocks[index].pack;
        if self.open.as_ref().map(|(pack, _)| *pack) != Some(number) {
            let pack = self
                .content
                .packs
                .get(number as usize)
                .context("a block names a missing pack")?;
            let name = format!("{}.pack", hex::encode(pack.blake3));
            let pack_path = self.paths.pack_file(&pack.blake3);
            let reader = if pack_path.is_file() {
                let file = open_read(&pack_path)?;
                ensure!(
                    file.metadata()?.len() == pack.size,
                    "native pack size mismatch: {name}"
                );
                PackReader::File(file)
            } else {
                let slices_path = self.paths.slices_file(&pack.blake3);
                let resolved = ResolvedSlices::load(&slices_path, Some(pack.size), None)?;
                PackReader::Slices(SlicesReader::new(
                    Arc::new(resolved),
                    open_slice_file as fn(&Path) -> std::io::Result<File>,
                ))
            };
            self.open = Some((number, reader));
        }
        let (_, reader) = self.open.as_mut().context("no pack is open")?;
        reader.seek(SeekFrom::Start(self.offsets[index]))?;
        Ok(reader)
    }
}

enum ActiveFile<'a> {
    Writing {
        file: File,
        digest: blake3::Hasher,
        left: u64,
        expected: &'a PackageFile,
    },
    Skipping {
        left: u64,
    },
}

/// Lays decoded bytes out as the files of a release, in file order; a file
/// is checked against its declared BLAKE3 when its last byte is written.
/// Files already verified in `old_code` (`reused[i] == true`) are skipped here
/// because `copy_reusable_files` copied and verified them into place beforehand.
struct Placer<'a> {
    root: &'a Path,
    files: &'a [PackageFile],
    reused: &'a [bool],
    next_file: usize,
    active: Option<ActiveFile<'a>>,
}

impl Placer<'_> {
    /// Creates the files up to the next non-empty one (or advances past reused
    /// non-empty files); `false` when there is none.
    fn open_next(&mut self) -> Result<bool> {
        while self.next_file < self.files.len() {
            let index = self.next_file;
            self.next_file += 1;
            let file = &self.files[index];
            if self.reused.get(index).copied().unwrap_or(false) {
                if file.size > 0 {
                    self.active = Some(ActiveFile::Skipping { left: file.size });
                    return Ok(true);
                }
                continue;
            }
            let target = join_relative(self.root, &file.path);
            ensure_dir(target.parent().context("missing native parent")?)?;
            let output = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(target)?;
            if file.size > 0 {
                self.active = Some(ActiveFile::Writing {
                    file: output,
                    digest: blake3::Hasher::new(),
                    left: file.size,
                    expected: file,
                });
                return Ok(true);
            }
            ensure!(
                file.blake3 == empty_hash(),
                "native object hash mismatch: {}",
                file.path
            );
        }
        Ok(false)
    }

    fn write(&mut self, mut bytes: &[u8]) -> Result<u64> {
        let mut written = 0u64;
        while !bytes.is_empty() {
            let Some(active) = &mut self.active else {
                ensure!(self.open_next()?, "native blocks are longer than the files");
                continue;
            };
            match active {
                ActiveFile::Writing {
                    file,
                    digest,
                    left,
                    expected,
                } => {
                    let (head, rest) = bytes.split_at(bytes.len().min(cap(*left)));
                    file.write_all(head)?;
                    digest.update(head);
                    *left -= head.len() as u64;
                    written += head.len() as u64;
                    bytes = rest;
                    if *left == 0 {
                        ensure!(
                            digest.finalize().as_bytes() == &expected.blake3,
                            "native object hash mismatch: {}",
                            expected.path
                        );
                        self.active = None;
                    }
                }
                ActiveFile::Skipping { left } => {
                    let take = bytes.len().min(cap(*left));
                    *left -= take as u64;
                    bytes = &bytes[take..];
                    if *left == 0 {
                        self.active = None;
                    }
                }
            }
        }
        Ok(written)
    }

    fn skip(&mut self, mut count: u64) -> Result<()> {
        while count > 0 {
            let Some(active) = &mut self.active else {
                ensure!(self.open_next()?, "native blocks are longer than the files");
                continue;
            };
            match active {
                ActiveFile::Skipping { left } => {
                    let take = count.min(*left);
                    *left -= take;
                    count -= take;
                    if *left == 0 {
                        self.active = None;
                    }
                }
                ActiveFile::Writing { expected, .. } => {
                    bail!(
                        "cannot skip block overlapping non-reused file: {}",
                        expected.path
                    );
                }
            }
        }
        Ok(())
    }

    /// The files after the last block are empty.
    fn finish(mut self) -> Result<()> {
        ensure!(
            self.active.is_none() && !self.open_next()?,
            "native blocks are shorter than the files"
        );
        Ok(())
    }
}

pub(super) fn verify_ready(
    root: &Path,
    key: &str,
    outputs: &[PackageFile],
    cancel: &AtomicBool,
    check: Check,
) -> Result<Vec<File>> {
    let mut marker = open_read(&root.join("ready.json"))?;
    ensure!(
        marker.metadata()?.len() <= 4096,
        "preparation marker too large"
    );
    let mut bytes = Vec::new();
    marker.read_to_end(&mut bytes)?;
    let ready: Ready = serde_json::from_slice(&bytes)?;
    ensure!(
        ready.schema == 1 && ready.key == key,
        "invalid preparation marker"
    );
    let mut pins = verify_tree(&root.join("data"), outputs, cancel, check)?;
    pins.push(marker);
    Ok(pins)
}
/// One file of [`verify_tree`]: an executable comes back open, anything else
/// is closed again.
fn verify_file(
    root: &Path,
    expected: &PackageFile,
    cancel: &AtomicBool,
    buffer: &mut [u8],
    whole: bool,
) -> Result<Option<File>> {
    let mut file = open_expected(root, expected, cancel)?;
    // Windows loads an image by its header, not by its name: `MZ` opens every
    // PE file, an EXE or DLL under any extension included.
    let mut magic = [0u8; 2];
    let executable = expected.size >= 2 && {
        file.read_exact(&mut magic)?;
        file.rewind()?;
        magic == *b"MZ"
    };
    let pe_ext = Path::new(&expected.path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("dll"));
    if whole || executable || pe_ext {
        verify_hash(&mut file, expected, cancel, buffer)?;
    }
    Ok(executable.then_some(file))
}
fn open_expected(root: &Path, expected: &PackageFile, cancel: &AtomicBool) -> Result<File> {
    cancelled(cancel)?;
    let target = join_relative(root, &expected.path);
    let file = open_read_mode(&target, false)?;
    ensure!(
        file.metadata()?.len() == expected.size,
        "native/prepared file size mismatch: {}",
        expected.path
    );
    Ok(file)
}
fn verify_hash(
    file: &mut File,
    expected: &PackageFile,
    cancel: &AtomicBool,
    buffer: &mut [u8],
) -> Result<()> {
    let mut digest = blake3::Hasher::new();
    loop {
        cancelled(cancel)?;
        let count = file.read(buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    ensure!(
        digest.finalize().as_bytes() == &expected.blake3,
        "native/prepared file hash mismatch: {}",
        expected.path
    );
    file.rewind()?;
    Ok(())
}
/// The one check of a code or prepared tree against its declared files.
/// - The tree holds exactly the declared entries: an undeclared file refuses
///   it. Each is a plain file with one name and its declared size.
/// - Every executable (a PE image by its `MZ` header, whatever its name)
///   matches its hash, and comes back open without write sharing: while the
///   caller keeps these handles, the code Windows may load cannot be replaced.
/// - Other files are hashed by [`Check::Whole`], and by [`Check::Launch`] when
///   the tree is small. They are closed again: a game may open its own data
///   exclusively, and a launch holds a few handles, not one per file.
pub(super) fn verify_tree(
    root: &Path,
    expected: &[PackageFile],
    cancel: &AtomicBool,
    check: Check,
) -> Result<Vec<File>> {
    let whole =
        check == Check::Whole || expected.iter().map(|file| file.size).sum::<u64>() <= SMALL_TREE;
    let mut wanted = BTreeSet::new();
    for file in expected {
        let key = path_key(&file.path);
        wanted.insert(key.clone());
        for (index, _) in key.match_indices('/') {
            wanted.insert(format!("{}/", &key[..index]));
        }
    }
    let actual = walk_files(root, wanted.len())?;
    if actual != wanted {
        let missing: Vec<_> = wanted.difference(&actual).take(5).collect();
        let extra: Vec<_> = actual.difference(&wanted).take(5).collect();
        bail!(
            "native/prepared tree contains missing or undeclared files (missing={missing:?}, extra={extra:?})"
        );
    }
    if expected.len() <= 64 {
        let mut pins = Vec::new();
        let mut buffer = vec![0u8; 256 * 1024];
        for item in expected {
            pins.extend(verify_file(root, item, cancel, &mut buffer, whole)?);
        }
        return Ok(pins);
    }
    let workers = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 16)
        .min(expected.len());
    let chunk_size = expected.len().div_ceil(workers);
    let failed = AtomicBool::new(false);
    let results: Vec<Result<Vec<File>>> = thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for chunk in expected.chunks(chunk_size) {
            let failed = &failed;
            handles.push(scope.spawn(move || -> Result<Vec<File>> {
                let mut local = Vec::new();
                let mut buffer = vec![0u8; 256 * 1024];
                for item in chunk {
                    if failed.load(Ordering::Acquire) {
                        cancelled(cancel)?;
                        // Another worker owns the real size/hash error. Keep
                        // its diagnostic instead of masking it by chunk order.
                        return Ok(local);
                    }
                    match verify_file(root, item, cancel, &mut buffer, whole) {
                        Ok(file) => local.extend(file),
                        Err(err) => {
                            failed.store(true, Ordering::Release);
                            return Err(err);
                        }
                    }
                }
                Ok(local)
            }));
        }
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("verify worker panicked")))
            })
            .collect()
    });
    let mut pins = Vec::new();
    for res in results {
        pins.extend(res?);
    }
    Ok(pins)
}
/// Keys of every entry below `root`; more than `limit` entries is already a
/// tree that differs from the declared one.
fn walk_files(root: &Path, limit: usize) -> Result<BTreeSet<String>> {
    validate_ancestors(root)?;
    ensure!(
        fs::metadata(root)?.is_dir(),
        "managed native root must be a directory"
    );
    let mut pending = vec![root.to_owned()];
    let mut files = BTreeSet::new();
    let mut count = 0usize;
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory)? {
            let path = entry?.path();
            count += 1;
            ensure!(
                count <= limit,
                "managed native tree contains undeclared entries"
            );
            reject_link(&path)?;
            let metadata = fs::metadata(&path)?;
            let name = path
                .strip_prefix(root)?
                .to_str()
                .context("non-UTF8 native path")?
                .replace('\\', "/");
            dodged_package::validate_relative_path(&name)?;
            if metadata.is_dir() {
                ensure!(
                    files.insert(path_key(&format!("{name}/"))),
                    "duplicate native directory"
                );
                pending.push(path);
            } else {
                ensure!(metadata.is_file(), "native tree contains a non-file");
                ensure!(files.insert(path_key(&name)), "duplicate native path");
            }
        }
    }
    Ok(files)
}
