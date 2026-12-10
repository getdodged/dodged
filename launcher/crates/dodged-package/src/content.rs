//! The content of a game (`content.json`, protocol §4) as one model: files,
//! blocks and packs. The bytes of the files one after another are the
//! decoded blocks one after another; a block lies in its pack right after
//! the previous block of that pack. The old form of `content.json` (whole
//! files, no `blocks/1`) reads into the same model.
use crate::{
    check_files, empty_hash, link_free, newer_client, parse, validate_object,
    validate_relative_path, Hash, ObjectRef, PackageFile, MAX_CONTENT_BYTES, MAX_OBJECT_BYTES,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};

/// `requires`: `content.json` (and `payload.source`) is written in blocks.
pub const BLOCKS: &str = "blocks/1";
/// Limits of `blocks/1` (§4): the bytes of a block, decoded and stored, the
/// bytes of a pack, the number of blocks. A file may be of any size there.
pub const MAX_BLOCK_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_PACK_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_BLOCKS: usize = 1_000_000;

/// How a block is stored in its pack.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Codec {
    /// As it is: `stored` equals `size`.
    Raw,
    /// One zstd frame ([`crate::decode_block`]).
    Zstd,
}

impl Codec {
    pub fn name(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Zstd => "zstd",
        }
    }

    /// An unknown name is the refusal of §1.2.
    fn named(name: &str) -> Result<Self> {
        match name {
            "raw" => Ok(Self::Raw),
            "zstd" => Ok(Self::Zstd),
            other => Err(newer_client(&format!("codec {other}"))),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Block {
    /// Length and BLAKE3 of the decoded bytes.
    pub size: u64,
    pub blake3: Hash,
    /// Index into `Content::packs`.
    pub pack: u32,
    pub codec: Codec,
    /// Length of the block in its pack.
    pub stored: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Content {
    pub files: Vec<PackageFile>,
    pub blocks: Vec<Block>,
    /// The network objects that hold the blocks.
    pub packs: Vec<ObjectRef>,
}

/// A pack of whole files, for [`Content::whole_files`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pack {
    pub object: ObjectRef,
    /// Indexes into the files, in file order.
    pub members: Vec<usize>,
}

#[derive(Deserialize, Serialize)]
struct FileWire {
    path: String,
    size: u64,
    #[serde(with = "crate::hash_hex")]
    blake3: Hash,
    /// The old form only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pack: Option<u32>,
}

#[derive(Deserialize, Serialize)]
struct OldWire {
    files: Vec<FileWire>,
    packs: Vec<ObjectRef>,
}

#[derive(Deserialize, Serialize)]
struct BlockWire {
    size: u64,
    #[serde(with = "crate::hash_hex")]
    blake3: Hash,
    pack: u32,
    codec: String,
    stored: u64,
}

#[derive(Deserialize, Serialize)]
struct BlocksWire {
    files: Vec<FileWire>,
    blocks: Vec<BlockWire>,
    packs: Vec<ObjectRef>,
}

fn bounded(bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.len() as u64 <= MAX_CONTENT_BYTES,
        "content exceeds {MAX_CONTENT_BYTES} bytes"
    );
    Ok(())
}

fn files(wire: Vec<FileWire>) -> Vec<PackageFile> {
    let file = |file: FileWire| PackageFile {
        path: file.path,
        size: file.size,
        blake3: file.blake3,
    };
    wire.into_iter().map(file).collect()
}

impl Content {
    /// The old form: every non-empty file is one block stored as it is; a
    /// file outside the packs is a pack of its own.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        bounded(bytes)?;
        let wire: OldWire = parse("content", bytes)?;
        let mut packs: Vec<Pack> = wire
            .packs
            .into_iter()
            .map(|object| Pack {
                object,
                members: Vec::new(),
            })
            .collect();
        for (index, file) in wire.files.iter().enumerate() {
            if let Some(pack) = file.pack {
                packs
                    .get_mut(pack as usize)
                    .with_context(|| format!("file {:?} names a missing pack {pack}", file.path))?
                    .members
                    .push(index);
            }
        }
        Self::whole_files(files(wire.files), packs)
    }

    /// The form of `blocks/1`.
    pub fn decode_blocks(bytes: &[u8]) -> Result<Self> {
        bounded(bytes)?;
        let wire: BlocksWire = parse("content", bytes)?;
        let blocks = wire
            .blocks
            .into_iter()
            .map(|block| {
                Ok(Block {
                    size: block.size,
                    blake3: block.blake3,
                    pack: block.pack,
                    codec: Codec::named(&block.codec)?,
                    stored: block.stored,
                })
            })
            .collect::<Result<_>>()?;
        let content = Self {
            files: files(wire.files),
            blocks,
            packs: wire.packs,
        };
        content.validate(true)?;
        Ok(content)
    }

    /// Whole files stored as they are: `packs` name their member files, a
    /// non-empty file outside them becomes a pack of its own after them.
    pub fn whole_files(files: Vec<PackageFile>, packs: Vec<Pack>) -> Result<Self> {
        let mut pack_of = vec![None; files.len()];
        for (index, pack) in packs.iter().enumerate() {
            ensure!(!pack.members.is_empty(), "a pack has no files");
            let mut total = 0u64;
            let mut previous = None;
            for &member in &pack.members {
                let file = files.get(member).context("pack member is not a file")?;
                ensure!(
                    previous < Some(member),
                    "pack members must follow file order"
                );
                ensure!(
                    pack_of[member].replace(index as u32).is_none(),
                    "a file lies in two packs: {:?}",
                    file.path
                );
                previous = Some(member);
                total = total.checked_add(file.size).context("pack size overflow")?;
            }
            ensure!(
                total == pack.object.size,
                "pack size differs from its files"
            );
        }
        let mut packs: Vec<ObjectRef> = packs.into_iter().map(|pack| pack.object).collect();
        let mut blocks = Vec::new();
        for (file, pack) in files.iter().zip(pack_of) {
            if file.size == 0 {
                continue;
            }
            let pack = pack.unwrap_or_else(|| {
                packs.push(ObjectRef::from(file));
                packs.len() as u32 - 1
            });
            blocks.push(Block {
                size: file.size,
                blake3: file.blake3,
                pack,
                codec: Codec::Raw,
                stored: file.size,
            });
        }
        let content = Self {
            files,
            blocks,
            packs,
        };
        content.validate(false)?;
        Ok(content)
    }

    /// Compact JSON of the old form, for a content of whole files stored as
    /// they are ([`Content::plain_files`]). A pack that is one file is
    /// written as a file outside the packs: the same object.
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate(false)?;
        let places = self.plain_files()?;
        let mut blocks = vec![0u32; self.packs.len()];
        for block in &self.blocks {
            blocks[block.pack as usize] += 1;
        }
        let mut alone = vec![false; self.packs.len()];
        for (file, place) in self.files.iter().zip(&places) {
            if let Some((pack, _)) = *place {
                alone[pack] = blocks[pack] == 1 && self.packs[pack] == ObjectRef::from(file);
            }
        }
        let mut number = vec![None; self.packs.len()];
        let mut packs = Vec::new();
        for (pack, object) in self.packs.iter().enumerate() {
            if !alone[pack] {
                number[pack] = Some(packs.len() as u32);
                packs.push(*object);
            }
        }
        let files = self
            .files
            .iter()
            .zip(&places)
            .map(|(file, place)| FileWire {
                path: file.path.clone(),
                size: file.size,
                blake3: file.blake3,
                pack: place.and_then(|(pack, _)| number[pack]),
            })
            .collect();
        Ok(serde_json::to_vec(&OldWire { files, packs })?)
    }

    /// Compact JSON of `blocks/1`.
    pub fn encode_blocks(&self) -> Result<Vec<u8>> {
        self.validate(true)?;
        let wire = BlocksWire {
            files: self
                .files
                .iter()
                .map(|file| FileWire {
                    path: file.path.clone(),
                    size: file.size,
                    blake3: file.blake3,
                    pack: None,
                })
                .collect(),
            blocks: self
                .blocks
                .iter()
                .map(|block| BlockWire {
                    size: block.size,
                    blake3: block.blake3,
                    pack: block.pack,
                    codec: block.codec.name().into(),
                    stored: block.stored,
                })
                .collect(),
            packs: self.packs.clone(),
        };
        Ok(serde_json::to_vec(&wire)?)
    }

    /// The rules of the model. `blocks` chooses the limits: those of
    /// `blocks/1`, or the object limit of the old form.
    fn validate(&self, blocks: bool) -> Result<()> {
        check_files(&self.files, !blocks)?;
        ensure!(
            self.blocks.len() <= MAX_BLOCKS,
            "more than {MAX_BLOCKS} blocks"
        );
        let mut stored = vec![0u64; self.packs.len()];
        let mut decoded = 0u64;
        for block in &self.blocks {
            ensure!(
                block.size > 0 && block.stored > 0 && block.blake3 != empty_hash(),
                "a block is empty"
            );
            ensure!(
                !blocks || block.size <= MAX_BLOCK_BYTES,
                "a block is bigger than {MAX_BLOCK_BYTES} bytes"
            );
            ensure!(
                !blocks || block.stored <= MAX_BLOCK_BYTES,
                "a block is stored in more than {MAX_BLOCK_BYTES} bytes"
            );
            ensure!(
                block.codec != Codec::Raw || block.stored == block.size,
                "a raw block must be stored as it is"
            );
            let pack = stored
                .get_mut(block.pack as usize)
                .with_context(|| format!("a block names a missing pack {}", block.pack))?;
            *pack = pack
                .checked_add(block.stored)
                .context("pack size overflow")?;
            decoded = decoded
                .checked_add(block.size)
                .context("content size overflow")?;
        }
        let listed = self
            .files
            .iter()
            .try_fold(0u64, |sum, file| sum.checked_add(file.size))
            .context("content size overflow")?;
        ensure!(listed == decoded, "files and blocks differ in size");
        let mut sizes: HashMap<Hash, u64> = self
            .files
            .iter()
            .map(|file| (file.blake3, file.size))
            .collect();
        for (pack, stored) in self.packs.iter().zip(stored) {
            if blocks {
                ensure!(
                    pack.size <= MAX_PACK_BYTES,
                    "a pack is bigger than {MAX_PACK_BYTES} bytes"
                );
            }
            validate_object(pack, false)?;
            ensure!(stored > 0, "a pack has no blocks");
            ensure!(stored == pack.size, "pack size differs from its blocks");
            if let Some(size) = sizes.insert(pack.blake3, pack.size) {
                ensure!(size == pack.size, "one hash has conflicting sizes");
            }
        }
        Ok(())
    }

    /// The offset of every block in its pack.
    pub fn offsets(&self) -> Result<Vec<u64>> {
        let mut next = vec![0u64; self.packs.len()];
        self.blocks
            .iter()
            .map(|block| {
                let next = next
                    .get_mut(block.pack as usize)
                    .context("a block names a missing pack")?;
                let offset = *next;
                *next = offset
                    .checked_add(block.stored)
                    .context("pack size overflow")?;
                Ok(offset)
            })
            .collect()
    }

    /// Where every file lies as it is: the index of its pack and the offset
    /// in it; `None` for an empty file. Refused unless every non-empty file
    /// is one raw block (the old form is always so).
    pub fn plain_files(&self) -> Result<Vec<Option<(usize, u64)>>> {
        let offsets = self.offsets()?;
        let mut blocks = self.blocks.iter().zip(offsets);
        let places = self
            .files
            .iter()
            .map(|file| {
                if file.size == 0 {
                    return Ok(None);
                }
                let (block, offset) = blocks.next().context("a file has no block")?;
                ensure!(
                    block.codec == Codec::Raw
                        && block.size == file.size
                        && block.blake3 == file.blake3,
                    "the files are cut into blocks"
                );
                Ok(Some((block.pack as usize, offset)))
            })
            .collect::<Result<_>>()?;
        ensure!(blocks.next().is_none(), "a block belongs to no file");
        Ok(places)
    }

    pub fn file(&self, path: &str) -> Option<&PackageFile> {
        self.files.iter().find(|file| file.path == path)
    }

    /// For a pack whose blocks are all stored uncompressed (`Codec::Raw`),
    /// returns the ordered slices of installed files whose concatenation is
    /// byte-for-byte identical to the pack; `None` if any block is compressed
    /// or the pack is empty/missing. Adjacent slices of the same file are
    /// merged into one.
    pub fn raw_pack_slices(&self, pack_index: usize) -> Option<Vec<PackSlice>> {
        let pack = self.packs.get(pack_index)?;
        let target = u32::try_from(pack_index).ok()?;
        let mut slices: Vec<PackSlice> = Vec::new();
        let mut total = 0u64;
        let (mut file_idx, mut file_off) = (0usize, 0u64);
        for block in &self.blocks {
            let mut left = block.size;
            let want = block.pack == target;
            if want && (block.codec != Codec::Raw || block.stored != block.size) {
                return None;
            }
            while left > 0 {
                let file = self.files.get(file_idx)?;
                if file_off >= file.size {
                    file_idx += 1;
                    file_off = 0;
                    continue;
                }
                let take = left.min(file.size - file_off);
                if want {
                    if let Some(last) = slices
                        .last_mut()
                        .filter(|s| s.path == file.path && s.offset + s.len == file_off)
                    {
                        last.len = last.len.checked_add(take)?;
                    } else {
                        slices.push(PackSlice {
                            path: file.path.clone(),
                            offset: file_off,
                            len: take,
                        });
                    }
                    total = total.checked_add(take)?;
                }
                file_off += take;
                left -= take;
            }
        }
        (total == pack.size && !slices.is_empty()).then_some(slices)
    }

    /// Total unique byte size of packs whose blocks are all `Codec::Raw` (once
    /// materialized into game files, these packs need no second copy on disk).
    pub fn raw_pack_bytes(&self) -> u64 {
        let mut raw = vec![true; self.packs.len()];
        let mut seen = vec![false; self.packs.len()];
        for block in &self.blocks {
            if let Some(slot) = raw.get_mut(block.pack as usize) {
                seen[block.pack as usize] = true;
                if block.codec != Codec::Raw || block.stored != block.size {
                    *slot = false;
                }
            }
        }
        let mut unique = BTreeSet::new();
        let mut total = 0u64;
        for (i, pack) in self.packs.iter().enumerate() {
            if raw[i] && seen[i] && unique.insert(pack.blake3) {
                total = total.saturating_add(pack.size);
            }
        }
        total
    }
}

