//! The working folder (docs/source-changes-design.md §2, §3, §6): a plain
//! folder of sources with `.dodged/folder.json` — its record and its base,
//! the release its changes are counted from.
//!
//! - «Мои изменения» — the folder against its base, read by the same code
//!   that packs the sources of a release (`author_game_sources`): the
//!   changes are exactly what the next release or offer would carry.
//! - «Подтянуть релиз» — a newer release merged into the folder by the
//!   table of §6; the base becomes that release, with conflicts too.
//!
//! The launcher knows a working folder only from its book, the section
//! `folders` of `state/changes.json`: the folder chosen in the native dialog
//! of «Скачать в папку…», or the folder «Исходники» of a release this
//! launcher published. A page names a game, never a path, so a page cannot
//! make the launcher read or write another folder.

use super::flags::{analyse, watch_for};
pub use super::flags::GAME;
use super::history::{
    self, listing_changes, paths_changed, Diff, Diffs, Kind, Opened, Tip, MAX_STEP_BYTES,
};
use super::history_view::depth_by;
use super::store::{Store, SERVICE};
use anyhow::{bail, ensure, Context, Result};
use dodged_ipc::ObjectSize;
use dodged_net::tree::{self, packed};
use dodged_package::diff::{source_text, Blob, Tree, MAX_TEXT_BYTES};
use dodged_package::merge::merge_text;
use dodged_package::{outside_sources, Content, Hash, Manifest, ObjectRef, MAX_MANIFEST_BYTES};
use dodged_sdk_proto::ids::GameKey;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;

/// `.dodged/folder.json`.
const FILE: &str = "folder.json";
/// The book of working folders in the state folder; other sections of it
/// belong to the offers.
const BOOK: &str = "changes.json";
/// `.dodged/theirs/<path>`: their version of a file the merge left alone.
const THEIRS: &str = "theirs";
/// `.dodged/merge-done`: the root being merged, then one line per path done.
const DONE: &str = "merge-done";

/// `.dodged/folder.json`: whose sources the folder holds and from which
/// release its changes are counted.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Folder {
    pub network: i32,
    /// The GameKey of the record, hex.
    pub record: String,
    /// The `manifestHash` of the base release, hex. A folder saved before
    /// 15.11 names it `release`.
    #[serde(alias = "release")]
    pub base: String,
    /// Paths a merge left with conflict markers.
    #[serde(default)]
    pub conflicts: Vec<String>,
    /// Paths whose version of the release a merge laid into
    /// `.dodged/theirs/<path>`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub theirs: Vec<String>,
    /// The release a merge into the folder is under way from, hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pulling: Option<String>,
}

impl Folder {
    pub fn new(network: i32, record: GameKey, base: &Hash) -> Self {
        Self {
            network,
            record: record.to_hex(),
            base: hex::encode(base),
            conflicts: Vec::new(),
            theirs: Vec::new(),
            pulling: None,
        }
    }

    /// `.dodged/folder.json` of `folder`.
    pub fn read(folder: &Path) -> Result<Self> {
        let path = folder.join(SERVICE).join(FILE);
        let bytes = std::fs::read(&path).context("в папке нет .dodged/folder.json")?;
        serde_json::from_slice(&bytes).context(".dodged/folder.json повреждён")
    }

    pub fn write(&self, folder: &Path) -> Result<()> {
        let mut bytes = serde_json::to_vec(self)?;
        bytes.push(b'\n');
        place(folder, &format!("{SERVICE}/{FILE}"), &bytes)
    }

    pub fn base(&self) -> Result<Hash> {
        parse(&self.base)
    }

    /// Joins the Conflict and Theirs paths of the journal `.dodged/merge-done`
    /// a cut-off merge left, then keeps only what the person has not
    /// resolved yet: a conflict while a line of its file starts with
    /// `<<<<<<< `, a path of `theirs` while `.dodged/theirs/<path>` lies.
    pub fn resolve(&mut self, folder: &Path) {
        let journal = std::fs::read_to_string(folder.join(SERVICE).join(DONE)).unwrap_or_default();
        let lines = journal.lines().skip(1);
        let done: Vec<MergedPath> = lines.filter_map(|l| serde_json::from_str(l).ok()).collect();
        self.join(&done);
        self.conflicts.retain(|path| {
            let text = std::fs::read(tree::join(folder, path)).unwrap_or_default();
            (text.split(|b| *b == b'\n')).any(|line| line.starts_with(b"<<<<<<< "))
        });
        let aside = folder.join(SERVICE).join(THEIRS);
        self.theirs.retain(|path| tree::join(&aside, path).exists());
    }

    /// The folder holds the sources of `record` in this network.
    pub fn is_of(&self, record: GameKey) -> bool {
        self.record == record.to_hex() && self.network == crate::ton_reads::family().network_id
    }

    /// «Принять» waits for a cut-off «Подтянуть»: the folder holds half of
    /// the release on the old base, and the journal of the pull must stay.
    pub fn not_pulling(&self) -> Result<()> {
        ensure!(
            self.pulling.is_none(),
            "Сначала завершите «Подтянуть релиз»"
        );
        Ok(())
    }

    /// «Предложить» and «Опубликовать релиз» of `folder` wait for a cut-off
    /// «Подтянуть» ([`Self::not_pulling`]) and for every path a merge left
    /// that the person has not resolved ([`Self::resolve`]).
    pub fn resolved(&self, folder: &Path) -> Result<()> {
        self.not_pulling()?;
        let mut open = self.clone();
        open.resolve(folder);
        if let Some(path) = open.conflicts.first() {
            bail!("в файле {path} остались метки конфликта: разрешите их");
        }
        if let Some(path) = open.theirs.first() {
            bail!("версия релиза файла {path} лежит в .dodged/theirs: перенесите нужное в файл и удалите её");
        }
        Ok(())
    }

