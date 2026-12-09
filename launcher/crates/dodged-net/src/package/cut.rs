//! The packer of `blocks/1` (protocol §4): the files of a folder, one after
//! another, are cut into blocks, each block is stored as a zstd frame or as
//! it is, the blocks are written into packs.
//!
//! Where to cut is this packer's policy, not the format:
//! - every file of 512 KiB or more gets its own isolated pack(s) (split every
//!   64 MiB for large files), so changing one file never invalidates any other
//!   file's packs — unchanged files keep the exact same pack BLAKE3 and are
//!   skipped completely on update;
//! - every file of 256 KiB or more gets block(s) of its own;
//! - smaller files are grouped in path order into packs of up to 8 MiB (path
//!   cut `(h >> 42) < size`) and blocks of up to 1 MiB (path cut `(h >> 45) < size`).
//!
//! A block already stored somewhere — in a `.pack` or compacted `.slices` of
//! the previous release or in a pack this folder got before an interruption — is
//! copied as it lies there, not compressed again.

use anyhow::{anyhow, ensure, Context, Result};
use dodged_package::{
    decode_block, Block, Codec, Content, Hash, ObjectRef, PackageFile, ResolvedSlices,
    SlicesReader, MAX_BLOCKS, MAX_CONTENT_BYTES, MAX_PACK_BYTES,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
};

use super::folder::{open_publisher_file, publisher_file, read_bounded};

/// The zstd level of a release.
pub const ZSTD_LEVEL: i32 = 9;

const BLOCK_BYTES: u64 = 4 * 1024 * 1024;
const SMALL_BLOCK_BYTES: u64 = 1024 * 1024;
/// A file from `OWN_BLOCKS_FROM` is cut into blocks of its own; from
/// `OWN_PACKS_FROM` it gets isolated pack(s) of its own.
const OWN_BLOCKS_FROM: u64 = 256 * 1024;
const OWN_PACKS_FROM: u64 = 512 * 1024;
const SMALL_PACK_BYTES: u64 = 8 * 1024 * 1024;
const FILE_PACK_BYTES: u64 = 64 * 1024 * 1024;
const MAX_WORKERS: usize = 8;

const _: () = assert!(SMALL_PACK_BYTES <= MAX_PACK_BYTES);
const _: () = assert!(FILE_PACK_BYTES <= MAX_PACK_BYTES);

/// A release packed before: its content and the folders its packs may lie
/// in (`<hex of BLAKE3>.pack` or `<hex of BLAKE3>.slices`).
#[derive(Clone, Copy, Debug)]
pub struct Previous<'a> {
    pub content: &'a Content,
    pub packs: &'a [&'a Path],
}

/// What [`pack`] made.
pub(super) struct Cut {
    pub content: Content,
    /// Blocks compressed by this run; the others were copied.
    pub compressed: usize,
    /// Packs this run wrote into the folder of packs.
    pub written: usize,
}

/// The file name of a pack in a folder of packs (and in a PackStore).
pub(super) fn pack_name(hash: &Hash) -> String {
    format!("{}.pack", blake3::Hash::from_bytes(*hash).to_hex())
}

fn slices_name(hash: &Hash) -> String {
    format!("{}.slices", blake3::Hash::from_bytes(*hash).to_hex())
}

/// The companion of a finished pack: the list of its blocks, so that a run
/// after an interruption copies them instead of compressing again.
fn blocks_name(hash: &Hash) -> String {
    format!("{}.blocks", blake3::Hash::from_bytes(*hash).to_hex())
}

/// The companion of the pack `path`, if it has one.
pub(super) fn companion(path: &Path) -> PathBuf {
    path.with_extension("blocks")
}

/// One block of the plan: so many file bytes, in this pack.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Piece {
    pub size: u64,
    pub pack: u32,
}

