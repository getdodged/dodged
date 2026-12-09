//! Authoring of a ready game folder: the inventory with hashes, its
//! `content.json` — blocks in packs for a game ([`author_blocks`]), whole
//! files in transport packs for a launcher ([`author_content`]) — and the
//! root manifest of a template. The folder is only read.

use anyhow::{ensure, Context, Result};
use dodged_package::{
    Content, CuratorList, ListPayload, Manifest, ObjectRef, Pack, Package, PackageFile, BLOCKS,
};
use serde::Serialize;
use serde_json::json;
use std::{
    io::Read,
    path::{Path, PathBuf},
};

use super::cut::{self, Previous, ZSTD_LEVEL};
use super::folder::{
    check_file, check_file_into, open_publisher_file, publisher_file, read_bounded,
    reject_publisher_link, DirectoryPins, MAX_FOLDER_ENTRIES,
};

/// An explicit author inventory, not a recursive source scanner. The same
/// PackageFile records describe publisher payload, source variants and outputs.
pub fn inventory_files(root: &Path, paths: &Path) -> Result<Vec<dodged_package::PackageFile>> {
    // This command inventories prepared outputs too. Those belong to the larger
    // original-assets declaration, not to the downloadable payload manifest.
    let bytes = read_bounded(paths, dodged_package::MAX_ORIGINAL_ASSETS_BYTES)?;
    let paths: Vec<String> = serde_json::from_slice(&bytes)
        .context("paths must be a JSON array of relative file names")?;
    inventory_paths(root, paths, true)
}

/// `bounded`: a file is an object of the old form, at most 16 GiB.
fn inventory_paths(root: &Path, paths: Vec<String>, bounded: bool) -> Result<Vec<PackageFile>> {
    use dodged_package::{empty_hash, validate_files, MAX_FILES, MAX_OBJECT_BYTES};
    ensure!(
        !paths.is_empty() && paths.len() <= MAX_FILES,
        "inventory needs 1..={MAX_FILES} explicit paths"
    );
    let mut files = paths
        .into_iter()
        .map(|path| PackageFile {
            path,
            size: 0,
            blake3: empty_hash(),
        })
        .collect::<Vec<_>>();
    // Reject traversal, aliases and file/directory collisions before any input is read.
    validate_files(&files)?;
    let mut pins = DirectoryPins::default();
    pins.ancestors(root)?;
    let root = root.canonicalize().context("resolve inventory root")?;
    ensure!(root.is_dir(), "inventory root is not a directory");
    let mut checked_dirs = std::collections::BTreeSet::new();
    for entry in &files {
        pins.relative_parent(&root, &entry.path)?;
        dodged_package::validate_relative_path(&entry.path)?;
        let mut dir = PathBuf::new();
        let mut parts = entry.path.split('/').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_some() {
                dir.push(part);
                if checked_dirs.insert(dir.clone()) {
                    reject_publisher_link(&root.join(&dir))?;
                }
            }
        }
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 8))
        .unwrap_or(4)
        .min(files.len());
    type InventoryRow = (usize, u64, [u8; 32]);
    let results: std::sync::Mutex<Vec<Result<InventoryRow>>> =
        std::sync::Mutex::new(Vec::with_capacity(files.len()));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let idx = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if idx >= files.len() {
                    break;
                }
                let entry = &files[idx];
                let res = (|| -> Result<(usize, u64, [u8; 32])> {
                    let path = root.join(&entry.path);
                    reject_publisher_link(&path)?;
                    let mut file = open_publisher_file(&path)?;
                    let before = file.metadata()?;
                    ensure!(
                        before.is_file(),
                        "publisher file is not a regular file: {}",
                        entry.path
                    );
                    ensure!(
                        !bounded || before.len() <= MAX_OBJECT_BYTES,
                        "inventory file exceeds size limit: {}",
                        entry.path
                    );
                    let mut hash = blake3::Hasher::new();
                    let read = std::io::copy(&mut (&mut file).take(before.len() + 1), &mut hash)?;
                    let after = file.metadata()?;
                    ensure!(
                        read == before.len()
                            && after.len() == before.len()
                            && before.modified().ok() == after.modified().ok(),
                        "inventory file changed while hashing: {}",
                        entry.path
                    );
                    Ok((idx, read, *hash.finalize().as_bytes()))
                })();
                results.lock().unwrap().push(res);
            });
        }
    });
    for res in results.into_inner().unwrap() {
        let (idx, size, blake3) = res?;
        files[idx].size = size;
        files[idx].blake3 = blake3;
    }
    // A list in blocks is checked by its content (`Content::encode_blocks`).
    if bounded {
        validate_files(&files)?;
    }
    Ok(files)
}