/// Maximum size of a serialized `<hash>.slices` map file.
pub const MAX_SLICES_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum byte length of `PackSlices.base` (prevents PathBuf RAM amplification).
const MAX_SLICES_BASE_BYTES: usize = 4096;

/// One contiguous byte range inside an installed game file.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PackSlice {
    pub path: String,
    pub offset: u64,
    pub len: u64,
}

/// Map of a pure-Raw installed pack onto its materialized game files
/// (`<library>/packs/<hash>.slices`), so the pack can be seeded and reused for
/// delta updates without keeping a duplicate `.pack` copy on disk.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PackSlices {
    pub base: PathBuf,
    pub slices: Vec<PackSlice>,
}

impl PackSlices {
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.len() as u64 <= MAX_SLICES_BYTES,
            "pack slices map exceeds {MAX_SLICES_BYTES} bytes"
        );
        let map: Self = serde_json::from_slice(bytes).context("invalid pack slices map")?;
        validate_slices_base(&map.base)?;
        ensure!(!map.slices.is_empty(), "pack slices map is empty");
        ensure!(
            map.slices.len() <= MAX_BLOCKS,
            "pack slices map exceeds {MAX_BLOCKS} entries"
        );
        let mut total = 0u64;
        for slice in &map.slices {
            validate_relative_path(&slice.path)?;
            ensure!(slice.len > 0, "empty slice in pack slices map");
            ensure!(
                slice.offset.checked_add(slice.len).is_some(),
                "slice offset overflow"
            );
            total = total
                .checked_add(slice.len)
                .context("pack slices total overflow")?;
        }
        ensure!(
            total > 0 && total <= MAX_OBJECT_BYTES,
            "pack slices total out of bounds"
        );
        Ok(map)
    }

    /// Reads and validates a `.slices` map from disk with a strict byte bound
    /// and link check (no unbounded `fs::read`).
    pub fn read_file(path: &Path) -> Result<Self> {
        let Some(meta) = link_free(path)? else {
            anyhow::bail!("missing pack slices map {}", path.display());
        };
        ensure!(
            meta.is_file(),
            "pack slices map is not a file: {}",
            path.display()
        );
        ensure!(
            meta.len() <= MAX_SLICES_BYTES,
            "pack slices map exceeds {MAX_SLICES_BYTES} bytes"
        );
        let file = File::open(path)
            .with_context(|| format!("open pack slices map {}", path.display()))?;
        let mut bytes = Vec::with_capacity(meta.len().min(64 * 1024) as usize);
        file.take(MAX_SLICES_BYTES + 1)
            .read_to_end(&mut bytes)
            .with_context(|| format!("read pack slices map {}", path.display()))?;
        Self::decode(&bytes)
    }

    pub fn total_len(&self) -> u64 {
        self.slices
            .iter()
            .map(|s| s.len)
            .fold(0u64, u64::saturating_add)
    }
}

