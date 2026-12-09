//! The role's store of sealed objects, as sources read it: an object is on
//! the disk under its BLAKE3, or fetched through delivery under the root of
//! a release and waited for. The launcher's updater and the page of a game
//! read through one [`Store`]; each puts its own fetch and its own record of
//! what was read.
//!
//! Also the work of the page «Код»: the listing, one file, and «Скачать в
//! папку…» with `.dodged/` beside the files.

use anyhow::{ensure, Context, Result};
use dodged_ipc::ObjectSize;
use dodged_net::tree::{self, holder, packed, read_blob, read_object};
use dodged_package::diff::{file_lines, Line, Opaque};
use dodged_package::{outside_sources, Content, Hash, Manifest, ObjectRef, AGENT_ENTRY_POINTS};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// «Скачать в папку…» fetches this many objects at once, as the role does.
const PARALLEL: usize = 4;
/// The folder of the launcher beside the saved files.
pub const SERVICE: &str = ".dodged";

/// The guide for an AI agent in a folder of sources ([`agent_guide`]); the
/// prompts of a game's page and of a version step name it.
pub const AGENTS: &str = include_str!("../../assets/working-folder-agents.md");

/// Asks the role `net` for object `hash` of release `root` and waits for it
/// at most this long: sealed, or why not.
pub type Fetch<'a> = dyn Fn(Hash, ObjectSize, Hash, Duration) -> Result<(), String> + Sync + 'a;

/// Where the objects lie and how one comes: tests put their own.
pub struct Store<'a> {
    pub objects: &'a Path,
    /// Additional library stores searched read-only after `objects` (e.g.
    /// games published into added libraries on other drives).
    pub extra: &'a [PathBuf],
    pub fetch: &'a Fetch<'a>,
    /// The object was read (`true` — it came now): the showcase cache.
    pub used: &'a (dyn Fn(&ObjectRef, bool) + Sync),
    /// How long one object may take to come; none — only the disk is read.
    pub limit: Option<Duration>,
}

/// An object of a version the store does not hold yet: nobody gave it so
/// far. It is no fault of the release — the rule says «Ждём исходники».
#[derive(Debug)]
pub struct NotHere;

impl std::fmt::Display for NotHere {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("файлы этой версии ещё не получены")
    }
}

impl std::error::Error for NotHere {}

/// An object the network did not give in time: why, as delivery says it.
#[derive(Debug)]
pub struct NotGiven(pub String);

impl std::fmt::Display for NotGiven {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "объект не получен: {}", self.0)
    }
}

impl std::error::Error for NotGiven {}

/// The listing of the sources.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceTree {
    /// The root of the release it is of, hex: the file and the save name it.
    pub release: String,
    pub files: Vec<SourceFile>,
    pub bytes: u64,
    /// The history behind `last` stopped on a parent not on this disk yet:
    /// it may go further once «История» brought more.
    pub partial: bool,
}

#[derive(Debug, Serialize)]
pub struct SourceFile {
    pub path: String,
    pub size: u64,
    /// The release that last added or changed it; none while not known.
    pub last: Option<Last>,
}

/// The last change of a file, as the commit column of a repository.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Last {
    /// The release, hex, and its parent: the commit it opens.
    pub manifest: String,
    pub parent: Option<String>,
    /// Releases below the one shown: 0 — itself.
    pub depth: usize,
    /// Its number and `activationAt` by the book of releases, as `named`.
    pub n: Option<u32>,
    pub at: Option<u32>,
    /// The history ended above the change: it is older than this release
    /// («раньше №N»).
    pub before: bool,
    /// Published by another record: a fork's release under this one.
    pub other_record: bool,
}

/// One file: its lines, or why it has none.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceText {
    pub path: String,
    pub size: u64,
    /// BLAKE3, hex.
    pub blake3: String,
    pub lines: Vec<Line>,
    /// Not source text (UTF-8 without a zero byte), bigger than 1 MiB or
    /// longer than 20 000 lines.
    pub opaque: Option<Opaque>,
}

/// Where the sources were written.
#[derive(Debug, Serialize)]
pub struct Saved {
    pub folder: String,
    pub files: usize,
}

pub use super::folder::Folder;

/// Nothing is recorded of what was read.
pub fn unrecorded(_: &ObjectRef, _: bool) {}