/// Authoring is local and has no store side effects. The folder is scanned
/// and every file hashed; `manifest.json` and `content.json` are written as
/// new files outside the payload folder. A game is packed in blocks: its
/// packs are written into `packs` of the output folder, and blocks of
/// `--previous` (the `content.json` of a release packed before, its packs
/// in `--previous-packs`, by default in `packs` beside it) are copied, not
/// compressed again. A launcher keeps the old form: whole files, no packs
/// written.
pub fn package_native(args: &[String]) -> Result<serde_json::Value> {
    const USAGE: &str = "usage: package-native <payload-root> <output-dir> --game-key <hex> (--entrypoint <exe> --version <version> --title <title> | --manifest <template.json>) [--source <source-root>] [--previous <content.json> [--previous-packs <dir>]]";
    let [root, output, flags @ ..] = args else {
        anyhow::bail!(USAGE);
    };
    let (root, output) = (Path::new(root), Path::new(output));
    ensure!(flags.len() % 2 == 0, USAGE);
    let mut options = std::collections::BTreeMap::new();
    for pair in flags.chunks(2) {
        ensure!(
            [
                "--game-key",
                "--entrypoint",
                "--version",
                "--title",
                "--manifest",
                "--source",
                "--previous",
                "--previous-packs"
            ]
            .contains(&pair[0].as_str())
                && options.insert(pair[0].as_str(), pair[1].as_str()).is_none(),
            USAGE
        );
    }
    let source_root = options.remove("--source").map(Path::new);
    let previous = options.remove("--previous").map(Path::new);
    let previous_packs = options.remove("--previous-packs").map(PathBuf::from);
    ensure!(previous.is_some() || previous_packs.is_none(), USAGE);
    let game_key = *options.get("--game-key").context(USAGE)?;
    let manifest = match (options.get("--manifest"), options.get("--entrypoint")) {
        (Some(template), None) => {
            ensure!(options.len() == 2, USAGE);
            let bytes = read_bounded(Path::new(template), dodged_package::MAX_MANIFEST_BYTES)?;
            serde_json::from_slice::<serde_json::Value>(&bytes).context("parse template")?
        }
        (None, Some(entrypoint)) => {
            let (version, title) = (options.get("--version"), options.get("--title"));
            let (Some(version), Some(title)) = (version, title) else {
                anyhow::bail!(USAGE);
            };
            // Sources with the launcher's recipe make the folder a launcher.
            let kind = match source_root.is_some_and(launcher_sources) {
                true => "launcher",
                false => "game",
            };
            json!({"kind":kind,"version":version,"requires":[dodged_package::NATIVE_WINDOWS_X64],
                "permissions":{},"page":{"title":title},"payload":{"entrypoint":entrypoint}})
        }
        _ => anyhow::bail!(USAGE),
    };
    let mut pins = DirectoryPins::default();
    pins.ancestors(root)?;
    let root = root.canonicalize().context("resolve payload root")?;
    ensure!(root.is_dir(), "payload root is not a directory");
    let created = !output.try_exists()?;
    std::fs::create_dir_all(output)?;
    let output = output.canonicalize()?;
    if output.starts_with(&root) {
        if created {
            let _ = std::fs::remove_dir(&output);
        }
        anyhow::bail!("output directory must be outside the payload directory");
    }
    pins.ancestors(&output)?;
    let (manifest_path, content_path, source_path) = (
        output.join("manifest.json"),
        output.join("content.json"),
        output.join("source.json"),
    );
    for path in [&manifest_path, &content_path, &source_path] {
        ensure!(!path.try_exists()?, "{} already exists", path.display());
    }
    if let Some(source) = source_root {
        let source = source.canonicalize().context("resolve source root")?;
        ensure!(
            !output.starts_with(&source),
            "output directory must be outside the source directory"
        );
    }

    // By its sources or its template the folder is a launcher.
    let launcher = manifest["kind"] == "launcher";
    let authored = if launcher {
        ensure!(previous.is_none(), "a launcher is not packed in blocks");
        author_content(&root)?
    } else {
        let previous = previous
            .map(|path| -> Result<_> {
                let bytes = read_bounded(path, dodged_package::MAX_CONTENT_BYTES)?;
                let content = Content::decode_blocks(&bytes).context("--previous")?;
                let beside = || path.parent().unwrap_or(Path::new("")).join("packs");
                Ok((content, previous_packs.unwrap_or_else(beside)))
            })
            .transpose()?;
        let folders = previous.as_ref().map(|(_, packs)| [packs.as_path()]);
        let previous = previous
            .as_ref()
            .zip(folders.as_ref())
            .map(|((content, _), packs)| Previous { content, packs });
        author_blocks(&root, &output.join("packs"), previous, ZSTD_LEVEL)?
    };
    let content = &authored.content;
    let source = match source_root {
        Some(folder) if launcher => Some(author_content(folder)?),
        Some(folder) => Some(author_game_sources(folder)?.authored),
        None => None,
    };
    let source = source.as_ref().map(|authored| authored.content.as_slice());
    let (bytes, package) = manifest_bytes(manifest, game_key, content, source)?;
    let hash = blake3::hash(&bytes);
    let mut written = vec![(&content_path, content.as_slice())];
    written.extend(source.map(|source| (&source_path, source)));
    written.push((&manifest_path, &bytes));
    for (path, data) in written {
        let mut target = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        std::io::Write::write_all(&mut target, data)?;
        target.sync_all()?;
    }
    let mut report = json!({
        "manifestHash": hash.to_hex().as_str(), "manifestSize": bytes.len(), "manifestPath": manifest_path,
        "contentHash": blake3::hash(content).to_hex().as_str(), "contentSize": content.len(), "contentPath": content_path,
        "fileCount": package.files().len(), "packCount": package.content.packs.len(),
        "objectCount": package.objects().len() + 1,
        "bytes": authored.bytes, "storedBytes": authored.stored, "blockCount": authored.blocks,
        "compressedBlocks": authored.compressed, "writtenPacks": authored.written,
    });
    if let Some(source) = source {
        report["sourceHash"] = blake3::hash(source).to_hex().as_str().into();
        report["sourceSize"] = source.len().into();
        report["sourcePath"] = json!(source_path);
        report["sourceFileCount"] = package.manifest.decode_source(source)?.files.len().into();
    }
    Ok(report)
}