fn validate_slices_base(base: &Path) -> Result<()> {
    ensure!(base.is_absolute(), "pack slices base must be absolute");
    ensure!(
        base.as_os_str().len() <= MAX_SLICES_BASE_BYTES,
        "pack slices base path is too long"
    );
    let raw = base.to_string_lossy();
    ensure!(
        base.parent().is_some() && !raw.ends_with(['\\', '/']),
        "pack slices base must be a directory path without a trailing separator"
    );
    for component in base.components() {
        match component {
            Component::ParentDir | Component::CurDir => {
                anyhow::bail!("pack slices base must not contain relative segments");
            }
            // Windows verbatim `\\?\` paths treat literal `.` / `..` as Normal components.
            Component::Normal(seg) if seg == "." || seg == ".." => {
                anyhow::bail!("pack slices base must not contain relative segments");
            }
            #[cfg(windows)]
            Component::Prefix(prefix) => {
                use std::path::Prefix;
                ensure!(
                    matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)),
                    "pack slices base must be a local disk path"
                );
            }
            _ => {}
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct ResolvedSliceEntry {
    rel: String,
    pack_start: u64,
    pack_end: u64,
    file_offset: u64,
}

/// Validated, memory-compact slice table shared by `dodged-net` and `dodged-core`.
/// Stores `base` once (never cloned per slice) and verifies link-free paths and
/// optional root confinement at load time.
#[derive(Clone, Debug)]
pub struct ResolvedSlices {
    base: Arc<PathBuf>,
    slices: Vec<ResolvedSliceEntry>,
    total: u64,
}

impl ResolvedSlices {
    /// Loads `slices_path`, checks every ancestor and target file is link-free
    /// and large enough, and when `allowed_roots` is `Some`, enforces that
    /// `base` canonicalizes inside one of those roots.
    pub fn load(
        slices_path: &Path,
        expected_size: Option<u64>,
        allowed_roots: Option<&[PathBuf]>,
    ) -> Result<Self> {
        let map = PackSlices::read_file(slices_path)?;
        let total = map.total_len();
        if let Some(expected) = expected_size {
            ensure!(
                total == expected,
                "installed slices size ({total}) does not match state ({expected})"
            );
        }
        let base = fs::canonicalize(&map.base)
            .with_context(|| format!("resolve slice base {}", map.base.display()))?;
        ensure!(
            base.is_dir(),
            "slice base is not a directory: {}",
            base.display()
        );
        let check_dir = |ancestor: &Path| -> Result<()> {
            let Some(meta) = link_free(ancestor)? else {
                anyhow::bail!("missing slice ancestor {}", ancestor.display());
            };
            ensure!(
                meta.is_dir(),
                "slice ancestor is not a directory: {}",
                ancestor.display()
            );
            Ok(())
        };
        if let Some(roots) = allowed_roots {
            // Inside an AppContainer the process has no metadata access to
            // ungranted parents above `allowed_roots` (such as `\\?\C:\`).
            // The host validated each allowed root before granting it; enforce
            // both canonical and lexical confinement, then verify every
            // directory from `map.base` up to (and including) the matched root.
            let matched = roots.iter().find_map(|root| {
                let canon = fs::canonicalize(root).ok()?;
                path_within(&base, &canon).then_some((root.as_path(), canon))
            });
            let Some((raw_root, canon_root)) = matched else {
                anyhow::bail!(
                    "slice base {} is outside allowed library roots",
                    base.display()
                );
            };
            let lexically_within =
                path_within(&map.base, raw_root) || path_within(&map.base, &canon_root);
            ensure!(
                lexically_within,
                "slice base {} is outside allowed library roots",
                map.base.display()
            );
            for ancestor in map.base.ancestors() {
                if ancestor.parent().is_none()
                    || (!path_within(ancestor, raw_root) && !path_within(ancestor, &canon_root))
                {
                    break;
                }
                check_dir(ancestor)?;
            }
        } else {
            for ancestor in map.base.ancestors() {
                if ancestor.parent().is_none() {
                    break;
                }
                check_dir(ancestor)?;
            }
        }
        let mut checked_dirs = BTreeSet::new();
        checked_dirs.insert(base.clone());
        let mut entries = Vec::with_capacity(map.slices.len());
        let mut pack_start = 0u64;
        for slice in map.slices {
            let mut cursor = base.clone();
            let mut parts = slice.path.split('/').peekable();
            while let Some(part) = parts.next() {
                cursor.push(part);
                if parts.peek().is_some() {
                    if checked_dirs.insert(cursor.clone()) {
                        let Some(meta) = link_free(&cursor)? else {
                            anyhow::bail!("missing slice directory {}", cursor.display());
                        };
                        ensure!(
                            meta.is_dir(),
                            "slice ancestor is not a directory: {}",
                            cursor.display()
                        );
                    }
                }
            }
            let Some(meta) = link_free(&cursor)? else {
                anyhow::bail!("missing slice target {}", cursor.display());
            };
            ensure!(
                meta.is_file(),
                "slice target is not a plain file: {}",
                cursor.display()
            );
            let need = slice
                .offset
                .checked_add(slice.len)
                .context("slice range overflow")?;
            ensure!(
                meta.len() >= need,
                "slice target {} is shorter than required ({} < {need})",
                cursor.display(),
                meta.len()
            );
            let pack_end = pack_start + slice.len;
            entries.push(ResolvedSliceEntry {
                rel: slice.path,
                pack_start,
                pack_end,
                file_offset: slice.offset,
            });
            pack_start = pack_end;
        }
        Ok(Self {
            base: Arc::new(base),
            slices: entries,
            total,
        })
    }

    pub fn total_len(&self) -> u64 {
        self.total
    }

    /// Verifies that every backing file still opens via `opener` and covers
    /// its slice range. Useful for liveness checks without hashing all bytes.
    pub fn verify_backing(&self, opener: impl Fn(&Path) -> io::Result<File>) -> bool {
        let mut last: Option<(&str, u64)> = None;
        for slice in &self.slices {
            let need = match slice.file_offset.checked_add(slice.pack_end - slice.pack_start) {
                Some(need) => need,
                None => return false,
            };
            let len = match last {
                Some((rel, len)) if rel == slice.rel.as_str() => len,
                _ => {
                    let Ok(file) = opener(&self.slice_path(&slice.rel)) else {
                        return false;
                    };
                    let Ok(meta) = file.metadata() else {
                        return false;
                    };
                    if !meta.is_file() {
                        return false;
                    }
                    let len = meta.len();
                    last = Some((slice.rel.as_str(), len));
                    len
                }
            };
            if len < need {
                return false;
            }
        }
        true
    }

    fn slice_path(&self, rel: &str) -> PathBuf {
        rel.split('/')
            .fold((*self.base).clone(), |acc, part| acc.join(part))
    }
}

fn path_within(path: &Path, root: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::Prefix;
        let norm_component = |c: Component<'_>| -> Option<String> {
            match c {
                Component::Prefix(p) => match p.kind() {
                    Prefix::Disk(d) | Prefix::VerbatimDisk(d) => {
                        Some(format!("{}:", (d as char).to_ascii_lowercase()))
                    }
                    _ => Some(p.as_os_str().to_string_lossy().to_lowercase()),
                },
                Component::RootDir => Some("\\".to_owned()),
                Component::Normal(seg) => Some(seg.to_string_lossy().to_lowercase()),
                Component::CurDir => None,
                Component::ParentDir => Some("..".to_owned()),
            }
        };
        let p: Vec<String> = path.components().filter_map(norm_component).collect();
        let r: Vec<String> = root.components().filter_map(norm_component).collect();
        !r.is_empty() && p.len() >= r.len() && p[..r.len()] == r[..]
    }
    #[cfg(not(windows))]
    {
        path.starts_with(root)
    }
}