impl Store<'_> {
    /// This store over the disk only: nothing is fetched.
    pub fn disk(&self) -> Self {
        Store {
            limit: None,
            ..*self
        }
    }

    /// First store directory holding sealed `hash` on disk (`self.objects`,
    /// then `self.extra`).
    pub fn find_object(&self, hash: &Hash) -> Option<(&Path, PathBuf)> {
        let primary = tree::object_path(self.objects, hash);
        if primary.is_file() {
            return Some((self.objects, primary));
        }
        for dir in self.extra {
            let candidate = tree::object_path(dir, hash);
            if candidate.is_file() {
                return Some((dir.as_path(), candidate));
            }
        }
        None
    }

    /// Directory holding sealed `hash`, falling back to the primary store.
    fn dir_for(&self, hash: &Hash) -> &Path {
        self.find_object(hash)
            .map(|(dir, _)| dir)
            .unwrap_or(self.objects)
    }

    /// Reads and BLAKE3-verifies sealed object `hash` (up to `limit` bytes)
    /// across primary and extra library stores.
    pub fn sealed_bytes(&self, hash: &Hash, limit: u64) -> Option<Vec<u8>> {
        dodged_net::sealed_object_bytes(self.dir_for(hash), hash, limit)
    }

    /// Reads and verifies `object` across primary and extra library stores.
    pub fn read_object(&self, object: &ObjectRef) -> Result<Vec<u8>> {
        read_object(self.dir_for(&object.blake3), object)
    }

    /// Reads and BLAKE3-verifies file `index` of `listing` across primary and
    /// extra library stores.
    pub fn read_blob(
        &self,
        listing: &Content,
        packed: &tree::Packed,
        index: usize,
    ) -> Result<dodged_package::diff::Blob> {
        let dir = holder(listing, packed, index)
            .map(|(o, _)| self.dir_for(&o.blake3))
            .unwrap_or(self.objects);
        read_blob(dir, listing, packed, index)
    }

    /// Sealed object `hash` of release `root`: on the disk already
    /// (`false`), or fetched now within the limit (`true`); without a limit
    /// an object that is not there is [`NotHere`].
    pub fn have(&self, hash: &Hash, size: ObjectSize, root: &Hash) -> Result<(PathBuf, bool)> {
        if let Some((_, path)) = self.find_object(hash) {
            return Ok((path, false));
        }
        let limit = self.limit.ok_or(NotHere)?;
        (self.fetch)(*hash, size, *root, limit)
            .map_err(NotGiven)?;
        let (_, path) = self.find_object(hash).context("объект не сохранён")?;
        Ok((path, true))
    }

    /// [`Self::have`] of an object a listing names: whether it came now.
    fn object(&self, object: &ObjectRef, root: &Hash) -> Result<bool> {
        let exact = ObjectSize::Exact(object.size);
        Ok(self.have(&object.blake3, exact, root)?.1)
    }

    /// The listing of the sources of the release `manifest` (root `root`),
    /// checked.
    pub fn listing(&self, root: &Hash, manifest: &Manifest) -> Result<Content> {
        let source = manifest.source().context("у релиза нет исходников")?;
        let fetched = self.object(&source, root)?;
        let listing = manifest.decode_source(&self.read_object(&source)?)?;
        (self.used)(&source, fetched);
        Ok(listing)
    }

    /// File `path` of `listing` of release `root`, read from its object and
    /// checked.
    pub fn text(&self, root: &Hash, listing: &Content, path: &str) -> Result<SourceText> {
        let index = (listing.files.iter())
            .position(|f| f.path == path)
            .context("в исходниках нет такого файла")?;
        let packed = packed(listing)?;
        let object = holder(listing, &packed, index).map(|(object, _)| object);
        let fetched = object.map(|o| self.object(&o, root)).transpose()?;
        let blob = self.read_blob(listing, &packed, index)?;
        if let (Some(object), Some(fetched)) = (object, fetched) {
            (self.used)(&object, fetched);
        }
        let file = &listing.files[index];
        let (lines, opaque) = match file_lines(&blob) {
            Ok(lines) => (lines, None),
            Err(why) => (Vec::new(), Some(why)),
        };
        Ok(SourceText {
            path: file.path.clone(),
            size: file.size,
            blake3: hex::encode(file.blake3),
            lines,
            opaque,
        })
    }

    /// Every file of `listing` of release `root` into `chosen` (itself when
    /// empty, else a new folder in it), [`PARALLEL`] objects at a time: an
    /// object is fetched, its files are written with their BLAKE3 checked,
    /// and only then it is entered into the cache, so it never leaves before
    /// its files are written. Only the limits of the protocol bound the
    /// size. A failure leaves nothing behind.
    pub fn save(
        &self,
        root: &Hash,
        listing: &Content,
        chosen: &Path,
        folder: &Folder,
        known: &crate::releases::Named,
    ) -> Result<Saved> {
        writable(listing)?;
        let name = format!("dodged-source-{}", &folder.base[..8]);
        let (dest, created) = tree::destination(chosen, &name)?;
        let written = self.write(root, listing, &dest, folder);
        if let Err(error) = written {
            tree::undo(&dest, created);
            return Err(error.context("исходники не сохранены"));
        }
        let side = super::folder::Side {
            root: *root,
            source: listing,
        };
        super::git::saved(self, &dest, side, known);
        Ok(Saved {
            folder: dest.display().to_string(),
            files: listing
                .files
                .iter()
                .filter(|file| !super::folder::shell_file(&file.path))
                .count(),
        })
    }

    fn write(&self, root: &Hash, listing: &Content, dest: &Path, folder: &Folder) -> Result<()> {
        let packed = packed(listing)?;
        std::fs::create_dir_all(dest)?;
        let mut by_object: BTreeMap<Hash, (ObjectRef, Vec<usize>)> = BTreeMap::new();
        for index in 0..listing.files.len() {
            if super::folder::shell_file(&listing.files[index].path) {
                continue;
            }
            match holder(listing, &packed, index) {
                Some((object, _)) => by_object
                    .entry(object.blake3)
                    .or_insert((object, Vec::new()))
                    .1
                    .push(index),
                None => tree::write_file(self.objects, listing, &packed, index, dest)?,
            }
        }
        let queue = Mutex::new(by_object.into_values());
        let failed: Mutex<Option<anyhow::Error>> = Mutex::new(None);
        let one = |object: ObjectRef, indexes: Vec<usize>| -> Result<()> {
            let fetched = self.object(&object, root)?;
            let (dir, _) = self
                .find_object(&object.blake3)
                .context("объект не сохранён")?;
            for index in indexes {
                tree::write_file(dir, listing, &packed, index, dest)?;
            }
            (self.used)(&object, fetched);
            Ok(())
        };
        std::thread::scope(|scope| {
            for _ in 0..PARALLEL {
                scope.spawn(|| loop {
                    let next = queue.lock().unwrap_or_else(PoisonError::into_inner).next();
                    let Some((object, indexes)) = next else {
                        break;
                    };
                    if let Err(error) = one(object, indexes) {
                        let mut failed = failed.lock().unwrap_or_else(PoisonError::into_inner);
                        failed.get_or_insert(error);
                        // The others stop at their next object.
                        queue
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .by_ref()
                            .for_each(drop);
                        break;
                    }
                });
            }
        });
        if let Some(error) = failed.into_inner().unwrap_or_else(PoisonError::into_inner) {
            return Err(error);
        }
        folder.write(dest)?;
        agent_guide(dest)
    }
}