/// What the packer found in one game folder.
#[derive(Clone, Debug)]
pub struct Authored {
    /// `content.json` in normal form (compact JSON).
    pub content: Vec<u8>,
    pub files: usize,
    pub packs: usize,
    /// Bytes of all files.
    pub bytes: u64,
    /// The longest path, bytes of UTF-8 (protocol §4: at most 240).
    pub longest_path: usize,
    pub blocks: usize,
    /// Bytes of all packs.
    pub stored: u64,
    /// Blocks compressed by this run ([`author_blocks`]); the others were
    /// copied from packs that hold them.
    pub compressed: usize,
    /// Packs this run wrote into the folder of packs ([`author_blocks`]).
    pub written: usize,
}

impl Authored {
    fn new(content: &Content, bytes: Vec<u8>, compressed: usize, written: usize) -> Self {
        let files = &content.files;
        Self {
            content: bytes,
            files: files.len(),
            packs: content.packs.len(),
            bytes: files.iter().map(|file| file.size).sum(),
            longest_path: files.iter().map(|file| file.path.len()).max().unwrap_or(0),
            blocks: content.blocks.len(),
            stored: content.packs.iter().map(|pack| pack.size).sum(),
            compressed,
            written,
        }
    }
}

/// The inventory of one folder: every file listed and hashed, but what
/// [`dodged_package::outside_sources`] names. The folder is only read; its
/// directories stay pinned while the pins live.
fn scan(root: &Path, bounded: bool) -> Result<(PathBuf, Vec<PackageFile>, DirectoryPins)> {
    let mut pins = DirectoryPins::default();
    pins.ancestors(root)?;
    let root = root.canonicalize().context("resolve payload root")?;
    ensure!(root.is_dir(), "payload root is not a directory");
    let paths = native_folder_paths(&root, Some(&mut pins), &mut |path, _| {
        Ok(dodged_package::outside_sources(path))
    })?;
    let files = inventory_paths(&root, paths, bounded)?;
    for file in files.iter().filter(|file| file.size > 0) {
        pins.relative_parent(&root, &file.path)?;
    }
    Ok((root, files, pins))
}