/// Shared sequential and random-access reader over [`ResolvedSlices`],
/// parameterized by the caller's file opener (`open_shared_read` in
/// `dodged-net`, `open_read` in `dodged-core`).
pub struct SlicesReader<O> {
    slices: Arc<ResolvedSlices>,
    pos: u64,
    open: Mutex<Option<(usize, File)>>,
    opener: O,
}

impl<O: Fn(&Path) -> io::Result<File>> SlicesReader<O> {
    pub fn new(slices: Arc<ResolvedSlices>, opener: O) -> Self {
        Self {
            slices,
            pos: 0,
            open: Mutex::new(None),
            opener,
        }
    }

    pub fn len(&self) -> u64 {
        self.slices.total
    }

    pub fn is_empty(&self) -> bool {
        self.slices.total == 0
    }

    /// Reads up to `buf.len()` bytes at `offset`, returning a short read if an
    /// underlying game file was truncated (matching `ReadAt` semantics).
    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || offset >= self.slices.total {
            return Ok(0);
        }
        let want = buf.len().min((self.slices.total - offset) as usize);
        let mut guard = self.open.lock().unwrap_or_else(|e| e.into_inner());
        let mut cursor = offset;
        let mut written = 0usize;
        while written < want {
            let idx = self
                .slices
                .slices
                .partition_point(|s| s.pack_end <= cursor);
            let Some(slice) = self.slices.slices.get(idx) else {
                break;
            };
            let local_off = cursor - slice.pack_start;
            let take = (want - written).min((slice.pack_end - cursor) as usize);
            if !matches!(&*guard, Some((open_idx, _)) if *open_idx == idx) {
                let path = self.slices.slice_path(&slice.rel);
                *guard = Some((idx, (self.opener)(&path)?));
            }
            let (_, file) = guard.as_mut().expect("opened above");
            file.seek(SeekFrom::Start(slice.file_offset + local_off))?;
            let mut slice_read = 0usize;
            while slice_read < take {
                let n = file.read(&mut buf[written + slice_read..written + take])?;
                if n == 0 {
                    return Ok(written + slice_read);
                }
                slice_read += n;
            }
            cursor += take as u64;
            written += take;
        }
        Ok(written)
    }
}