/// The cut of the files, in their order, into blocks and packs.
pub(super) fn cut(files: &[PackageFile]) -> Vec<Piece> {
    struct Plan {
        pieces: Vec<Piece>,
        block: u64,
        pack: u32,
        pack_bytes: u64,
    }
    impl Plan {
        fn end_block(&mut self, pack_cap: u64) {
            if self.block == 0 {
                return;
            }
            if self.pack_bytes + self.block > pack_cap {
                self.end_pack();
            }
            self.pieces.push(Piece {
                size: self.block,
                pack: self.pack,
            });
            self.pack_bytes += self.block;
            self.block = 0;
        }
        fn end_pack(&mut self) {
            if self.pack_bytes > 0 {
                self.pack += 1;
                self.pack_bytes = 0;
            }
        }
    }
    let mut plan = Plan {
        pieces: Vec::new(),
        block: 0,
        pack: 0,
        pack_bytes: 0,
    };
    for file in files.iter().filter(|file| file.size > 0) {
        if file.size >= OWN_PACKS_FROM {
            plan.end_block(SMALL_PACK_BYTES);
            plan.end_pack();
            let mut left = file.size;
            while left > 0 {
                plan.block = left.min(BLOCK_BYTES);
                left -= plan.block;
                plan.end_block(FILE_PACK_BYTES);
            }
            plan.end_pack();
            continue;
        }
        let hash = blake3::hash(file.path.as_bytes());
        let h = u64::from_le_bytes(hash.as_bytes()[..8].try_into().expect("8 bytes"));
        if file.size >= OWN_BLOCKS_FROM {
            plan.end_block(SMALL_PACK_BYTES);
            plan.block = file.size;
            plan.end_block(SMALL_PACK_BYTES);
            if (h >> 42) < file.size {
                plan.end_pack();
            }
            continue;
        }
        if plan.block + file.size > SMALL_BLOCK_BYTES {
            plan.end_block(SMALL_PACK_BYTES);
        }
        plan.block += file.size;
        if (h >> 45) < file.size {
            plan.end_block(SMALL_PACK_BYTES);
            if (h >> 42) < file.size {
                plan.end_pack();
            }
        }
    }
    plan.end_block(SMALL_PACK_BYTES);
    plan.pieces
}

#[derive(Clone)]
enum PackSource {
    File(PathBuf),
    Slices(Arc<ResolvedSlices>),
}

fn open_pack_source(source: &PackSource) -> Result<Box<dyn ReadSeek>> {
    match source {
        PackSource::File(path) => Ok(Box::new(crate::packstore::open_shared_read(path)?)),
        PackSource::Slices(resolved) => Ok(Box::new(SlicesReader::new(
            resolved.clone(),
            crate::packstore::open_shared_read,
        ))),
    }
}

trait ReadSeek: Read + std::io::Seek {}
impl<T: Read + std::io::Seek> ReadSeek for T {}

/// Where a block is already stored.
#[derive(Clone, Copy)]
struct Place {
    /// Index into `Stored::packs`.
    pack: usize,
    offset: u64,
    codec: Codec,
    stored: u64,
}

/// The blocks stored in packs on this disk, by the BLAKE3 and the length of
/// their bytes. A hint: what is read from there is checked as any block.
#[derive(Default)]
struct Stored {
    packs: Vec<(Option<PackSource>, ObjectRef)>,
    present_packs: std::collections::HashSet<ObjectRef>,
    /// Packs verified on disk by a `.blocks` companion, sealed PackStore
    /// metadata (`.state` + `.obao`), or a valid `.slices` map: safe for
    /// whole-bucket reuse without re-reading or decompressing unchanged files.
    trusted_packs: std::collections::HashSet<ObjectRef>,
    blocks: HashMap<(Hash, u64), Place>,
}

fn has_trusted_pack_companion(folder: &Path, pack: &ObjectRef) -> bool {
    if folder.join(blocks_name(&pack.blake3)).is_file() {
        return true;
    }
    let hex = blake3::Hash::from_bytes(pack.blake3).to_hex();
    let state = folder.join(format!("{hex}.state"));
    let obao = folder.join(format!("{hex}.obao"));
    state.is_file() && obao.is_file()
}

impl Stored {
    /// The blocks of the packs that lie in one of `folders` in their size.
    fn add(
        &mut self,
        folders: &[&Path],
        packs: &[ObjectRef],
        blocks: impl Iterator<Item = (Block, u64)>,
    ) {
        let first = self.packs.len();
        let mut present = Vec::with_capacity(packs.len());
        for pack in packs {
            let file_ok = |path: &PathBuf| {
                std::fs::symlink_metadata(path)
                    .is_ok_and(|file| file.is_file() && file.len() == pack.size)
            };
            let mut trusted = false;
            let found = folders
                .iter()
                .find_map(|folder| {
                    let path = folder.join(pack_name(&pack.blake3));
                    file_ok(&path).then(|| {
                        if has_trusted_pack_companion(folder, pack) {
                            trusted = true;
                        }
                        PackSource::File(path)
                    })
                })
                .or_else(|| {
                    folders
                        .iter()
                        .map(|folder| folder.join(slices_name(&pack.blake3)))
                        .find_map(|path| {
                            ResolvedSlices::load(&path, Some(pack.size), None)
                                .ok()
                                .map(Arc::new)
                        })
                        .map(|resolved| {
                            trusted = true;
                            PackSource::Slices(resolved)
                        })
                });
            let is_present = found.is_some();
            if is_present {
                self.present_packs.insert(*pack);
                if trusted {
                    self.trusted_packs.insert(*pack);
                }
            }
            present.push(is_present);
            // A pack that lies nowhere is never read.
            self.packs.push((found, *pack));
        }
        for (block, offset) in blocks {
            if present.get(block.pack as usize) == Some(&true) {
                self.blocks
                    .entry((block.blake3, block.size))
                    .or_insert(Place {
                        pack: first + block.pack as usize,
                        offset,
                        codec: block.codec,
                        stored: block.stored,
                    });
            }
        }
    }