/// The old form of `content.json`, for a launcher and its sources (a
/// launcher before `blocks/1` must be able to read its next version): whole
/// files as they are, the small ones joined into transport packs. Nothing
/// is written.
pub fn author_content(root: &Path) -> Result<Authored> {
    let (root, files, _pins) = scan(root, true)?;
    let packs = plan_native_packs(&root, &files)?;
    let content = Content::whole_files(files, packs)?;
    Ok(Authored::new(&content, content.encode()?, 0, 0))
}

/// The sources of a launcher from its working folder `root`: every file not
/// left out by `.gitignore` or [`dodged_package::outside_sources`] (unlike
/// [`author_game_sources`], binary assets such as icons, fonts and bundled
/// setup files stay intact so working-folder diffs and PRs match launcher
/// releases). Whole files in transport packs, as [`author_content`]. Nothing
/// is written.
pub fn author_launcher_sources(root: &Path) -> Result<Authored> {
    let mut pins = DirectoryPins::default();
    pins.ancestors(root)?;
    let root = root.canonicalize().context("папка исходников недоступна")?;
    ensure!(root.is_dir(), "выберите папку исходников");
    let mut ignore = super::ignore::Ignore::read(&root)?;
    let paths = native_folder_paths(&root, Some(&mut pins), &mut |path, dir| {
        ignore.visit(path, dir)
    })?;
    ensure!(!paths.is_empty(), "в папке исходников нет файлов");
    let files = inventory_paths(&root, paths, true)?;
    let packs = plan_native_packs(&root, &files)?;
    let content = Content::whole_files(files, packs)?;
    Ok(Authored::new(&content, content.encode()?, 0, 0))
}

/// The launcher's build recipe: sources that hold it are a launcher's, and
/// so is their release (policy §9).
pub const LAUNCHER_RECIPE: &str = "tools/launcher-toolchain.json";

/// The sources in `folder` are a launcher's: they hold [`LAUNCHER_RECIPE`].
pub fn launcher_sources(folder: &Path) -> bool {
    folder.join(LAUNCHER_RECIPE).is_file()
}

/// The sources of a game ([`author_game_sources`]) and what they left out.
#[derive(Clone, Debug)]
pub struct GameSources {
    pub authored: Authored,
    /// Binary files of the folder — any file that is not source text
    /// (textures, models, sounds, libraries, text in another encoding):
    /// never sources.
    pub binary_files: usize,
    pub binary_bytes: u64,
}