impl<O: Fn(&Path) -> io::Result<File>> Read for SlicesReader<O> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.read_at(self.pos, buf)?;
        self.pos = self.pos.saturating_add(n as u64);
        Ok(n)
    }
}

impl<O: Fn(&Path) -> io::Result<File>> Seek for SlicesReader<O> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let next = match from {
            SeekFrom::Start(offset) => offset as i128,
            SeekFrom::End(delta) => self.slices.total as i128 + delta as i128,
            SeekFrom::Current(delta) => self.pos as i128 + delta as i128,
        };
        let next = u64::try_from(next)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "seek out of range"))?;
        self.pos = next;
        Ok(self.pos)
    }
}

#[cfg(test)]
mod slice_tests {
    use super::*;

    #[test]
    fn raw_pack_slices_maps_and_merges_uncompressed_packs_only() -> Result<()> {
        let h = |b: u8| [b; 32];
        let content = Content {
            files: vec![
                PackageFile {
                    path: "a.bin".into(),
                    size: 100,
                    blake3: h(1),
                },
                PackageFile {
                    path: "empty.txt".into(),
                    size: 0,
                    blake3: empty_hash(),
                },
                PackageFile {
                    path: "big.pak".into(),
                    size: 300,
                    blake3: h(2),
                },
                PackageFile {
                    path: "text.cfg".into(),
                    size: 50,
                    blake3: h(3),
                },
            ],
            blocks: vec![
                // Pack 0: pure-raw spanning a.bin (100) + start of big.pak (100), in two blocks
                Block {
                    size: 100,
                    blake3: h(10),
                    pack: 0,
                    codec: Codec::Raw,
                    stored: 100,
                },
                Block {
                    size: 50,
                    blake3: h(11),
                    pack: 0,
                    codec: Codec::Raw,
                    stored: 50,
                },
                Block {
                    size: 50,
                    blake3: h(12),
                    pack: 0,
                    codec: Codec::Raw,
                    stored: 50,
                },
                // Pack 1: pure-raw rest of big.pak (200) in two adjacent 100-byte blocks
                Block {
                    size: 100,
                    blake3: h(13),
                    pack: 1,
                    codec: Codec::Raw,
                    stored: 100,
                },
                Block {
                    size: 100,
                    blake3: h(14),
                    pack: 1,
                    codec: Codec::Raw,
                    stored: 100,
                },
                // Pack 2: zstd compressed text.cfg
                Block {
                    size: 50,
                    blake3: h(15),
                    pack: 2,
                    codec: Codec::Zstd,
                    stored: 20,
                },
            ],
            packs: vec![
                ObjectRef {
                    blake3: h(20),
                    size: 200,
                },
                ObjectRef {
                    blake3: h(21),
                    size: 200,
                },
                ObjectRef {
                    blake3: h(22),
                    size: 20,
                },
            ],
        };
        assert_eq!(
            content.raw_pack_slices(0),
            Some(vec![
                PackSlice {
                    path: "a.bin".into(),
                    offset: 0,
                    len: 100
                },
                PackSlice {
                    path: "big.pak".into(),
                    offset: 0,
                    len: 100
                },
            ])
        );
        assert_eq!(
            content.raw_pack_slices(1),
            Some(vec![PackSlice {
                path: "big.pak".into(),
                offset: 100,
                len: 200
            }])
        );
        assert_eq!(content.raw_pack_slices(2), None);
        assert_eq!(content.raw_pack_bytes(), 400);

        let base = if cfg!(windows) {
            PathBuf::from(r"D:\DODGEDLibrary\common\Game\releases\abc\files")
        } else {
            PathBuf::from("/tmp/common/Game/releases/abc/files")
        };
        let map = PackSlices {
            base,
            slices: content.raw_pack_slices(0).unwrap(),
        };
        let decoded = PackSlices::decode(&serde_json::to_vec(&map)?)?;
        assert_eq!(decoded, map);
        assert_eq!(decoded.total_len(), 200);
        Ok(())
    }