    /// The paths a merge left with `outcome` Conflict and Theirs joined to
    /// the lists, then [`Self::resolve`].
    fn note(&mut self, folder: &Path, paths: &[MergedPath]) {
        self.join(paths);
        self.resolve(folder);
    }

    /// The paths with `outcome` Conflict and Theirs joined to the lists.
    fn join(&mut self, paths: &[MergedPath]) {
        let joined = |list: &mut Vec<String>, outcome: Outcome| {
            let mut set: BTreeSet<String> = list.drain(..).collect();
            let new = paths.iter().filter(|p| p.outcome == outcome);
            set.extend(new.map(|p| p.path.clone()));
            *list = set.into_iter().collect();
        };
        joined(&mut self.conflicts, Outcome::Conflict);
        joined(&mut self.theirs, Outcome::Theirs);
    }
}

/// A `manifestHash` of `.dodged/folder.json`.
pub(super) fn parse(text: &str) -> Result<Hash> {
    let bytes = hex::decode(text).ok().and_then(|b| b.try_into().ok());
    bytes.context(".dodged/folder.json повреждён")
}

/// [`history::tip`] with its root and listing entered as used: they go into
/// the showcase cache and leave it by its rule (policy §7).
pub fn tip(store: &Store, manifest: &Hash) -> Result<Tip> {
    let came = Mutex::new(BTreeSet::new());
    let fetch = |hash: Hash, size: ObjectSize, root: Hash, limit: Duration| {
        (store.fetch)(hash, size, root, limit)?;
        came.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(hash);
        Ok(())
    };
    let tip = history::tip(
        &Store {
            fetch: &fetch,
            ..*store
        },
        manifest,
    )?;
    let came = came.into_inner().unwrap_or_else(PoisonError::into_inner);
    let (_, manifest_path) = store
        .find_object(manifest)
        .context("объект не сохранён")?;
    let size = std::fs::metadata(manifest_path)?.len();
    let root = ObjectRef {
        blake3: *manifest,
        size,
    };
    (store.used)(&root, came.contains(manifest));
    let source = tip.parsed.source().context("нет payload.source")?;
    (store.used)(&source, came.contains(&source.blake3));
    Ok(tip)
}

/// Release root `at`, checked and entered as used.
pub(super) fn root(store: &Store, at: &Hash) -> Result<Manifest> {
    let (_, fetched) = store.have(at, ObjectSize::Bounded(MAX_MANIFEST_BYTES), at)?;
    let bytes = store
        .sealed_bytes(at, MAX_MANIFEST_BYTES)
        .context("корень релиза не прошёл проверку BLAKE3")?;
    let root = ObjectRef {
        blake3: *at,
        size: bytes.len() as u64,
    };
    (store.used)(&root, fetched);
    Ok(Manifest::decode_verified(at, &bytes)?)
}

/// Completes a [`Tip`] from an already-verified [`Manifest`] `parsed` of `at`,
/// fetching and recording `payload.source` once without re-reading the manifest.
pub(super) fn tip_of_root(store: &Store, at: &Hash, parsed: Manifest) -> Result<Option<Tip>> {
    let Some(source_ref) = parsed.source() else {
        return Ok(None);
    };
    let (_, fetched) = store.have(&source_ref.blake3, ObjectSize::Exact(source_ref.size), at)?;
    let source = parsed.decode_source(&store.read_object(&source_ref)?)?;
    (store.used)(&source_ref, fetched);
    Ok(Some(Tip {
        manifest: *at,
        parsed,
        source,
    }))
}

/// The parent release root `at` names, its root entered as used.
pub(super) fn parent(store: &Store, at: &Hash) -> Option<Hash> {
    root(store, at).ok()?.parent()
}

/// The release «Подтянуть» merges into the folder: the one a cut-off merge
/// was from, else `shown`, the release the page shows; only when the base
/// of the folder is below it ([`depth_by`]) — never an older one. The roots
/// between them come through `store`: the release is to be fetched anyway.
pub fn newer(store: &Store, named: &Folder, shown: Option<&Hash>) -> Result<Option<Hash>> {
    let base = named.base()?;
    let wanted = match &named.pulling {
        Some(pulling) => Some(parse(pulling)?),
        None => shown.copied(),
    };
    Ok(wanted.filter(|release| depth_by(store, release, &base).is_some_and(|d| d > 0)))
}

/// One writer of the book at a time.
static BOOK_LOCK: Mutex<()> = Mutex::new(());

