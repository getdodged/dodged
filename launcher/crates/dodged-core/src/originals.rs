//! Local original-game inputs. Steam metadata only discovers candidates; exact
//! declared sizes and hashes authorize a supported source variant. Originals
//! are opened read-only and never copied into Store's content-addressed store.

mod keyvalues;
mod steam;

pub use steam::{discover_source, discover_source_in};

use anyhow::{bail, ensure, Context, Result};
use dodged_package::{validate_relative_path, AssetSource, Hash};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

const MAX_PINNED_DIRECTORIES: usize = 4096;

/// A discovery hint, not a verified installation or proof of a Steam license.
#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceCandidate {
    pub root: PathBuf,
    pub build_id: Option<String>,
}

/// Local state only. Neither this root nor source bytes belong in a release.
#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceBinding {
    pub source_id: String,
    pub product_key: String,
    pub root: PathBuf,
    pub variant: String,
    pub fingerprint: String,
}

impl SourceBinding {
    /// True when this binding names `source` and matches the exact declared
    /// files, sizes and BLAKE3 hashes of its variant in `source`.
    pub fn matches_source(&self, source: &AssetSource) -> bool {
        self.source_id == source.id
            && self.product_key == source.product.key()
            && source
                .variants
                .iter()
                .find(|variant| variant.id == self.variant)
                .is_some_and(|variant| {
                    let files = variant
                        .files
                        .iter()
                        .map(|f| (f.path.as_str(), f.size, &f.blake3));
                    fingerprint_of(&source.product.key(), files) == self.fingerprint
                })
    }
}

#[derive(Debug)]
pub struct OpenedInput {
    pub source_id: String,
    /// Logical path relative to the declared source, never the local root.
    pub path: String,
    pub size: u64,
    pub blake3: Hash,
    /// Read-only, positioned at zero. Do not seek/read after passing a duplicate
    /// to the sandbox: DuplicateHandle shares the file position on Windows.
    pub file: File,
}

#[derive(Debug)]
pub struct ValidatedSource {
    pub binding: SourceBinding,
    pub inputs: Vec<OpenedInput>,
    // Ancestors cannot be renamed while validation opens the declared inputs.
    // Leaf handles remain pinned even if callers move `inputs` out of this value.
    _directories: Vec<File>,
}

/// Resolves a manual or derived source root (such as a mod `!Workshop/@Mod`
/// junction) to its real canonical directory before pinning and validating it.
pub fn resolve_source_root(root: &Path) -> Result<PathBuf> {
    validate_local_root(root)?;
    let canonical = fs::canonicalize(root).context("canonicalize original source root")?;
    let _pins = DirectoryPins::root(&canonical)?;
    Ok(canonical)
}

/// Validate a manually selected or discovered root against every supported
/// variant. Hashes always come from the same open handles returned to callers.
pub fn validate_source(source: &AssetSource, root: &Path) -> Result<ValidatedSource> {
    validate_source_inner(source, root, None)
}

/// Cancellation is checked between input files and 1 MiB hash reads.
pub fn validate_source_with_cancel(
    source: &AssetSource,
    root: &Path,
    cancel: &AtomicBool,
) -> Result<ValidatedSource> {
    validate_source_inner(source, root, Some(cancel))
}