/// Reads source text from `input` into `buffer`, validating UTF-8 without NUL
/// bytes while hashing with BLAKE3 in a single pass. Returns `Ok(None)` as soon
/// as a binary byte is encountered, or `Ok(Some((bytes_read, blake3)))` at EOF.
fn read_source_text_and_hash(
    mut input: impl Read,
    buffer: &mut [u8],
) -> std::io::Result<Option<(u64, [u8; 32])>> {
    let mut kept = 0usize;
    let mut total = 0u64;
    let mut hash = blake3::Hasher::new();
    loop {
        let n = match input.read(&mut buffer[kept..]) {
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if n == 0 {
            return Ok((kept == 0).then(|| (total, *hash.finalize().as_bytes())));
        }
        let chunk = &buffer[kept..kept + n];
        if chunk.contains(&0) {
            return Ok(None);
        }
        hash.update(chunk);
        total += n as u64;
        let end = kept + n;
        kept = match std::str::from_utf8(&buffer[..end]) {
            Ok(_) => 0,
            Err(e) if e.error_len().is_none() => {
                buffer.copy_within(e.valid_up_to()..end, 0);
                end - e.valid_up_to()
            }
            Err(_) => return Ok(None),
        };
    }
}

/// The sources of a game from its project folder `root` (protocol §4,
/// policy §8): its files of source text (`dodged_package::diff::source_text`:
/// the whole file UTF-8 without a zero byte; any other file is binary and
/// left out) without the paths its `.gitignore` files leave out
/// ([`super::ignore`]); only the limits of the protocol bound them. Whole
/// files in transport packs, as a launcher's ([`author_content`]). Nothing
/// is written.
pub fn author_game_sources(root: &Path) -> Result<GameSources> {
    use dodged_package::{validate_files, MAX_OBJECT_BYTES};
    let mut pins = DirectoryPins::default();
    pins.ancestors(root)?;
    let root = root.canonicalize().context("папка исходников недоступна")?;
    ensure!(root.is_dir(), "выберите папку исходников");
    let mut ignore = super::ignore::Ignore::read(&root)?;
    let paths = native_folder_paths(&root, Some(&mut pins), &mut |path, dir| {
        ignore.visit(path, dir)
    })?;
    enum Scanned {
        Text { size: u64, blake3: [u8; 32] },
        Binary(u64),
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 8))
        .unwrap_or(4)
        .min(paths.len());
    let mut slots: Vec<Option<Result<Scanned>>> = (0..paths.len()).map(|_| None).collect();
    let results: std::sync::Mutex<Vec<(usize, Result<Scanned>)>> =
        std::sync::Mutex::new(Vec::with_capacity(paths.len()));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let mut buffer = vec![0u8; 64 * 1024];
                loop {
                    let idx = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if idx >= paths.len() {
                        break;
                    }
                    let entry = &paths[idx];
                    let res = (|| -> Result<Scanned> {
                        let path = publisher_file(&root, entry)?;
                        let mut file = open_publisher_file(&path)?;
                        let before = file.metadata()?;
                        ensure!(
                            before.is_file(),
                            "publisher file is not a regular file: {}",
                            entry
                        );
                        let cap = before.len().min(MAX_OBJECT_BYTES) + 1;
                        let Some((read, blake3)) =
                            read_source_text_and_hash((&mut file).take(cap), &mut buffer)?
                        else {
                            return Ok(Scanned::Binary(before.len()));
                        };
                        ensure!(
                            before.len() <= MAX_OBJECT_BYTES && read <= MAX_OBJECT_BYTES,
                            "inventory file exceeds size limit: {}",
                            entry
                        );
                        let after = file.metadata()?;
                        ensure!(
                            read == before.len()
                                && after.len() == before.len()
                                && before.modified().ok() == after.modified().ok(),
                            "inventory file changed while hashing: {}",
                            entry
                        );
                        Ok(Scanned::Text { size: read, blake3 })
                    })();
                    results.lock().unwrap().push((idx, res));
                }
            });
        }
    });
    for (idx, res) in results.into_inner().unwrap() {
        slots[idx] = Some(res);
    }
    let (mut files, mut binary_files, mut binary_bytes) = (Vec::new(), 0usize, 0u64);
    for (path, slot) in paths.into_iter().zip(slots) {
        match slot.expect("every path scanned")? {
            Scanned::Text { size, blake3 } => files.push(PackageFile { path, size, blake3 }),
            Scanned::Binary(size) => {
                binary_files += 1;
                binary_bytes += size;
            }
        }
    }
    ensure!(
        !files.is_empty(),
        "в папке исходников нет текстовых файлов: код, сцены и настройки в текстовом виде"
    );
    validate_files(&files)?;
    let packs = plan_native_packs(&root, &files)?;
    let content = Content::whole_files(files, packs)?;
    Ok(GameSources {
        authored: Authored::new(&content, content.encode()?, 0, 0),
        binary_files,
        binary_bytes,
    })
}