    /// The packs of `folder` that have a companion: finished by a run before.
    fn add_finished(&mut self, folder: &Path) -> Result<()> {
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            let hash = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".blocks"))
                .and_then(|hex| blake3::Hash::from_hex(hex).ok());
            let Some(hash) = hash else { continue };
            // A companion that does not read is no companion.
            let marks = read_bounded(&path, MAX_CONTENT_BYTES)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Vec<Mark>>(&bytes).ok());
            let Some(marks) = marks else { continue };
            let mut offset = 0u64;
            let mut valid = true;
            let mut blocks = Vec::with_capacity(marks.len());
            for mark in &marks {
                let Some(next) = offset.checked_add(mark.stored) else {
                    valid = false;
                    break;
                };
                blocks.push((mark.block(0), offset));
                offset = next;
            }
            if !valid {
                continue;
            }
            let pack = ObjectRef {
                blake3: *hash.as_bytes(),
                size: offset,
            };
            self.add(&[folder], &[pack], blocks.into_iter());
        }
        Ok(())
    }
}

/// One block in the companion of a pack.
#[derive(Deserialize, Serialize)]
struct Mark {
    size: u64,
    #[serde(with = "dodged_package::hash_hex")]
    blake3: Hash,
    zstd: bool,
    stored: u64,
}

impl Mark {
    fn block(&self, pack: u32) -> Block {
        Block {
            size: self.size,
            blake3: self.blake3,
            pack,
            codec: if self.zstd { Codec::Zstd } else { Codec::Raw },
            stored: self.stored,
        }
    }
}