fn validate_source_inner(
    source: &AssetSource,
    root: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<ValidatedSource> {
    check_cancel(cancel)?;
    source.validate()?;
    let mut directories = DirectoryPins::root(root)?;
    let root = fs::canonicalize(root).context("canonicalize original source root")?;
    let mut opened: HashMap<String, CachedInput> = HashMap::new();
    let mut last_error = String::new();
    for variant in &source.variants {
        check_cancel(cancel)?;
        let mut matches = true;
        for required in &variant.files {
            check_cancel(cancel)?;
            let cached = opened.entry(required.path.clone()).or_insert_with(|| {
                match open_input(&root, &required.path, &mut directories) {
                    Ok(input) => CachedInput::Open(input),
                    Err(error) => CachedInput::Unavailable(format!("{error:#}")),
                }
            });
            let size_ok = match cached {
                CachedInput::Open(input) => {
                    if input.size == required.size {
                        Ok(())
                    } else {
                        Err(anyhow::anyhow!(
                            "expected {} bytes, found {}",
                            required.size,
                            input.size
                        ))
                    }
                }
                CachedInput::Unavailable(error) => Err(anyhow::anyhow!(error.clone())),
            };
            if let Err(error) = size_ok {
                last_error = format!("{}: {error:#}", required.path);
                matches = false;
                break;
            }
        }
        if !matches {
            continue;
        }
        if variant.files.len() > 2 {
            let wanted: HashSet<&str> = variant.files.iter().map(|f| f.path.as_str()).collect();
            let mut unhashed: Vec<&mut InputFile> = opened
                .iter_mut()
                .filter_map(|(path, cached)| {
                    if wanted.contains(path.as_str()) {
                        if let CachedInput::Open(input) = cached {
                            if input.hash.is_none() {
                                return Some(input);
                            }
                        }
                    }
                    None
                })
                .collect();
            if unhashed.len() > 1 {
                let workers = std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(4)
                    .clamp(1, 8)
                    .min(unhashed.len());
                let chunk_size = unhashed.len().div_ceil(workers);
                std::thread::scope(|scope| {
                    for chunk in unhashed.chunks_mut(chunk_size) {
                        scope.spawn(move || {
                            for input in chunk {
                                if input.compute_hash(cancel).is_err() {
                                    break;
                                }
                            }
                        });
                    }
                });
            }
        }
        for required in &variant.files {
            check_cancel(cancel)?;
            let cached = opened
                .get_mut(&required.path)
                .expect("variant input already opened");
            let result = match cached {
                CachedInput::Open(input) => input.matches(required.size, &required.blake3, cancel),
                CachedInput::Unavailable(error) => Err(anyhow::anyhow!(error.clone())),
            };
            check_cancel(cancel)?;
            if let Err(error) = result {
                last_error = format!("{}: {error:#}", required.path);
                matches = false;
                break;
            }
        }
        if !matches {
            continue;
        }
        let mut inputs = Vec::with_capacity(variant.files.len());
        for required in &variant.files {
            let Some(CachedInput::Open(input)) = opened.remove(&required.path) else {
                unreachable!("all matching inputs are open");
            };
            inputs.push(OpenedInput {
                source_id: source.id.clone(),
                path: required.path.clone(),
                size: input.size,
                blake3: input.hash.expect("matching input is hashed"),
                file: input.file,
            });
        }
        let binding = SourceBinding {
            source_id: source.id.clone(),
            product_key: source.product.key(),
            root,
            variant: variant.id.clone(),
            fingerprint: source_fingerprint(source, &inputs),
        };
        return Ok(ValidatedSource {
            binding,
            inputs,
            _directories: directories.handles,
        });
    }
    bail!(
        "unsupported original source {} ({}): {}",
        source.id,
        source.product.key(),
        last_error
    )
}

/// Reopen persisted local state without trusting a cached path or fingerprint.
/// Updates/removals are reported to the caller for repair/re-selection.
#[cfg(test)]
pub fn reopen_source(source: &AssetSource, binding: &SourceBinding) -> Result<ValidatedSource> {
    reopen_source_inner(source, binding, None)
}

pub fn reopen_source_with_cancel(
    source: &AssetSource,
    binding: &SourceBinding,
    cancel: &AtomicBool,
) -> Result<ValidatedSource> {
    reopen_source_inner(source, binding, Some(cancel))
}

/// Fast reopen for game launch when a source was already validated and prepared:
/// pins directories and open handles, verifies file sizes and binding fingerprint,
/// and skips re-reading multi-gigabyte archives unless the source is small.
pub fn reopen_source_for_launch(
    source: &AssetSource,
    binding: &SourceBinding,
    cancel: &AtomicBool,
) -> Result<ValidatedSource> {
    check_cancel(Some(cancel))?;
    source.validate()?;
    ensure!(
        binding.source_id == source.id,
        "original source binding ID changed"
    );
    ensure!(
        binding.product_key == source.product.key(),
        "original source binding product changed"
    );
    let Some(variant) = source.variants.iter().find(|v| v.id == binding.variant) else {
        return reopen_source_inner(source, binding, Some(cancel));
    };
    let total_size: u64 = variant.files.iter().map(|f| f.size).sum();
    if total_size <= 64 * 1024 * 1024 {
        return reopen_source_inner(source, binding, Some(cancel));
    }
    let mut directories = DirectoryPins::root(&binding.root)?;
    let root = fs::canonicalize(&binding.root).context("canonicalize original source root")?;
    let mut inputs = Vec::with_capacity(variant.files.len());
    for required in &variant.files {
        check_cancel(Some(cancel))?;
        let input = open_input(&root, &required.path, &mut directories)?;
        ensure!(
            input.size == required.size,
            "{}: expected {} bytes, found {}",
            required.path,
            required.size,
            input.size
        );
        inputs.push(OpenedInput {
            source_id: source.id.clone(),
            path: required.path.clone(),
            size: input.size,
            blake3: required.blake3,
            file: input.file,
        });
    }
    let fingerprint = source_fingerprint(source, &inputs);
    ensure!(
        fingerprint == binding.fingerprint,
        "original source changed; validate the selected installation again"
    );
    Ok(ValidatedSource {
        binding: SourceBinding {
            source_id: source.id.clone(),
            product_key: source.product.key(),
            root,
            variant: variant.id.clone(),
            fingerprint,
        },
        inputs,
        _directories: directories.handles,
    })
}

fn reopen_source_inner(
    source: &AssetSource,
    binding: &SourceBinding,
    cancel: Option<&AtomicBool>,
) -> Result<ValidatedSource> {
    check_cancel(cancel)?;
    source.validate()?;
    ensure!(
        binding.source_id == source.id,
        "original source binding ID changed"
    );
    ensure!(
        binding.product_key == source.product.key(),
        "original source binding product changed"
    );
    let validated = validate_source_inner(source, &binding.root, cancel)?;
    ensure!(
        validated.binding.fingerprint == binding.fingerprint,
        "original source changed; validate the selected installation again"
    );
    Ok(validated)
}

fn check_cancel(cancel: Option<&AtomicBool>) -> Result<()> {
    ensure!(
        !cancel.is_some_and(|cancel| cancel.load(Ordering::Acquire)),
        "original source validation cancelled"
    );
    Ok(())
}

enum CachedInput {
    Open(InputFile),
    Unavailable(String),
}

struct InputFile {
    file: File,
    size: u64,
    hash: Option<Hash>,
}

impl InputFile {
    fn compute_hash(&mut self, cancel: Option<&AtomicBool>) -> Result<()> {
        if self.hash.is_none() {
            self.file
                .seek(SeekFrom::Start(0))
                .context("position original input")?;
            let mut hasher = blake3::Hasher::new();
            let mut buffer = vec![0u8; 1024 * 1024];
            loop {
                check_cancel(cancel)?;
                let read = self.file.read(&mut buffer).context("read original input")?;
                if read == 0 {
                    break;
                }
                hasher.update(&buffer[..read]);
            }
            self.file
                .seek(SeekFrom::Start(0))
                .context("rewind original input")?;
            self.hash = Some(*hasher.finalize().as_bytes());
        }
        Ok(())
    }

    fn matches(&mut self, size: u64, hash: &Hash, cancel: Option<&AtomicBool>) -> Result<()> {
        ensure!(
            self.size == size,
            "expected {size} bytes, found {}",
            self.size
        );
        self.compute_hash(cancel)?;
        ensure!(
            self.hash.as_ref() == Some(hash),
            "original input content hash differs"
        );
        Ok(())
    }
}

fn open_input(root: &Path, relative: &str, directories: &mut DirectoryPins) -> Result<InputFile> {
    validate_relative_path(relative)?;
    let mut path = root.to_path_buf();
    let parts: Vec<_> = relative.split('/').collect();
    for component in &parts[..parts.len() - 1] {
        path.push(component);
        directories.pin(&path)?;
    }
    path.push(parts[parts.len() - 1]);
    let file =
        open_pinned(&path, false).with_context(|| format!("open original input {relative}"))?;
    let size = file.metadata().context("read original input size")?.len();
    Ok(InputFile {
        file,
        size,
        hash: None,
    })
}

/// Root independent, order independent byte identity. No absolute user paths
/// enter preparation/cache keys; neither build IDs nor timestamps prove bytes.
fn source_fingerprint(source: &AssetSource, inputs: &[OpenedInput]) -> String {
    let files = inputs
        .iter()
        .map(|input| (input.path.as_str(), input.size, &input.blake3));
    fingerprint_of(&source.product.key(), files)
}

fn fingerprint_of<'a>(
    product_key: &str,
    files: impl IntoIterator<Item = (&'a str, u64, &'a Hash)>,
) -> String {
    let mut hash = blake3::Hasher::new();
    hash.update(b"dodged-original-source-v1\0");
    hash_field(&mut hash, product_key.as_bytes());
    let mut files: Vec<_> = files.into_iter().collect();
    files.sort_by(|a, b| a.0.cmp(b.0));
    for (path, size, blake3) in files {
        hash_field(&mut hash, path.as_bytes());
        hash.update(&size.to_le_bytes());
        hash.update(blake3);
    }
    hash.finalize().to_hex().to_string()
}