/// The stamp of the sources in `root`, for a caller that asks often: the
/// path, size and modification time of every file [`author_game_sources`]
/// walks, by its walk, hashed. A change of a `.gitignore` shows as a change
/// of the paths walked. Only the `.gitignore` files are opened and no
/// directory is pinned; a folder left out is not walked. With the stamp —
/// the newest modification time of those files. None — the walk failed or
/// a file is gone.
pub fn game_sources_stamp(root: &Path) -> Option<([u8; 32], std::time::SystemTime)> {
    let mut ignore = super::ignore::Ignore::read(root).ok()?;
    let entries =
        native_folder_entries(root, None, &mut |path, dir| ignore.visit(path, dir)).ok()?;
    let mut digest = blake3::Hasher::new();
    let mut newest = std::time::UNIX_EPOCH;
    for (path, metadata) in entries {
        let modified = metadata.modified().ok()?;
        newest = newest.max(modified);
        let modified = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
        digest.update(&(path.len() as u64).to_le_bytes());
        digest.update(path.as_bytes());
        digest.update(&metadata.len().to_le_bytes());
        digest.update(&modified.as_nanos().to_le_bytes());
    }
    Some((*digest.finalize().as_bytes(), newest))
}

/// Packs one folder of a ready game in blocks (`blocks/1`): `content.json`
/// is returned, its packs are written into the folder `packs` as
/// `<hex of BLAKE3>.pack`. zstd of `level` ([`ZSTD_LEVEL`] for a release).
///
/// A block that `previous` or a pack already in `packs` holds is copied
/// from there as it is stored, not compressed again. A pack that comes out
/// byte for byte a pack of `previous` is not written: it lies in the folder
/// of `previous`. A run that was interrupted is simply run again.
pub fn author_blocks(
    root: &Path,
    packs: &Path,
    previous: Option<Previous>,
    level: i32,
) -> Result<Authored> {
    let (root, files, _pins) = scan(root, false)?;
    let cut = cut::pack(&root, files, packs, previous, level)?;
    let bytes = cut.content.encode_blocks()?;
    Ok(Authored::new(
        &cut.content,
        bytes,
        cut.compressed,
        cut.written,
    ))
}