/// The files of the folder as one stream of bytes. Every file is read once
/// and must be the file of the inventory: its size and its BLAKE3. Unchanged
/// files belonging entirely to trusted reused packs are skipped with a size
/// check (Pass 1 already verified their BLAKE3 under directory pins).
struct Stream<'a> {
    root: &'a Path,
    files: std::slice::Iter<'a, PackageFile>,
    open: Option<(File, &'a PackageFile, blake3::Hasher, u64)>,
    skipped: Option<(&'a PackageFile, u64)>,
}

impl<'a> Stream<'a> {
    fn changed(file: &PackageFile) -> anyhow::Error {
        anyhow!("file changed while it was packed: {}", file.path)
    }

    /// Opens the next file; `false` when there is none.
    fn next(&mut self) -> Result<bool> {
        let Some(file) = self.files.next() else {
            return Ok(false);
        };
        let input = open_publisher_file(&publisher_file(self.root, &file.path)?)?;
        ensure!(input.metadata()?.len() == file.size, Self::changed(file));
        self.open = Some((input, file, blake3::Hasher::new(), file.size));
        Ok(true)
    }

    /// Closes the open file: it was read to its end and is the file of the
    /// inventory.
    fn close(&mut self) -> Result<()> {
        if let Some((mut input, file, hash, left)) = self.open.take() {
            ensure!(
                left == 0
                    && input.read(&mut [0u8; 1])? == 0
                    && hash.finalize().as_bytes() == &file.blake3,
                Self::changed(file)
            );
        }
        Ok(())
    }

    /// Advances past `len` bytes belonging strictly to reused whole-file
    /// buckets without re-reading file data from disk.
    fn skip(&mut self, mut len: u64) -> Result<()> {
        self.close()?;
        while len > 0 {
            if let Some((file, left)) = &mut self.skipped {
                let take = (*left).min(len);
                *left -= take;
                len -= take;
                if *left == 0 {
                    let _ = file;
                    self.skipped = None;
                }
                continue;
            }
            let file = self
                .files
                .next()
                .context("the files ended before the blocks")?;
            let path = publisher_file(self.root, &file.path)?;
            let meta = std::fs::symlink_metadata(&path)?;
            ensure!(meta.is_file() && meta.len() == file.size, Self::changed(file));
            if file.size == 0 {
                continue;
            }
            if file.size <= len {
                len -= file.size;
            } else {
                self.skipped = Some((file, file.size - len));
                len = 0;
            }
        }
        Ok(())
    }

    /// Fills `buffer` with the next bytes of the stream.
    fn fill(&mut self, mut buffer: &mut [u8]) -> Result<()> {
        ensure!(self.skipped.is_none(), "partial skipped file before read");
        while !buffer.is_empty() {
            match &mut self.open {
                None => ensure!(self.next()?, "the files ended before the blocks"),
                Some((_, _, _, 0)) => self.close()?,
                Some((input, file, hash, left)) => {
                    let wanted = (*left).min(buffer.len() as u64) as usize;
                    let count = input.read(&mut buffer[..wanted])?;
                    ensure!(count > 0, Self::changed(file));
                    hash.update(&buffer[..count]);
                    *left -= count as u64;
                    buffer = &mut buffer[count..];
                }
            }
        }
        Ok(())
    }

    /// The last file and the empty files after it are checked too.
    fn finish(mut self) -> Result<()> {
        ensure!(self.skipped.is_none(), "unterminated skipped file");
        loop {
            self.close()?;
            if !self.next()? {
                return Ok(());
            }
        }
    }
}

/// A block ready for its pack.
struct Done {
    block: Block,
    stored: Vec<u8>,
    /// The pack and the offset the bytes were copied from.
    copied: Option<(usize, u64)>,
}

/// Stores the bytes of one block: copied from where they already lie, or
/// compressed; as they are unless zstd cuts the block at least in half.
/// Uncompressed blocks live in pure-Raw packs that the player's library maps
/// directly onto installed game files (1× disk space), so compression only
/// pays off when it saves substantial bandwidth.
fn store(
    bytes: Vec<u8>,
    pack: u32,
    known: &Stored,
    compressor: &mut zstd::bulk::Compressor,
) -> Result<Done> {
    let size = bytes.len() as u64;
    let hash = *blake3::hash(&bytes).as_bytes();
    let block = |codec, stored: &[u8]| Block {
        size,
        blake3: hash,
        pack,
        codec,
        stored: stored.len() as u64,
    };
    // What the player's decoder makes of the stored bytes is the block.
    let decodes = |codec, stored: &[u8]| {
        decode_block(codec, stored, size).is_ok_and(|decoded| decoded[..] == bytes[..])
    };
    let place = known.blocks.get(&(hash, size));
    if let Some(place) = place.filter(|place| place.stored <= size) {
        if let Some(source) = &known.packs[place.pack].0 {
            let read = || -> Result<Vec<u8>> {
                use std::io::{Seek, SeekFrom};
                let mut pack = open_pack_source(source)?;
                pack.seek(SeekFrom::Start(place.offset))?;
                let mut stored = vec![0u8; place.stored as usize];
                pack.read_exact(&mut stored)?;
                Ok(stored)
            };
            // A pack that does not hold the block after all: compress it.
            if let Some(stored) = read().ok().filter(|stored| decodes(place.codec, stored)) {
                return Ok(Done {
                    block: block(place.codec, &stored),
                    stored,
                    copied: Some((place.pack, place.offset)),
                });
            }
        }
    }
    let frame = compressor.compress(&bytes).context("zstd")?;
    if frame.len() as u64 * 2 <= size {
        ensure!(
            decodes(Codec::Zstd, &frame),
            "a packed block does not decode to its bytes"
        );
        return Ok(Done {
            block: block(Codec::Zstd, &frame),
            stored: frame,
            copied: None,
        });
    }
    Ok(Done {
        block: block(Codec::Raw, &bytes),
        stored: bytes,
        copied: None,
    })
}

/// One pack being assembled (blocks of a single codec within the current cut
/// bucket, so uncompressed blocks always land in pure-Raw packs).
struct PackBuilder {
    temp_name: &'static str,
    hash: blake3::Hasher,
    size: u64,
    marks: Vec<Mark>,
    block_indices: Vec<usize>,
    /// Not written yet: the blocks so far are the start of this known pack.
    same: Option<usize>,
    file: Option<File>,
}

impl PackBuilder {
    fn new(temp_name: &'static str) -> Self {
        Self {
            temp_name,
            hash: blake3::Hasher::new(),
            size: 0,
            marks: Vec::new(),
            block_indices: Vec::new(),
            same: None,
            file: None,
        }
    }

    fn temporary(&self, folder: &Path) -> PathBuf {
        folder.join(self.temp_name)
    }

    /// The file of the pack being written; its first `size` bytes, never
    /// written so far, are copied from the pack they are the start of.
    fn file(&mut self, folder: &Path, known: &Stored, size: u64) -> Result<&mut File> {
        if self.file.is_none() {
            let mut file = File::create(self.temporary(folder))?;
            if let Some(pack) = self.same.take() {
                let source = known.packs[pack]
                    .0
                    .as_ref()
                    .context("a previous pack source is missing")?;
                let mut start = open_pack_source(source)?.take(size);
                let mut prefix = blake3::Hasher::new();
                let mut buf = [0u8; 64 * 1024];
                let mut copied = 0u64;
                loop {
                    let n = start.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    file.write_all(&buf[..n])?;
                    prefix.update(&buf[..n]);
                    copied += n as u64;
                }
                ensure!(copied == size, "a previous pack is cut short");
                ensure!(
                    prefix.finalize() == self.hash.clone().finalize(),
                    "a previous pack prefix hash mismatch"
                );
            }
            self.file = Some(file);
        }
        Ok(self.file.as_mut().expect("just opened"))
    }

    fn push(
        &mut self,
        folder: &Path,
        known: &Stored,
        block_index: usize,
        done: &Done,
    ) -> Result<()> {
        // While every block is the next block of one known pack, nothing is
        // written: the pack may turn out to be that pack.
        let next = match (done.copied, self.same) {
            _ if self.file.is_some() => None,
            (Some((pack, 0)), None) if self.size == 0 => Some(pack),
            (Some((pack, offset)), Some(same)) if pack == same && offset == self.size => Some(pack),
            _ => None,
        };
        if next.is_none() {
            self.file(folder, known, self.size)?
                .write_all(&done.stored)?;
        }
        self.same = next;
        self.hash.update(&done.stored);
        self.size += done.stored.len() as u64;
        self.marks.push(Mark {
            size: done.block.size,
            blake3: done.block.blake3,
            zstd: done.block.codec == Codec::Zstd,
            stored: done.block.stored,
        });
        self.block_indices.push(block_index);
        Ok(())
    }

    fn finish(
        &mut self,
        folder: &Path,
        known: &Stored,
        blocks: &mut [Block],
        packs: &mut Vec<ObjectRef>,
        written: &mut usize,
    ) -> Result<()> {
        if self.size == 0 {
            return Ok(());
        }
        let pack_index = u32::try_from(packs.len()).context("pack count overflow")?;
        for index in self.block_indices.drain(..) {
            blocks[index].pack = pack_index;
        }
        let pack = ObjectRef {
            blake3: *std::mem::take(&mut self.hash).finalize().as_bytes(),
            size: std::mem::take(&mut self.size),
        };
        let marks = std::mem::take(&mut self.marks);
        packs.push(pack);
        // The whole of a known pack: it lies where it lay.
        if matches!(self.same, Some(same) if known.packs[same].1 == pack)
            || known.present_packs.contains(&pack)
        {
            self.same = None;
            self.cleanup(folder);
            return Ok(());
        }
        self.file(folder, known, pack.size)?.sync_all()?;
        self.file = None;
        let path = folder.join(pack_name(&pack.blake3));
        let lies = std::fs::symlink_metadata(&path)
            .is_ok_and(|file| file.is_file() && file.len() == pack.size);
        if lies {
            std::fs::remove_file(self.temporary(folder))?;
        } else {
            std::fs::rename(self.temporary(folder), &path)?;
            *written += 1;
        }
        // The companion comes after its pack: with it the pack is whole.
        let companion = folder.join(blocks_name(&pack.blake3));
        dodged_package::replace_file(&companion, &serde_json::to_vec(&marks)?)?;
        Ok(())
    }

    fn cleanup(&mut self, folder: &Path) {
        drop(self.file.take());
        let _ = std::fs::remove_file(self.temporary(folder));
    }
}

/// Writes the packs, block after block in the order of the content, separating
/// uncompressed (`Raw`) and compressed (`Zstd`) blocks into distinct packs per
/// cut bucket so pure-Raw packs never share space with compressed blocks.
struct Packs<'a> {
    folder: &'a Path,
    known: &'a Stored,
    blocks: Vec<Block>,
    packs: Vec<ObjectRef>,
    written: usize,
    bucket: u32,
    raw: PackBuilder,
    zstd: PackBuilder,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct FileSpan<'a> {
    path: &'a str,
    file_size: u64,
    file_blake3: Hash,
    offset: u64,
    len: u64,
}