fn hash_field(hash: &mut blake3::Hasher, field: &[u8]) {
    hash.update(&(field.len() as u64).to_le_bytes());
    hash.update(field);
}

struct DirectoryPins {
    handles: Vec<File>,
    paths: HashSet<PathBuf>,
}

impl DirectoryPins {
    fn root(root: &Path) -> Result<Self> {
        validate_local_root(root)?;
        let mut pins = Self {
            handles: Vec::new(),
            paths: HashSet::new(),
        };
        // Pin parents before children; no parent can be replaced while its
        // descendants are resolved. No write/execute/ACL right is requested.
        for ancestor in root.ancestors().collect::<Vec<_>>().into_iter().rev() {
            pins.pin(ancestor)?;
        }
        Ok(pins)
    }
    fn pin(&mut self, directory: &Path) -> Result<()> {
        if !self.paths.contains(directory) {
            ensure!(
                self.handles.len() < MAX_PINNED_DIRECTORIES,
                "too many original source directories"
            );
            let file = open_pinned(directory, true)
                .with_context(|| format!("pin original directory {}", directory.display()))?;
            self.paths.insert(directory.to_path_buf());
            self.handles.push(file);
        }
        Ok(())
    }
}

fn validate_local_root(root: &Path) -> Result<()> {
    ensure!(root.is_absolute(), "original source root must be absolute");
    ensure!(
        root.to_str().is_some(),
        "original source path is not valid Unicode"
    );
    ensure!(
        !root
            .components()
            .any(|part| matches!(part, Component::ParentDir)),
        "original source path contains traversal"
    );
    {
        use std::path::Prefix;
        ensure!(
            matches!(root.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))),
            "original sources must be on a local drive"
        );
    }
    Ok(())
}

fn open_pinned(path: &Path, directory: bool) -> Result<File> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::*;
    let file = OpenOptions::new()
        .read(true)
        // Metadata-only opens do not participate in Windows sharing checks.
        // FILE_LIST_DIRECTORY makes deny-delete effective for ancestor pins.
        .access_mode(if directory {
            FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY
        } else {
            FILE_GENERIC_READ
        })
        .share_mode(FILE_SHARE_READ | if directory { FILE_SHARE_WRITE } else { 0 })
        .custom_flags(
            FILE_FLAG_OPEN_REPARSE_POINT
                | if directory {
                    FILE_FLAG_BACKUP_SEMANTICS
                } else {
                    0
                },
        )
        .open(path)?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    ensure!(
        unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } != 0,
        "inspect original handle: {}",
        std::io::Error::last_os_error()
    );
    ensure!(
        info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "original source contains a reparse point"
    );
    ensure!(
        (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) == directory,
        "unexpected original source file type"
    );
    Ok(file)
}

/// The key of a path for "the same folder" on Windows: names differ only by case.
/// Not the key of a package path (`dodged_package::path_key`).
fn windows_name_key(path: &Path) -> String {
    path.to_string_lossy().to_uppercase()
}

#[cfg(test)]
mod tests;