/// The root `manifest.json` of `template` for record `game_key` (protocol
/// §4): the packer writes `format`, `gameKey`, `payload.content`, the entry
/// `blocks/1` of `requires` (there when `content` is written in blocks) and,
/// for a launcher, `payload.source` (the `content.json` of its sources);
/// every other field of the template, unknown ones too, is kept. The bytes are
/// checked with the content and the sources as any client checks them.
pub fn manifest_bytes(
    mut template: serde_json::Value,
    game_key: &str,
    content: &[u8],
    source: Option<&[u8]>,
) -> Result<(Vec<u8>, Package)> {
    let reference = |bytes: &[u8]| {
        serde_json::to_value(ObjectRef {
            blake3: *blake3::hash(bytes).as_bytes(),
            size: bytes.len() as u64,
        })
    };
    let object = template
        .as_object_mut()
        .context("template must be an object")?;
    object.insert("format".into(), dodged_package::MANIFEST_FORMAT.into());
    object.insert("gameKey".into(), game_key.into());
    #[derive(serde::Deserialize)]
    struct Form {
        blocks: Option<serde::de::IgnoredAny>,
    }
    let form: Form = serde_json::from_slice(content).context("parse content")?;
    let requires = object
        .entry("requires")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .context("template requires must be an array")?;
    requires.retain(|entry| entry != BLOCKS);
    if form.blocks.is_some() {
        requires.push(BLOCKS.into());
    }
    let payload = object
        .entry("payload")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("template payload must be an object")?;
    payload.insert("content".into(), reference(content)?);
    match source {
        Some(source) => payload.insert("source".into(), reference(source)?),
        None => payload.remove("source"),
    };
    let bytes = serde_json::to_vec_pretty(&template)?;
    let package = Package::new(
        Manifest::decode_verified(blake3::hash(&bytes).as_bytes(), &bytes)?,
        content,
    )?;
    if let Some(source) = source {
        package
            .manifest
            .decode_source(source)
            .context("payload.source")?;
    }
    Ok((bytes, package))
}

/// The page of a curator: the name and the description of the list.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct ListPage<'a> {
    pub title: &'a str,
    #[serde(skip_serializing_if = "no_text")]
    pub summary: &'a str,
}

fn no_text(text: &&str) -> bool {
    text.is_empty()
}

/// The root of a curator list, its fields in the order of §4.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListRoot<'a> {
    format: u32,
    kind: &'a str,
    game_key: &'a str,
    version: &'a str,
    requires: [&'a str; 0],
    permissions: serde_json::Map<String, serde_json::Value>,
    page: ListPage<'a>,
    payload: ListPayload,
}

/// `manifest.json` and `list.json` of a curator list for record `game_key`
/// (protocol §4, §6), both compact JSON. `objects` are the exact bytes of
/// the list's `payload.objects` (card images), in that order. The bytes
/// are checked as any client checks them: the root and the list read back
/// equal to `list`.
pub fn author_list(
    game_key: &str,
    version: &str,
    page: ListPage,
    list: &CuratorList,
    objects: &[Vec<u8>],
) -> Result<(Vec<u8>, Vec<u8>)> {
    let reference = |bytes: &[u8]| ObjectRef {
        blake3: *blake3::hash(bytes).as_bytes(),
        size: bytes.len() as u64,
    };
    let list_bytes = list.encode()?;
    let root = ListRoot {
        format: dodged_package::MANIFEST_FORMAT,
        kind: "curator-list",
        game_key,
        version,
        requires: [],
        permissions: serde_json::Map::new(),
        page,
        payload: ListPayload {
            list: reference(&list_bytes),
            objects: objects.iter().map(|bytes| reference(bytes)).collect(),
        },
    };
    let bytes = serde_json::to_vec(&root)?;
    let manifest = Manifest::decode_verified(blake3::hash(&bytes).as_bytes(), &bytes)?;
    let decoded = manifest.decode_list(&list_bytes)?;
    ensure!(decoded == *list, "the list does not read back as written");
    Ok((bytes, list_bytes))
}

/// Every file of the folder `root`, relative, sorted. A path `skip` names
/// (`path`, is a directory) is passed over before it is checked; a directory
/// passed over is not walked. `skip` sees the entries of one folder in a row.
/// Each directory walked is pinned in `pins`, when given.
fn native_folder_paths(
    root: &Path,
    pins: Option<&mut DirectoryPins>,
    skip: &mut dyn FnMut(&str, bool) -> Result<bool>,
) -> Result<Vec<String>> {
    Ok(native_folder_entries(root, pins, skip)?
        .into_iter()
        .map(|(path, _)| path)
        .collect())
}