    #[test]
    fn resolved_slices_enforces_root_confinement_path_checks_and_short_reads() -> Result<()> {
        use std::io::{Read, Seek, SeekFrom};

        let root = tempfile::tempdir()?;
        let allowed = root.path().join("common");
        let inside = allowed.join("Game").join("files");
        let outside = root.path().join("secret");
        fs::create_dir_all(&inside)?;
        fs::create_dir_all(&outside)?;
        fs::write(inside.join("a.bin"), b"0123456789")?;
        fs::write(outside.join("x.bin"), b"secretdata")?;

        // Relative `..` in base is rejected by decode.
        let bad_base = PackSlices {
            base: inside.join("..").join("files"),
            slices: vec![PackSlice {
                path: "a.bin".into(),
                offset: 0,
                len: 10,
            }],
        };
        assert!(PackSlices::decode(&serde_json::to_vec(&bad_base)?).is_err());

        // Base outside `allowed_roots` is rejected by ResolvedSlices::load.
        let escape_path = root.path().join("escape.slices");
        fs::write(
            &escape_path,
            serde_json::to_vec(&PackSlices {
                base: outside.clone(),
                slices: vec![PackSlice {
                    path: "x.bin".into(),
                    offset: 0,
                    len: 10,
                }],
            })?,
        )?;
        assert!(ResolvedSlices::load(&escape_path, Some(10), Some(&[allowed.clone()])).is_err());

        // Valid slices inside `allowed_roots` loads, reads across ranges, rejects seek overflow,
        // and fails cleanly instead of looping if the underlying file shrinks after load.
        let ok_path = root.path().join("ok.slices");
        fs::write(
            &ok_path,
            serde_json::to_vec(&PackSlices {
                base: inside.clone(),
                slices: vec![PackSlice {
                    path: "a.bin".into(),
                    offset: 2,
                    len: 6,
                }],
            })?,
        )?;
        let resolved = ResolvedSlices::load(&ok_path, Some(6), Some(&[allowed]))?;
        let mut reader = SlicesReader::new(Arc::new(resolved), |p| fs::File::open(p));
        let mut buf = Vec::new();
        reader.read_to_end(&mut buf)?;
        assert_eq!(buf, b"234567");
        assert!(reader.seek(SeekFrom::End(-100)).is_err());
        assert!(reader.seek(SeekFrom::Current(-100)).is_err());
        reader.seek(SeekFrom::Start(u64::MAX))?;
        assert!(reader.seek(SeekFrom::Current(1)).is_err());

        // Truncate the backing file after load -> `read_at` returns a short read
        // (1 byte from offset 2 of 3) and `read_exact` returns UnexpectedEof.
        fs::write(inside.join("a.bin"), b"012")?;
        let mut out = [0u8; 6];
        assert_eq!(reader.read_at(0, &mut out)?, 1);
        reader.seek(SeekFrom::Start(0))?;
        let err = reader.read_exact(&mut out).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn path_within_handles_cyrillic_casing_verbatim_prefixes_and_rejects_traversal() {
        assert!(path_within(
            Path::new(r"\\?\D:\ИГРЫ\common\Игра\files"),
            Path::new(r"d:\игры\common")
        ));
        assert!(path_within(
            Path::new(r"D:\Lib\\common\Game"),
            Path::new(r"D:\Lib\common")
        ));
        assert!(!path_within(
            Path::new(r"D:\Lib\common2\Game"),
            Path::new(r"D:\Lib\common")
        ));
        assert!(validate_slices_base(Path::new(r"\\?\C:\a\..\b")).is_err());
        assert!(validate_slices_base(Path::new(r"C:\Lib\common\Game\")).is_err());
    }
}