/// Sources (a [`dodged_package::source_tree`]) are saved only when no path of
/// `listing` is [`outside_sources`].
fn writable(listing: &Content) -> Result<()> {
    for file in &listing.files {
        ensure!(
            !outside_sources(&file.path),
            "в исходниках есть служебный путь {}: они не сохраняются",
            file.path
        );
    }
    Ok(())
}

/// At most `limit` bytes of the file at `path`; none when it cannot be read.
fn head(path: &Path, limit: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(limit as u64).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// The first line of an entry point the launcher wrote: a file without it
/// is the person's own and is never written over.
pub const MARK: &str = "<!-- dodged: launcher guide, not part of the sources -->";

/// The guide for an AI agent in a folder of sources (saved, adopted, or taken
/// by any command of its working folder) — of a game or of a launcher
/// version alike: `.dodged/AGENTS.md` and
/// `.dodged/.gitignore` (the folder out of git), and at the top the
/// [`AGENT_ENTRY_POINTS`] agents read by themselves — `CLAUDE.local.md`
/// imports the guide (Claude Code), `AGENTS.override.md` holds it whole
/// (Codex), each only when missing or starting with [`MARK`], and not behind
/// a link. A file is written only when it differs, by `folder::place`.
pub fn agent_guide(dest: &Path) -> Result<()> {
    let [claude, codex] = AGENT_ENTRY_POINTS;
    let files = [
        (format!("{SERVICE}/.gitignore"), "*\n".to_owned(), true),
        (format!("{SERVICE}/AGENTS.md"), AGENTS.to_owned(), true),
        (
            claude.to_owned(),
            format!("{MARK}\n@.dodged/AGENTS.md\n"),
            false,
        ),
        (codex.to_owned(), format!("{MARK}\n{AGENTS}"), false),
    ];
    for (path, text, launchers) in files {
        // A path behind a link is not opened at all (a link may name a pipe
        // or a device, and reading it is not this file's business): an entry
        // point there is the person's own, as one without MARK; for the
        // launcher's own file `place` says why it is not written.
        let clear = match launchers {
            true => super::folder::clear(dest, &path).unwrap_or(false),
            false => super::folder::clear(dest, &path)?,
        };
        // Polled with the working folder: at most one byte more than the
        // text is read, enough to compare and to see MARK, however large
        // the person's own file is.
        let now = (clear.then(|| head(&tree::join(dest, &path), text.len() + 1))).flatten();
        let ours =
            launchers || (clear && now.as_ref().is_none_or(|b| b.starts_with(MARK.as_bytes())));
        if ours && now.as_deref() != Some(text.as_bytes()) {
            super::folder::place(dest, &path, text.as_bytes())?;
        }
    }
    Ok(())
}