/// The book: `folders` — record hex → path; the other sections are kept
/// as they are.
fn read_book(state: &Path) -> serde_json::Map<String, serde_json::Value> {
    let bytes = std::fs::read(state.join(BOOK)).unwrap_or_default();
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// `folder` becomes the working folder of `record` in the book of `state`.
pub fn remember(state: &Path, record: GameKey, folder: &Path) -> Result<()> {
    let _held = BOOK_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut book = read_book(state);
    let folders = book
        .entry("folders")
        .or_insert_with(|| serde_json::json!({}));
    if !folders.is_object() {
        *folders = serde_json::json!({});
    }
    folders[record.to_hex()] = folder.display().to_string().into();
    dodged_core::atomic_json(&state.join(BOOK), &book)
}

/// Working folders whose AI-agent guide has already been synced in this process.
static GUIDED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

/// The working folder of `record` and its `folder.json`: none when the book
/// names none, or the folder is gone or now holds another record. The guide
/// for an AI agent is brought up to this launcher once per folder per process.
pub fn working(state: &Path, record: GameKey) -> Option<(PathBuf, Folder)> {
    let book = {
        let _held = BOOK_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        read_book(state)
    };
    let path = PathBuf::from(book.get("folders")?.get(record.to_hex())?.as_str()?);
    let named = Folder::read(&path).ok()?;
    if !named.is_of(record) {
        return None;
    }
    let needs_guide = !GUIDED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(&path);
    if needs_guide {
        match super::store::agent_guide(&path) {
            Ok(()) => {
                GUIDED
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(path.clone());
            }
            Err(error) => eprintln!("agent guide not written: {error:#}"),
        }
    }
    Some((path, named))
}

/// The releases «Скачать в папку…» writes now, one entry per save.
static SAVING: Mutex<Vec<Hash>> = Mutex::new(Vec::new());

/// A release being saved into a folder: while this lives, [`saving`] names
/// it, so that neither the showcase's sweep ([`held`]) nor the cleaning of
/// the launcher's updater removes its objects under the save.
pub struct Saving(Hash);

impl Saving {
    pub fn new(release: Hash) -> Self {
        let mut saving = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
        saving.push(release);
        Self(release)
    }
}

impl Drop for Saving {
    fn drop(&mut self) {
        let mut saving = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = saving.iter().position(|release| *release == self.0) {
            saving.swap_remove(at);
        }
    }
}

/// The releases being saved now ([`Saving`]).
pub fn saving() -> BTreeSet<Hash> {
    let saving = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
    saving.iter().copied().collect()
}

/// What the showcase's sweep keeps (`main` holds it there): of the base of
/// each working folder in the book, of the release a cut-off «Подтянуть»
/// merges from and of a release being saved ([`saving`]), its root, its
/// listing and its packs, as far as the cache holds them; nothing is fetched.
pub fn held() -> BTreeSet<Hash> {
    let Ok(objects) = dodged_net::managed_pack_root() else {
        return BTreeSet::new();
    };
    let mut held = of_releases(&objects, saving());
    if let Ok(state) = dodged_core::Paths::state_dir() {
        held.extend(bases(&state, &objects));
    }
    held
}

pub(super) fn bases(state: &Path, objects: &Path) -> BTreeSet<Hash> {
    let book = {
        let _held = BOOK_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        read_book(state)
    };
    let folders = book.get("folders").and_then(|f| f.as_object()).into_iter();
    let paths = folders.flat_map(|f| f.values().filter_map(|path| path.as_str()));
    let named = paths.filter_map(|path| Folder::read(Path::new(path)).ok());
    let releases = named.flat_map(|named| {
        let pulling = named.pulling.as_deref().and_then(|p| parse(p).ok());
        named.base().ok().into_iter().chain(pulling)
    });
    of_releases(objects, releases)
}

/// Of each of `releases`, its root, its listing and its packs, as far as
/// `objects` holds them.
fn of_releases(objects: &Path, releases: impl IntoIterator<Item = Hash>) -> BTreeSet<Hash> {
    let mut held = BTreeSet::new();
    for base in releases {
        held.insert(base);
        let tip = super::offers::on_disk(objects, |store| history::tip(store, &base));
        if let Some(tip) = tip {
            held.extend(tip.parsed.source().map(|source| source.blake3));
            held.extend(tip.source.packs.iter().map(|pack| pack.blake3));
        }
    }
    held
}

/// The folder «Исходники» of a release this launcher published becomes the
/// working folder of its record, with the release as its base: the author
/// sees what goes into the next release. Only for a game.
pub fn adopt(state: &Path, record: GameKey, folder: &Path, release: &Hash) -> Result<()> {
    let network = crate::ton_reads::family().network_id;
    Folder::new(network, record, release).write(folder)?;
    super::store::agent_guide(folder)?;
    remember(state, record, folder)
}

/// [`adopt`] after a publish of the wizard: a failure is only written down,
/// the release is published either way.
pub fn adopt_published(record: Option<GameKey>, manifest: Option<&str>, folder: Option<&Path>) {
    let adopted = || -> Result<()> {
        let (Some(record), Some(manifest), Some(folder)) = (record, manifest, folder) else {
            return Ok(());
        };
        let release: Hash = hex::decode(manifest)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("manifestHash"))?;
        adopt(&dodged_core::Paths::state_dir()?, record, folder, &release)
    };
    if let Err(error) = adopted() {
        eprintln!("sources folder not adopted: {error:#}");
    }
}

/// The text sources of the folder as a release would carry them, and the
/// BLAKE3 of that listing: the state of the folder.
#[derive(Clone)]
pub struct Scan {
    pub listing: Content,
    pub hash: Hash,
}

/// The last scan, of which folder, whether launcher sources were kept, and at
/// which [`dodged_net::package::game_sources_stamp`].
static SCANNED: Mutex<Option<(PathBuf, bool, Hash, Scan)>> = Mutex::new(None);

/// How old the newest file of a kept [`Scan`] is at least.
const SETTLED: std::time::Duration = std::time::Duration::from_secs(2);

/// [`Scan`] of a game's sources folder (`launcher == false`).
pub fn scan(folder: &Path) -> Result<Scan> {
    scan_for(folder, false)
}