/// Same as [`native_folder_paths`], keeping each file's `symlink_metadata` from
/// the walk so callers such as [`game_sources_stamp`] avoid a second stat pass.
fn native_folder_entries(
    root: &Path,
    mut pins: Option<&mut DirectoryPins>,
    skip: &mut dyn FnMut(&str, bool) -> Result<bool>,
) -> Result<Vec<(String, std::fs::Metadata)>> {
    let mut directories = vec![root.to_path_buf()];
    let mut files = Vec::new();
    let mut entries = 0usize;
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory)? {
            let path = entry?.path();
            entries += 1;
            ensure!(
                entries <= MAX_FOLDER_ENTRIES,
                "native payload exceeds entry limit"
            );
            let relative = path
                .strip_prefix(root)?
                .components()
                .map(|part| part.as_os_str().to_str().context("non-UTF8 publisher path"))
                .collect::<Result<Vec<_>>>()?
                .join("/");
            let metadata = std::fs::symlink_metadata(&path)?;
            if skip(&relative, metadata.is_dir())? {
                continue;
            }
            reject_publisher_link(&path)?;
            dodged_package::validate_relative_path(&relative)?;
            if metadata.is_dir() {
                if let Some(pins) = pins.as_deref_mut() {
                    pins.pin(&path)?;
                }
                directories.push(path);
            } else {
                ensure!(metadata.is_file(), "native payload contains a non-file");
                files.push((relative, metadata));
                ensure!(
                    files.len() <= dodged_package::MAX_FILES,
                    "native payload exceeds file limit"
                );
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

pub(super) const SMALL_FILE_BYTES: u64 = 4 * 1024 * 1024;
pub(super) const MAX_NATIVE_TRANSPORT_PACK_BYTES: u64 = 16 * 1024 * 1024;

/// The transport packs of the old form ([`author_content`]): member indexes
/// of each pack. Small files go in the order of their paths; a pack ends
/// after a file whose path says so — `(h >> 42) < size`, `h` the first 8
/// bytes of BLAKE3 of the path, little-endian: about one pack per 4 MiB —
/// or before a file it could not hold within 16 MiB. A boundary depends on
/// its own file alone, so the same run of files gives the same pack in two
/// trees: a change of one file changes the pack around it, and a proposal or
/// a new release brings only the packs where something changed.
pub(super) fn native_pack_groups(files: &[PackageFile]) -> Vec<Vec<usize>> {
    let mut groups = Vec::new();
    let (mut group, mut size) = (Vec::new(), 0u64);
    for (index, file) in files.iter().enumerate() {
        if file.size == 0 || file.size > SMALL_FILE_BYTES {
            continue;
        }
        if size + file.size > MAX_NATIVE_TRANSPORT_PACK_BYTES {
            groups.push(std::mem::take(&mut group));
            size = 0;
        }
        group.push(index);
        size += file.size;
        let hash = blake3::hash(file.path.as_bytes());
        let h = u64::from_le_bytes(hash.as_bytes()[..8].try_into().expect("8 bytes"));
        if (h >> 42) < file.size {
            groups.push(std::mem::take(&mut group));
            size = 0;
        }
    }
    if !group.is_empty() {
        groups.push(group);
    }
    groups
}

fn plan_native_packs(root: &Path, files: &[PackageFile]) -> Result<Vec<Pack>> {
    for file in files.iter().filter(|file| file.size > SMALL_FILE_BYTES) {
        check_file(&publisher_file(root, &file.path)?, ObjectRef::from(file))?;
    }
    let mut packs = Vec::new();
    for members in native_pack_groups(files) {
        let mut hash = blake3::Hasher::new();
        let mut size = 0u64;
        for &index in &members {
            let file = &files[index];
            size = size
                .checked_add(file.size)
                .context("transport pack size overflow")?;
            check_file_into(
                &publisher_file(root, &file.path)?,
                ObjectRef::from(file),
                Some(&mut hash),
            )?;
        }
        packs.push(Pack {
            object: ObjectRef {
                blake3: *hash.finalize().as_bytes(),
                size,
            },
            members,
        });
    }
    Ok(packs)
}