/// Maps each block/piece in stream order to the exact file byte-spans it covers.
fn block_file_spans<'a>(
    files: &'a [PackageFile],
    sizes: impl Iterator<Item = u64>,
) -> Option<Vec<Vec<FileSpan<'a>>>> {
    let mut non_empty = files.iter().filter(|f| f.size > 0);
    let mut current = non_empty.next().map(|f| (f, 0u64));
    let mut out = Vec::new();
    for mut left in sizes {
        let mut spans = Vec::new();
        while left > 0 {
            let (file, off) = current.as_mut()?;
            let avail = file.size.checked_sub(*off)?;
            let take = avail.min(left);
            spans.push(FileSpan {
                path: file.path.as_str(),
                file_size: file.size,
                file_blake3: file.blake3,
                offset: *off,
                len: take,
            });
            *off += take;
            left -= take;
            if *off == file.size {
                current = non_empty.next().map(|f| (f, 0u64));
            }
        }
        out.push(spans);
    }
    Some(out)
}

/// A cut bucket whose files and pack boundaries match trusted existing packs in
/// `previous` verbatim, so Pass 2 skips reading file bytes and decoding packs.
struct ReusedBucket {
    /// Blocks in stream order, with `pack` storing the 0-based index into `packs`.
    blocks: Vec<Block>,
    packs: Vec<ObjectRef>,
    total_bytes: u64,
    piece_count: usize,
}