/// [`Scan`] of `folder`; while its stamp stays — the same files of the
/// sources, of the same size and time — the last one again, without
/// reading any file (the window asks every few seconds). A scan is kept
/// only when its newest file is older than [`SETTLED`]: a file rewritten
/// to the same size within one tick of the clock keeps its time, so a
/// fresh one is read again (the rule of racy git). When `launcher` is true,
/// binary assets (icons, fonts, bundled setup files) are kept as in a
/// launcher release.
pub fn scan_for(folder: &Path, launcher: bool) -> Result<Scan> {
    let now = std::time::SystemTime::now();
    let stamp = dodged_net::package::game_sources_stamp(folder)
        .filter(|(_, newest)| *newest + SETTLED <= now)
        .map(|(stamp, _)| stamp);
    if let Some(stamp) = stamp {
        let guard = SCANNED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, kind, of, scan)) = guard.as_ref() {
            if at == folder && *kind == launcher && *of == stamp {
                return Ok(scan.clone());
            }
        }
    }
    let content = if launcher {
        dodged_net::package::author_launcher_sources(folder)?.content
    } else {
        dodged_net::package::author_game_sources(folder)?
            .authored
            .content
    };
    let scan = Scan {
        listing: Content::decode(&content)?,
        hash: *blake3::hash(&content).as_bytes(),
    };
    if let Some(stamp) = stamp {
        let kept = (folder.to_owned(), launcher, stamp, scan.clone());
        *SCANNED.lock().unwrap_or_else(PoisonError::into_inner) = Some(kept);
    }
    Ok(scan)
}

/// The card of the working folder: its counts against the base.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderView {
    pub path: String,
    /// `manifestHash` of the base, hex.
    pub base: String,
    /// BLAKE3 of the current scanned source listing, hex: changes on any edit
    /// to tracked files so the UI fetches the full diff only when needed.
    pub state: String,
    pub changed: usize,
    pub added: usize,
    pub removed: usize,
    pub conflicts: Vec<String>,
    /// Unresolved paths whose version of a merge lies in `.dodged/theirs/<path>`.
    pub theirs: Vec<String>,
    /// A merge was cut off: «Подтянуть» finishes it.
    pub pulling: bool,
    /// The release «Подтянуть» merges ([`newer`]), hex.
    pub newer: Option<String>,
}

/// [`FolderView`] of `folder` against `base`, from the listings alone.
pub fn view(folder: &Path, named: &Folder, base: &Tip) -> Result<FolderView> {
    let launcher = base.parsed.kind == dodged_package::Kind::Launcher;
    let scan = scan_for(folder, launcher)?;
    let changed = paths_changed(Some(&base.source), &scan.listing);
    let count = |kind| changed.iter().filter(|(_, k)| *k == kind).count();
    let mut open = named.clone();
    open.resolve(folder);
    Ok(FolderView {
        path: folder.display().to_string(),
        base: named.base.clone(),
        state: hex::encode(scan.hash),
        changed: count(Kind::Changed),
        added: count(Kind::Added),
        removed: count(Kind::Removed),
        conflicts: open.conflicts,
        theirs: open.theirs,
        pulling: named.pulling.is_some(),
        newer: None,
    })
}

/// A file of the folder: missing, a plain file, or something else (a
/// folder, a link) that is never read or written through.
enum OnDisk {
    Missing,
    File(Blob),
    Other,
}

/// File `path` as a [`Blob`]: whole up to the text limit, else its first
/// bytes with the BLAKE3 of all of it — or with `listed`, the BLAKE3 the
/// scan just took: a larger file is not read again («Мои изменения»).
fn on_disk(path: &Path, listed: Option<&Hash>) -> Result<OnDisk> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(OnDisk::Missing),
        Err(e) => return Err(e.into()),
    };
    if !meta.is_file() || reparse(&meta) {
        return Ok(OnDisk::Other);
    }
    let mut input = std::fs::File::open(path)?;
    let size = meta.len();
    if size <= MAX_TEXT_BYTES {
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes)?;
        return Ok(OnDisk::File(Blob::whole(bytes)));
    }
    if let Some(blake3) = listed {
        let mut bytes = Vec::new();
        input.take(2).read_to_end(&mut bytes)?;
        let blake3 = *blake3;
        return Ok(OnDisk::File(Blob {
            size,
            blake3,
            bytes,
        }));
    }
    let (mut digest, mut start, mut read) = (blake3::Hasher::new(), Vec::new(), 0u64);
    let mut buffer = vec![0u8; 128 * 1024];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        start.extend(&buffer[..n.min(2usize.saturating_sub(start.len()))]);
        digest.update(&buffer[..n]);
        read += n as u64;
    }
    Ok(OnDisk::File(Blob {
        size: read,
        blake3: *digest.finalize().as_bytes(),
        bytes: start,
    }))
}

fn reparse(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_type().is_symlink() || meta.file_attributes() & 0x400 != 0
}

/// «Мои изменения»: the diff of the folder against its base and its flags.
/// The base side is read from the store and checked, the folder side from
/// the disk and checked against the listing just made.
pub fn open(store: &Store, folder: &Path, base: &Tip, scan: &Scan) -> Result<Opened> {
    let changes = listing_changes(Some(&base.source), &scan.listing);
    ensure!(
        changes.bytes <= MAX_STEP_BYTES,
        "изменённых файлов больше {} МиБ: изменение не разбирается",
        MAX_STEP_BYTES >> 20
    );
    fetch(store, base.into(), &changes.old)?;
    let packed = packed(&base.source)?;
    let old = (changes.old.iter())
        .map(|&i| {
            let blob = store.read_blob(&base.source, &packed, i)?;
            Ok((base.source.files[i].path.clone(), blob))
        })
        .collect::<Result<Tree>>()?;
    let new = (changes.new.iter())
        .map(|&i| {
            let file = &scan.listing.files[i];
            let listed = Some(&file.blake3);
            let blob = match on_disk(&tree::join(folder, &file.path), listed)? {
                OnDisk::File(blob) if (blob.size, blob.blake3) == (file.size, file.blake3) => blob,
                _ => bail!(
                    "файл {} изменился, пока его читали: откройте снова",
                    file.path
                ),
            };
            Ok((file.path.clone(), blob))
        })
        .collect::<Result<Tree>>()?;
    let (tree, flags) = analyse(&old, &new, watch_for(base.parsed.kind));
    Ok(Opened {
        old,
        new,
        answer: Diff {
            manifest: hex::encode(scan.hash),
            parent: None,
            base: Some(hex::encode(base.manifest)),
            base_kind: "base",
            tree,
            flags,
        },
    })
}

/// The diff «Мои изменения» opened last, and of which folder.
static OPENED: LazyLock<Diffs> = LazyLock::new(Diffs::default);
static LAST: Mutex<Option<(PathBuf, Hash, Hash)>> = Mutex::new(None);

/// «Мои изменения» of `folder` against `base`; with `path` — that one file
/// of the diff the list showed last, without reading the folder again.
pub fn changes(store: &Store, folder: &Path, base: &Tip, path: Option<&str>) -> Result<Diff> {
    let launcher = base.parsed.kind == dodged_package::Kind::Launcher;
    let last = LAST.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let known = last
        .filter(|(at, of, _)| at == folder && *of == base.manifest)
        .map(|(_, _, state)| state);
    let mut scanned = None;
    let state = match (path, known) {
        (Some(_), Some(state)) => state,
        _ => {
            let made = scan_for(folder, launcher)?;
            let state = made.hash;
            scanned = Some(made);
            *LAST.lock().unwrap_or_else(PoisonError::into_inner) =
                Some((folder.to_owned(), base.manifest, state));
            state
        }
    };
    let open_now = || {
        let made = match scanned.take() {
            Some(made) => made,
            None => scan_for(folder, launcher)?,
        };
        open(store, folder, base, &made)
    };
    OPENED.diff((Some(base.manifest), state), open_now, path)
}

/// What the merge did with one path.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    /// The folder was as the base: their version written, or the file
    /// removed.
    Taken,
    /// The folder was already as theirs.
    Same,
    /// Changed on both sides, merged line by line without a conflict.
    Merged,
    /// Merged with conflict markers.
    Conflict,
    /// Changed on both sides and not text, or removed in the folder, or in
    /// the way of another path: the file stays, theirs is in
    /// `.dodged/theirs/<path>`.
    Theirs,
    /// They removed a file the folder changed: it stays.
    Kept,
    /// A protected path (§9а.6): not written anywhere.
    Protected,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MergedPath {
    pub path: String,
    pub outcome: Outcome,
}

/// The result of «Подтянуть» (and of «Принять»): each path they changed.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeReport {
    pub paths: Vec<MergedPath>,
    /// Paths with conflict markers in the folder now.
    pub conflicts: Vec<String>,
    /// The base of the folder after the merge, hex.
    pub base: String,
    /// The [`agent_file`] paths the merge wrote or laid aside: their new
    /// text is to be read before an agent or an editor opens the folder.
    pub agent_files: Vec<String>,
}

impl MergeReport {
    fn new(paths: Vec<MergedPath>, conflicts: Vec<String>, base: String) -> Self {
        let agent_files = (paths.iter())
            .filter(|p| {
                use Outcome::*;
                matches!(p.outcome, Taken | Merged | Conflict | Theirs) && agent_file(&p.path)
            })
            .map(|p| p.path.clone())
            .collect();
        Self {
            paths,
            conflicts,
            base,
            agent_files,
        }
    }
}

/// A tree merged from: the root its objects come under and its listing.
#[derive(Clone, Copy)]
pub struct Side<'a> {
    pub root: Hash,
    pub source: &'a Content,
}

impl<'a> From<&'a Tip> for Side<'a> {
    fn from(tip: &'a Tip) -> Self {
        Self {
            root: tip.manifest,
            source: &tip.source,
        }
    }
}

/// Names of AI agents and editors protected anywhere on a path, besides
/// `.git*` and `.cursor*`; the guide of the folder names each.
pub(super) const PROTECTED_NAMES: &[&str] = &[
    ".claude",
    ".vscode",
    ".idea",
    ".windsurf",
    ".gemini",
    ".roo",
    ".continue",
    ".codex",
    ".kiro",
    ".junie",
    ".zed",
    ".vs",
    ".windsurfrules",
    ".clinerules",
    ".amazonq",
    ".qwen",
    ".kilocode",
    ".crush",
];
/// File names of agents, editors, MSBuild and the Windows shell, besides
/// `claude*.md`; and `HEAD`: a folder with it, `objects/` and `refs/` is a
/// bare repository to git, which then runs what its `config` names (22.11).
pub(super) const PROTECTED_FILES: &[&str] = &[
    "head",
    "agents.md",
    "agents.override.md",
    "gemini.md",
    "qwen.md",
    "crush.md",
    "crush.json",
    ".crush.json",
    ".mcp.json",
    "desktop.ini",
    "opencode.json",
    "opencode.jsonc",
    "directory.build.props",
    "directory.build.targets",
];
/// File name ends of the Windows shell.
pub(super) const PROTECTED_ENDS: &[&str] = &[".url", ".scf", ".lnk", ".library-ms"];

/// A file the Windows Explorer reads or follows when the folder is opened
/// (`desktop.ini`, `*.url`, `*.scf`, `*.lnk`, `*.library-ms`): never written
/// by «Скачать в папку…», «Подтянуть» or «Принять» (R2N-2).
pub fn shell_file(path: &str) -> bool {
    let name = path
        .rsplit('/')
        .next()
        .unwrap_or(path)
        .trim_end_matches(['.', ' '])
        .to_lowercase();
    name == "desktop.ini" || PROTECTED_ENDS.iter().any(|end| name.ends_with(end))
}