fn find_reusable_buckets(
    files: &[PackageFile],
    pieces: &[Piece],
    previous: Option<Previous>,
    known: &Stored,
) -> HashMap<u32, ReusedBucket> {
    let Some(previous) = previous else {
        return HashMap::new();
    };
    if known.trusted_packs.is_empty() || pieces.is_empty() {
        return HashMap::new();
    }
    let Some(prev_spans) = block_file_spans(
        &previous.content.files,
        previous.content.blocks.iter().map(|b| b.size),
    ) else {
        return HashMap::new();
    };
    let Some(new_spans) = block_file_spans(files, pieces.iter().map(|p| p.size)) else {
        return HashMap::new();
    };
    let mut prev_by_span: HashMap<&[FileSpan<'_>], usize> = HashMap::with_capacity(prev_spans.len());
    for (idx, spans) in prev_spans.iter().enumerate() {
        prev_by_span.entry(spans.as_slice()).or_insert(idx);
    }
    let mut prev_pack_members: Vec<Vec<usize>> = vec![Vec::new(); previous.content.packs.len()];
    for (idx, block) in previous.content.blocks.iter().enumerate() {
        if let Some(members) = prev_pack_members.get_mut(block.pack as usize) {
            members.push(idx);
        } else {
            return HashMap::new();
        }
    }
    // Track every bucket a file appears in so we never leave a multi-bucket
    // file half-skipped if one of its packs is missing on disk.
    let mut file_buckets: HashMap<&str, Vec<u32>> = HashMap::new();
    for (piece, spans) in pieces.iter().zip(&new_spans) {
        for span in spans {
            let list = file_buckets.entry(span.path).or_default();
            if list.last() != Some(&piece.pack) {
                list.push(piece.pack);
            }
        }
    }

    let mut candidate = HashMap::new();
    let mut start = 0usize;
    while start < pieces.len() {
        let bucket = pieces[start].pack;
        let mut end = start + 1;
        while end < pieces.len() && pieces[end].pack == bucket {
            end += 1;
        }
        let mut matched: Vec<usize> = Vec::with_capacity(end - start);
        let mut ok = true;
        for spans in &new_spans[start..end] {
            if let Some(&prev_idx) = prev_by_span.get(spans.as_slice()) {
                matched.push(prev_idx);
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            let mut local_packs: Vec<u32> = Vec::new();
            for &prev_idx in &matched {
                let prev_pack = previous.content.blocks[prev_idx].pack;
                if !local_packs.contains(&prev_pack) {
                    local_packs.push(prev_pack);
                }
            }
            // Preserve the exact pack order of `previous.content.packs` (raw
            // before zstd within a bucket) so `content.json` stays identical.
            local_packs.sort_unstable();
            let mut by_local: Vec<Vec<usize>> = vec![Vec::new(); local_packs.len()];
            let mut blocks = Vec::with_capacity(matched.len());
            for &prev_idx in &matched {
                let mut block = previous.content.blocks[prev_idx];
                let local_idx = local_packs
                    .binary_search(&block.pack)
                    .expect("collected pack");
                by_local[local_idx].push(prev_idx);
                block.pack = local_idx as u32;
                blocks.push(block);
            }
            let packs_ok = local_packs
                .iter()
                .zip(&by_local)
                .all(|(&prev_pack, seen)| {
                    previous
                        .content
                        .packs
                        .get(prev_pack as usize)
                        .is_some_and(|obj| known.trusted_packs.contains(obj))
                        && prev_pack_members
                            .get(prev_pack as usize)
                            .is_some_and(|members| members == seen)
                });
            if packs_ok {
                let packs = local_packs
                    .iter()
                    .map(|&p| previous.content.packs[p as usize])
                    .collect();
                let total_bytes = pieces[start..end].iter().map(|p| p.size).sum();
                candidate.insert(
                    bucket,
                    ReusedBucket {
                        blocks,
                        packs,
                        total_bytes,
                        piece_count: end - start,
                    },
                );
            }
        }
        start = end;
    }

    // Drop any bucket sharing a file with a non-reusable bucket so `Stream::skip`
    // always starts and ends on whole-file boundaries.
    for buckets in file_buckets.values() {
        if buckets.len() > 1 && !buckets.iter().all(|b| candidate.contains_key(b)) {
            for b in buckets {
                candidate.remove(b);
            }
        }
    }
    candidate
}

enum ReadyBlock {
    Computed(Done),
    ReusedBucket { bucket: u32 },
}

impl Packs<'_> {
    fn push(&mut self, done: Done) -> Result<()> {
        if done.block.pack != self.bucket {
            ensure!(done.block.pack > self.bucket, "blocks out of order");
            self.end_pack()?;
            self.bucket = done.block.pack;
        }
        let block_index = self.blocks.len();
        let codec = done.block.codec;
        let block_size = done.block.size;
        self.blocks.push(done.block);
        // A tiny uncompressed tail (e.g. the last few bytes of a compressed
        // file) stays in the bucket's zstd pack instead of spawning a tiny
        // standalone raw pack; larger raw blocks (or any raw block once a raw
        // pack is open) live in a pure-Raw pack so they compact to `.slices`.
        let builder = match codec {
            Codec::Raw
                if self.raw.size == 0 && self.zstd.size > 0 && block_size < 64 * 1024 =>
            {
                &mut self.zstd
            }
            Codec::Raw => &mut self.raw,
            Codec::Zstd => &mut self.zstd,
        };
        builder.push(self.folder, self.known, block_index, &done)
    }

    fn push_reused_bucket(&mut self, bucket: u32, reused: &ReusedBucket) -> Result<()> {
        if bucket != self.bucket {
            ensure!(bucket > self.bucket, "blocks out of order");
            self.end_pack()?;
            self.bucket = bucket;
        }
        let base = u32::try_from(self.packs.len()).context("pack count overflow")?;
        self.packs.extend_from_slice(&reused.packs);
        for &(mut block) in &reused.blocks {
            block.pack = base
                .checked_add(block.pack)
                .context("pack count overflow")?;
            self.blocks.push(block);
        }
        Ok(())
    }

    fn end_pack(&mut self) -> Result<()> {
        self.raw.finish(
            self.folder,
            self.known,
            &mut self.blocks,
            &mut self.packs,
            &mut self.written,
        )?;
        self.zstd.finish(
            self.folder,
            self.known,
            &mut self.blocks,
            &mut self.packs,
            &mut self.written,
        )
    }

    fn cleanup(&mut self) {
        self.raw.cleanup(self.folder);
        self.zstd.cleanup(self.folder);
    }
}

/// Packs `files` of the folder `root` (its inventory, in path order) into
/// packs in `folder`. One pass over the files; up to 8 workers compress;
/// the blocks in flight are bounded, a file is never held whole. A pack
/// that is byte for byte a pack of `previous` is not written: it lies in
/// the folder of `previous`.
pub(super) fn pack(
    root: &Path,
    files: Vec<PackageFile>,
    folder: &Path,
    previous: Option<Previous>,
    level: i32,
) -> Result<Cut> {
    // Up to level 19 the window of zstd is at most 8 MiB.
    ensure!((1..=19).contains(&level), "zstd level must be 1..=19");
    let pieces = cut(&files);
    ensure!(pieces.len() <= MAX_BLOCKS, "more than {MAX_BLOCKS} blocks");
    std::fs::create_dir_all(folder)?;
    for stale in ["pack.tmp", "pack-raw.tmp", "pack-zstd.tmp"] {
        let _ = std::fs::remove_file(folder.join(stale));
    }
    let mut known = Stored::default();
    if let Some(previous) = previous {
        let offsets = previous.content.offsets()?;
        let blocks = previous.content.blocks.iter().copied().zip(offsets);
        known.add(previous.packs, &previous.content.packs, blocks);
    }
    known.add_finished(folder)?;
    let known = &known;
    let reused_buckets = find_reusable_buckets(&files, &pieces, previous, known);
    let reused_buckets = &reused_buckets;

    let workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, MAX_WORKERS))
        .unwrap_or(4);
    // A block takes a slot when it is read and gives it back when it is
    // written: at most `2 * workers` blocks are in memory.
    let (slot, slots) = mpsc::sync_channel::<()>(2 * workers);
    let (job, jobs) = mpsc::sync_channel::<(usize, Piece, Vec<u8>)>(workers);
    // The workers own the queue: when the last of them is gone, the reader
    // stops too.
    let jobs = Arc::new(Mutex::new(jobs));
    let (result, results) = mpsc::channel::<(usize, Result<ReadyBlock>)>();
    let mut packs = Packs {
        folder,
        known,
        blocks: Vec::with_capacity(pieces.len()),
        packs: Vec::new(),
        written: 0,
        bucket: 0,
        raw: PackBuilder::new("pack-raw.tmp"),
        zstd: PackBuilder::new("pack-zstd.tmp"),
    };
    let compressed = std::sync::atomic::AtomicUsize::new(0);
    let (read, wrote) = std::thread::scope(|scope| {
        let reader_result = result.clone();
        let reader = scope.spawn(|| -> Result<()> {
            let (job, reader_result) = (job, reader_result);
            let mut stream = Stream {
                root,
                files: files.iter(),
                open: None,
                skipped: None,
            };
            let mut index = 0usize;
            while index < pieces.len() {
                let piece = pieces[index];
                // The writer is gone: its error is the answer.
                if slot.send(()).is_err() {
                    return Ok(());
                }
                if let Some(reused) = reused_buckets.get(&piece.pack) {
                    stream.skip(reused.total_bytes)?;
                    if reader_result
                        .send((index, Ok(ReadyBlock::ReusedBucket { bucket: piece.pack })))
                        .is_err()
                    {
                        return Ok(());
                    }
                    index += reused.piece_count;
                    continue;
                }
                let mut bytes = vec![0u8; piece.size as usize];
                stream.fill(&mut bytes)?;
                if job.send((index, piece, bytes)).is_err() {
                    return Ok(());
                }
                index += 1;
            }
            stream.finish()
        });
        for _ in 0..workers {
            let result = result.clone();
            let (jobs, compressed) = (jobs.clone(), &compressed);
            scope.spawn(move || {
                let mut compressor = zstd::bulk::Compressor::new(level);
                loop {
                    let next = jobs.lock().unwrap_or_else(|lock| lock.into_inner()).recv();
                    let Ok((index, piece, bytes)) = next else {
                        break;
                    };
                    let done = match &mut compressor {
                        Ok(compressor) => store(bytes, piece.pack, known, compressor),
                        Err(error) => Err(anyhow!("zstd: {error}")),
                    };
                    if matches!(&done, Ok(done) if done.copied.is_none()) {
                        compressed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    if result.send((index, done.map(ReadyBlock::Computed))).is_err() {
                        break;
                    }
                }
            });
        }
        drop((result, jobs));
        let wrote = (|| -> Result<()> {
            let mut waiting = BTreeMap::new();
            for (index, item) in &results {
                waiting.insert(index, item?);
                while let Some(item) = waiting.remove(&packs.blocks.len()) {
                    match item {
                        ReadyBlock::Computed(done) => packs.push(done)?,
                        ReadyBlock::ReusedBucket { bucket } => {
                            packs.push_reused_bucket(bucket, &reused_buckets[&bucket])?;
                        }
                    }
                    let _ = slots.recv();
                }
            }
            Ok(())
        })();
        // Whoever still waits for a slot or a result stops.
        drop((results, slots));
        let read = reader
            .join()
            .unwrap_or_else(|_| Err(anyhow!("the reader of the folder failed")));
        (read, wrote)
    });
    if wrote.is_err() || read.is_err() {
        packs.cleanup();
    }
    wrote?;
    read?;
    ensure!(
        packs.blocks.len() == pieces.len(),
        "a packer thread stopped early"
    );
    packs.end_pack()?;
    Ok(Cut {
        content: Content {
            files,
            blocks: packs.blocks,
            packs: packs.packs,
        },
        compressed: compressed.into_inner(),
        written: packs.written,
    })
}