/// A path «Принять» never writes (§9а.6): `.gitignore` and anything of
/// `.git*` at any depth, `.dodged`, 8.3 names (`~digit`), files of AI agents,
/// editors and MSBuild, files of the Windows shell. Without regard to case, after
/// trailing dots and spaces.
pub fn protected(path: &str) -> bool {
    if shell_file(path) {
        return true;
    }
    let parts: Vec<String> = (path.split('/'))
        .map(|part| part.trim_end_matches(['.', ' ']).to_lowercase())
        .collect();
    let last = parts.len() - 1;
    parts.iter().enumerate().any(|(at, part)| {
        let short = part
            .char_indices()
            .any(|(i, c)| c == '~' && part[i + 1..].starts_with(|d: char| d.is_ascii_digit()));
        let file = at == last
            && (PROTECTED_FILES.contains(&part.as_str())
                || (part.starts_with("claude") && part.ends_with(".md")));
        part.starts_with(".git")
            || part == SERVICE
            || part.starts_with(".cursor")
            || PROTECTED_NAMES.contains(&part.as_str())
            || short
            || file
    })
}

/// A file AI agents or editors read or run when the folder is opened: a
/// [`protected`] path but `.gitignore`. «Что проверить» flags its change
/// (`agentFile`), the report of «Подтянуть» names it apart.
pub fn agent_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    protected(path)
        && !name
            .trim_end_matches(['.', ' '])
            .eq_ignore_ascii_case(".gitignore")
}

/// Whether `path` can be written under `folder`: each folder on the way is a
/// plain folder or missing, the file a plain file or missing, and no name on
/// the way differs from the one there only by case.
pub(super) fn clear(folder: &Path, path: &str) -> Result<bool> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{
            FindClose, FindFirstFileW, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_REPARSE_POINT, WIN32_FIND_DATAW,
        },
    };
    let parts: Vec<&str> = path.split('/').collect();
    let mut at = folder.to_owned();
    for (n, part) in parts.iter().enumerate() {
        if part.is_empty()
            || *part == "."
            || *part == ".."
            || part.contains(['*', '?', '<', '>', '"'])
        {
            return Ok(false);
        }
        let candidate = at.join(part);
        let wide: Vec<u16> = candidate.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
        let handle = unsafe { FindFirstFileW(wide.as_ptr(), &mut data) };
        if handle == INVALID_HANDLE_VALUE {
            let err = std::io::Error::last_os_error();
            let code = err.raw_os_error().unwrap_or(0) as u32;
            if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
                if n == 0 && !folder.is_dir() {
                    return Err(err.into());
                }
                return Ok(std::fs::symlink_metadata(&candidate).is_err());
            }
            return Err(err.into());
        }
        unsafe { FindClose(handle) };
        let len = data
            .cFileName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(data.cFileName.len());
        let Ok(name) = String::from_utf16(&data.cFileName[..len]) else {
            return Ok(false);
        };
        let attrs = data.dwFileAttributes;
        let is_reparse = attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0;
        let is_dir = attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
        let is_device = attrs & FILE_ATTRIBUTE_DEVICE != 0;
        let last = n + 1 == parts.len();
        if name != *part || is_reparse || is_device || (last && is_dir) || (!last && !is_dir) {
            return Ok(false);
        }
        at = candidate;
    }
    Ok(true)
}

/// [`clear`], or why `path` is not written.
pub(super) fn ensure_clear(folder: &Path, path: &str) -> Result<()> {
    ensure!(
        clear(folder, path)?,
        "{path} не записан: на его пути ссылка, папка или имя в другом регистре"
    );
    Ok(())
}

/// A file written into a folder of sources after [`ensure_clear`] — the
/// files of a merge, the launcher's own under `.dodged` and its guide for
/// an agent: the file is replaced atomically, beside it and renamed
/// ([`dodged_package::replace_file`]), so a hard link there keeps the file it
/// shares. Folders above `folder` are not checked: a Desktop or Documents
/// may well be redirected.
pub(super) fn place(folder: &Path, path: &str, bytes: &[u8]) -> Result<()> {
    std::fs::create_dir_all(folder)?;
    ensure_clear(folder, path)?;
    let target = tree::join(folder, path);
    std::fs::create_dir_all(target.parent().context("папка файла")?)?;
    dodged_package::replace_file(&target, bytes)
}

/// File `index` of `side` whole, checked against its BLAKE3: one larger
/// than a diff reads comes from its object.
fn whole(store: &Store, side: Side, index: usize) -> Result<Vec<u8>> {
    let file = &side.source.files[index];
    let packed = packed(side.source)?;
    if file.size <= MAX_TEXT_BYTES {
        return Ok(store.read_blob(side.source, &packed, index)?.bytes);
    }
    let (object, at) = tree::holder(side.source, &packed, index).context("пустой файл")?;
    let mut bytes = store.read_object(&object)?;
    let at = usize::try_from(at).ok();
    let end = at.and_then(|at| at.checked_add(usize::try_from(file.size).ok()?));
    let (Some(at), Some(end)) = (at, end.filter(|&end| end <= bytes.len())) else {
        bail!("файл вне своего объекта");
    };
    bytes.truncate(end);
    bytes.drain(..at);
    ensure!(
        blake3::hash(&bytes).as_bytes() == &file.blake3,
        "файл {} не совпал с BLAKE3 списка исходников",
        file.path
    );
    Ok(bytes)
}

/// [`source_text`] of file `index` of `side`, whose `blob` holds only its
/// start when it is larger than a diff reads: then it is read [`whole`].
pub(super) fn stored_text(store: &Store, side: Side, index: usize, blob: &Blob) -> Result<bool> {
    if blob.bytes.len() as u64 == blob.size {
        return Ok(source_text(&blob.bytes));
    }
    Ok(source_text(&whole(store, side, index)?))
}

/// Whether a blob may be merged line by line: whole source text within the
/// limits of a diff ([`Blob::lines`]).
fn text(blob: &Blob) -> Option<&str> {
    blob.lines().ok().and(blob.text())
}

/// Merges the change `base` → `theirs` into `folder` by the table of §6,
/// their objects on the disk already ([`fetch_sides`]); only the paths they
/// changed are read or written, `guard` keeps the protected paths out (an
/// offer with a file that is not source text is not opened at all,
/// `review::trees`). `label` names their side in the conflict markers.
/// Run again after a break, it goes on from the path it stopped at.
pub fn merge_into(
    store: &Store,
    folder: &Path,
    base: Side,
    theirs: Side,
    label: &str,
    guard: bool,
) -> Result<Vec<MergedPath>> {
    let index = |of: &Content| -> BTreeMap<String, usize> {
        let files = of.files.iter().enumerate();
        files.map(|(i, f)| (f.path.clone(), i)).collect()
    };
    let (in_base, in_theirs) = (index(base.source), index(theirs.source));
    let changes = listing_changes(Some(base.source), theirs.source);
    let paths: BTreeSet<&str> = (changes.old.iter().map(|&i| &base.source.files[i]))
        .chain(changes.new.iter().map(|&i| &theirs.source.files[i]))
        .map(|f| f.path.as_str())
        .collect();

    // The journal names both sides: an offer of the same listing on
    // another base is another merge.
    let journal = format!("{SERVICE}/{DONE}");
    let root = format!("{} {}", hex::encode(base.root), hex::encode(theirs.root));
    let mut done: BTreeMap<String, Outcome> = BTreeMap::new();
    let previous = std::fs::read_to_string(tree::join(folder, &journal)).unwrap_or_default();
    let mut lines = previous.lines();
    if lines.next() == Some(root.as_str()) {
        for line in lines {
            if let Ok(entry) = serde_json::from_str::<MergedPath>(line) {
                done.insert(entry.path, entry.outcome);
            }
        }
    } else {
        place(folder, &journal, format!("{root}\n").as_bytes())?;
    }
    // Lines are added to the journal [`place`] began: it is checked again.
    ensure_clear(folder, &journal)?;
    let mut journal =
        (std::fs::OpenOptions::new().append(true)).open(tree::join(folder, &journal))?;

    let mut out = Vec::new();
    for path in paths {
        if let Some(outcome) = done.get(path) {
            out.push(MergedPath {
                path: path.to_owned(),
                outcome: *outcome,
            });
            continue;
        }
        let outcome = merge_path(
            store,
            folder,
            path,
            (base, in_base.get(path).copied()),
            (theirs, in_theirs.get(path).copied()),
            label,
            guard,
        )?;
        let entry = MergedPath {
            path: path.to_owned(),
            outcome,
        };
        writeln!(journal, "{}", serde_json::to_string(&entry)?)?;
        out.push(entry);
    }
    journal.sync_all()?;
    Ok(out)
}

/// The objects of the files that differ between `base` and `theirs`, both
/// sides: what [`merge_into`] reads. Got before anything of a merge is
/// written, `folder.json` too: a failure leaves the folder as it was.
pub fn fetch_sides(store: &Store, base: Side, theirs: Side) -> Result<()> {
    let changes = listing_changes(Some(base.source), theirs.source);
    fetch(store, base, &changes.old)?;
    fetch(store, theirs, &changes.new)
}

/// The objects that hold files `indexes` of `side`, entered as used: the
/// one way sources get the objects of their files.
pub fn fetch(store: &Store, side: Side, indexes: &[usize]) -> Result<()> {
    let packed = packed(side.source)?;
    let mut seen = BTreeSet::new();
    for &index in indexes {
        if let Some((object, _)) = tree::holder(side.source, &packed, index) {
            if seen.insert(object.blake3) {
                let exact = ObjectSize::Exact(object.size);
                let (_, fetched) = store.have(&object.blake3, exact, &side.root)?;
                (store.used)(&object, fetched);
            }
        }
    }
    Ok(())
}

/// One path of [`merge_into`].
fn merge_path(
    store: &Store,
    folder: &Path,
    path: &str,
    (base, base_file): (Side, Option<usize>),
    (theirs, their_file): (Side, Option<usize>),
    label: &str,
    guard: bool,
) -> Result<Outcome> {
    // Never written by any merge: the folder's git, the launcher's own, and
    // Windows shell files (`desktop.ini`, `*.url`, `*.scf`, `*.lnk`, `*.library-ms`).
    if outside_sources(path) || shell_file(path) || (guard && protected(path)) {
        return Ok(Outcome::Protected);
    }
    let blob = |side: Side, index: usize| {
        store.read_blob(side.source, &packed(side.source)?, index)
    };
    let target = tree::join(folder, path);
    let to_aside = || -> Result<Outcome> {
        if let Some(index) = their_file {
            let aside = format!("{SERVICE}/{THEIRS}/{path}");
            place(folder, &aside, &whole(store, theirs, index)?)?;
        }
        Ok(Outcome::Theirs)
    };
    if !clear(folder, path)? {
        return to_aside();
    }
    let mine = match on_disk(&target, None)? {
        OnDisk::Other => return to_aside(),
        OnDisk::Missing => None,
        OnDisk::File(blob) => Some(blob),
    };
    let key =
        |side: Side, i: Option<usize>| i.map(|i| &side.source.files[i]).map(|f| (f.size, f.blake3));
    let mine_key = mine.as_ref().map(|b| (b.size, b.blake3));
    let (base_key, their_key) = (key(base, base_file), key(theirs, their_file));
    if mine_key == their_key {
        return Ok(Outcome::Same);
    }
    if mine_key == base_key {
        match their_file {
            Some(index) => place(folder, path, &whole(store, theirs, index)?)?,
            None => std::fs::remove_file(&target)?,
        }
        return Ok(Outcome::Taken);
    }
    let (Some(mine), Some(their_index)) = (mine, their_file) else {
        // Removed on one side and changed on the other.
        return match their_file {
            None => Ok(Outcome::Kept),
            Some(_) => to_aside(),
        };
    };
    let their_blob = blob(theirs, their_index)?;
    let base_blob = match base_file {
        Some(index) => blob(base, index)?,
        None => Blob::whole(Vec::new()),
    };
    let merged = match (text(&base_blob), text(&mine), text(&their_blob)) {
        (Some(old), Some(mine), Some(new)) => merge_text(old, mine, new, ("mine", label)),
        _ => None,
    };
    let Some(merged) = merged else {
        return to_aside();
    };
    place(folder, path, merged.text.as_bytes())?;
    Ok(match merged.conflicts {
        0 => Outcome::Merged,
        _ => Outcome::Conflict,
    })
}

/// One merge into a working folder at a time: «Подтянуть» and «Принять»
/// each read `folder.json`, write files and the journal, then write
/// `folder.json` whole.
static MERGE_LOCK: Mutex<()> = Mutex::new(());

/// «Подтянуть релиз»: the [`newer`] release merged into the working
/// `folder`; its base becomes that release, with conflicts too (§6).
/// `pulling` in `folder.json` says a merge is under way: the next run
/// finishes that one, whatever the page shows by then.
pub fn pull(
    store: &Store,
    folder: &Path,
    shown: Option<&Hash>,
    known: &crate::releases::Named,
) -> Result<MergeReport> {
    let _held = MERGE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut named = Folder::read(folder)?;
    // A journal of another merge is replaced: its paths join the lists first.
    named.resolve(folder);
    let target = newer(store, &named, shown)?.context("нет релиза новее базы папки")?;
    let theirs = tip(store, &target)?;
    let base = tip(store, &named.base()?)?;
    fetch_sides(store, (&base).into(), (&theirs).into())?;
    let root = hex::encode(target);
    named.pulling = Some(root.clone());
    named.write(folder)?;
    let label = format!("release {}", &root[..8]);
    let paths = merge_into(
        store,
        folder,
        (&base).into(),
        (&theirs).into(),
        &label,
        false,
    )?;
    named.note(folder, &paths);
    named.base = root.clone();
    named.pulling = None;
    named.write(folder)?;
    let _ = std::fs::remove_file(folder.join(SERVICE).join(DONE));
    super::git::pulled(store, folder, (&theirs).into(), known);
    Ok(MergeReport::new(paths, named.conflicts, root))
}

/// «Принять»: the change `base` → `theirs` (an offer) merged into the
/// folder of the record under the guard of §9а.6. The base of the folder
/// stays (§6); what it left joins the lists «Предложить» checks. Refused
/// while a «Подтянуть» is cut off: its journal of paths done must stay.
pub fn accept(
    store: &Store,
    folder: &Path,
    base: Side,
    theirs: Side,
    label: &str,
) -> Result<MergeReport> {
    let _held = MERGE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut named = Folder::read(folder)?;
    named.not_pulling()?;
    named.resolve(folder);
    fetch_sides(store, base, theirs)?;
    let paths = merge_into(store, folder, base, theirs, label, true)?;
    named.note(folder, &paths);
    named.write(folder)?;
    let _ = std::fs::remove_file(folder.join(SERVICE).join(DONE));
    Ok(MergeReport::new(paths, named.conflicts, named.base))
}

#[cfg(test)]
mod lock_tests {
    use super::*;
    use std::sync::mpsc;

    /// «Подтянуть» and «Принять» each wait while another merge holds the
    /// folder: neither reads `folder.json` before.
    #[test]
    fn a_merge_waits_for_the_one_under_way() {
        for accepting in [false, true] {
            let held = MERGE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
            let (send, done) = mpsc::channel();
            let merge = std::thread::spawn(move || {
                let folder = tempfile::tempdir().unwrap();
                let fetch =
                    |_: Hash, _: ObjectSize, _: Hash, _: Duration| Err::<(), String>("нет".into());
                let store = Store {
                    objects: folder.path(),
                    extra: &[],
                    fetch: &fetch,
                    used: &super::super::store::unrecorded,
                    limit: None,
                };
                let empty = Content::whole_files(Vec::new(), Vec::new()).unwrap();
                let side = || Side {
                    root: [0; 32],
                    source: &empty,
                };
                let known = crate::releases::Named::new();
                // No folder.json: refused, once the lock is given.
                let refused = match accepting {
                    true => accept(&store, folder.path(), side(), side(), "c").is_err(),
                    false => pull(&store, folder.path(), None, &known).is_err(),
                };
                send.send(refused).unwrap();
            });
            let waiting = done.recv_timeout(Duration::from_millis(300));
            assert!(waiting.is_err(), "accepting {accepting}: it waits");
            drop(held);
            assert!(done.recv_timeout(Duration::from_secs(30)).unwrap());
            merge.join().unwrap();
        }
    }
}
