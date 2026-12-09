//! The player's own build of a version (policy §9): the sources come from
//! «Скачать в папку…» of «Исходники» (`sources::store::save`), an outside
//! tool builds them, «Сверить мою сборку…» compares the built files with
//! the release by BLAKE3 and keeps the journal `state/builds.json`
//! ([`MAX_BUILDS`]).
//! «Проверить файл…» says whether a downloaded file is a file of the own
//! record's current release. What a comparison means for the rule —
//! `offer::offer` (`built`).
//!
//! The player's folder is read only by the names `content.json` gives, each
//! file up to [`MAX_FILE_BYTES`], never through a link; nothing of it is run
//! or copied.

use super::fetch::{PEEK_LIMIT, SOURCES_LIMIT};
use super::pass::Updater;
use anyhow::{bail, ensure, Context, Result};
use dodged_ipc::ObjectSize;
use dodged_net::tree::read_object;
use dodged_package::{validate_relative_path, Hash, Package, PackageFile};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// Comparisons the journal keeps.
pub(super) const MAX_BUILDS: usize = 64;
/// A file of the player's folder is read up to this many bytes.
pub(super) const MAX_FILE_BYTES: u64 = 1 << 30;
/// Other files of the folder named at most; entries looked at at most.
const MAX_EXTRA: usize = 64;
const MAX_WALK: usize = 10_000;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FileState {
    Match,
    Differ,
    Missing,
    /// Not a plain file below the folder (a link, a folder) or bigger than
    /// the limit: it was not read.
    Refused,
}

/// One file the release names, as the player's folder has it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltFile {
    pub path: String,
    pub state: FileState,
    /// BLAKE3 of the player's file, hex; none when it was not read.
    pub blake3: Option<String>,
    /// BLAKE3 the release lists, hex.
    pub expected: String,
}

/// One comparison: an entry of the journal and the answer of the command.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Build {
    /// `manifestHash` of the version, hex.
    pub manifest: String,
    /// Unix seconds.
    pub at: u64,
    /// «Совпало»: every file the release names has its BLAKE3 (the main
    /// EXE of a signed release — its Authenticode SHA-256); other files of
    /// the folder are only named.
    pub matched: bool,
    /// BLAKE3 of the player's main EXE (`payload.entrypoint`), hex: the
    /// fact of «Возразить: сборка не совпала».
    pub entry: Option<String>,
    pub files: Vec<BuiltFile>,
    /// Files of the folder the release does not name, the first of them.
    #[serde(default)]
    pub extra: Vec<String>,
    #[serde(default)]
    pub extra_count: usize,
}

/// «Собрано вами: совпало, 09.11.2026»: the latest comparison of a version.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnBuild {
    pub matched: bool,
    pub at: u64,
    pub text: String,
    /// BLAKE3 of the player's main EXE, hex.
    pub entry: Option<String>,
}

pub(super) use crate::freshness::date;

/// The latest comparison of version `manifest` (hex) in `journal`.
pub(super) fn own(journal: &[Build], manifest: &str) -> Option<OwnBuild> {
    let build = journal.iter().rev().find(|b| b.manifest == manifest)?;
    Some(OwnBuild {
        matched: build.matched,
        at: build.at,
        text: format!(
            "Собрано вами: {}, {}",
            if build.matched {
                "совпало"
            } else {
                "не совпало"
            },
            date(build.at)
        ),
        entry: build.entry.clone(),
    })
}

/// The journal at `path`; empty when there is none. A damaged one is kept
/// beside it as `.bad` and the journal starts anew.
pub(super) fn journal(path: &Path) -> Vec<Build> {
    dodged_core::load_json(path).unwrap_or_default()
}

/// Adds `build` to the journal at `path`: the last [`MAX_BUILDS`] stay. Two
/// comparisons that end at once both stay: the journal is read, changed and
/// written as one step.
pub(super) fn record(path: &Path, build: &Build) -> Result<()> {
    let added = dodged_core::update_json(path, |builds: &mut Vec<Build>| {
        builds.push(build.clone());
        let extra = builds.len().saturating_sub(MAX_BUILDS);
        builds.drain(..extra);
        Ok(())
    });
    added.context("журнал сборок")
}

/// A link or another reparse point: never read through.
fn is_link(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const REPARSE_POINT: u32 = 0x400;
    if meta.file_attributes() & REPARSE_POINT != 0 {
        return true;
    }
    meta.file_type().is_symlink()
}

/// The plain file `relative` (a path of `content.json`) below `dir`: no
/// `..`, no absolute path, and no component of it is a link.
fn plain_file(dir: &Path, relative: &str) -> Result<Option<(PathBuf, u64)>> {
    validate_relative_path(relative)?;
    let mut path = dir.to_owned();
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        ensure!(!is_link(&meta), "{relative}: ссылка, не читается");
        let last = parts.peek().is_none();
        ensure!(
            meta.is_dir() != last,
            "{relative}: не обычный файл в этой папке"
        );
        if last {
            return Ok(Some((path, meta.len())));
        }
    }
    Ok(None)
}

/// BLAKE3 of the first `size` bytes of the file at `path`; more bytes than
/// that is an error.
fn hash_file(path: &Path, size: u64) -> Result<Hash> {
    let mut input = std::fs::File::open(path)?.take(size + 1);
    let mut digest = blake3::Hasher::new();
    let read = std::io::copy(&mut input, &mut digest)?;
    ensure!(read <= size, "файл изменился во время чтения");
    Ok(*digest.finalize().as_bytes())
}

/// The files below `dir` that `files` does not name, with `/` between the
/// parts: the first [`MAX_EXTRA`] and their number. Links are named and not
/// entered; names are compared without regard to case, as Windows does.
fn extras(dir: &Path, files: &[BuiltFile]) -> (Vec<String>, usize) {
    let named: BTreeSet<String> = files.iter().map(|f| f.path.to_lowercase()).collect();
    let (mut found, mut count, mut seen) = (Vec::new(), 0, 0);
    let mut dirs = vec![(dir.to_owned(), String::new())];
    while let Some((at, prefix)) = dirs.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&at)
            .into_iter()
            .flatten()
            .flatten()
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            seen += 1;
            if seen > MAX_WALK {
                return (found, count);
            }
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            let meta = std::fs::symlink_metadata(entry.path()).ok();
            if meta.as_ref().is_some_and(|m| m.is_dir() && !is_link(m)) {
                dirs.push((entry.path(), format!("{name}/")));
            } else if !named.contains(&name.to_lowercase()) {
                count += 1;
                if found.len() < MAX_EXTRA {
                    found.push(name);
                }
            }
        }
    }
    (found, count)
}

/// Compares the player's folder `dir` with `files` of release `manifest`,
/// whose main EXE is `entrypoint`. `signed` — the Authenticode SHA-256 of
/// the release's main EXE: a main EXE the author signed after the build
/// matches the player's by it, the signature is not in it (policy §9).
pub(super) fn compare(
    dir: &Path,
    manifest: &Hash,
    files: &[PackageFile],
    entrypoint: &str,
    signed: Option<&Hash>,
    at: u64,
) -> Build {
    let one = |file: &PackageFile| {
        let read = plain_file(dir, &file.path).and_then(|found| match found {
            None => Ok((FileState::Missing, None)),
            Some((_, size)) if size > MAX_FILE_BYTES => Ok((FileState::Refused, None)),
            Some((path, size)) => {
                let hash = hash_file(&path, size)?;
                let unsigned_same = || {
                    let mine = std::fs::read(&path).ok();
                    signed.is_some() && mine.and_then(|b| crate::authenticode::digest(&b)).as_ref() == signed
                };
                let state = if hash == file.blake3
                    || (file.path == entrypoint && unsigned_same())
                {
                    FileState::Match
                } else {
                    FileState::Differ
                };
                Ok((state, Some(hex::encode(hash))))
            }
        });
        let (state, blake3) = read.unwrap_or((FileState::Refused, None));
        BuiltFile {
            path: file.path.clone(),
            state,
            blake3,
            expected: hex::encode(file.blake3),
        }
    };
    let files: Vec<BuiltFile> = files.iter().map(one).collect();
    let (extra, extra_count) = extras(dir, &files);
    let entry = files.iter().find(|f| f.path == entrypoint);
    Build {
        manifest: hex::encode(manifest),
        at,
        // Other files of the folder are named, but install nothing.
        matched: !files.is_empty() && files.iter().all(|f| f.state == FileState::Match),
        entry: entry.and_then(|f| f.blake3.clone()),
        files,
        extra,
        extra_count,
    }
}

/// What «Проверить файл…» found.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Checked {
    /// The name of the chosen file.
    pub file: String,
    /// Its BLAKE3, hex.
    pub blake3: String,
    pub game_id: u64,
    pub release_id: u32,
    /// `entry` — the main EXE of the release; `file` — another file of it;
    /// `none` — no file of the release.
    pub matches: &'static str,
    /// The file of the release it is, if it is one.
    pub path: Option<String>,
    pub text: String,
}

impl Updater {
    pub(super) fn builds(&self) -> Vec<Build> {
        journal(&self.source.builds)
    }

    /// The player's latest comparison of version `manifest`.
    pub(super) fn built(&self, manifest: &Hash) -> Option<OwnBuild> {
        own(&self.builds(), &hex::encode(manifest))
    }

    /// The release `manifest` as its root and `content.json` name it; both
    /// are fetched when they are not on the disk.
    fn release_files(&self, manifest: &Hash) -> Result<Package> {
        let tip = self
            .tip(manifest, Some(PEEK_LIMIT))
            .context("версия не получена")?;
        let content = tip.parsed.game().context("нет payload")?.content;
        let exact = ObjectSize::Exact(content.size);
        self.object(&content.blake3, exact, manifest, PEEK_LIMIT)
            .context("список файлов релиза не получен")?;
        Package::new(tip.parsed, &read_object(&self.source.objects, &content)?)
    }

    /// «Сверить мою сборку…»: the files of `dir` the release `manifest`
    /// names against their BLAKE3 in the release; the answer goes to the
    /// journal and wakes a pass — a mismatch stops the version here.
    pub(super) fn compare_build(&self, manifest: Hash, dir: &Path) -> Result<Build> {
        let package = self.release_files(&manifest)?;
        let entrypoint = package
            .game()
            .entrypoint
            .as_deref()
            .context("в релизе лаунчера не указан главный EXE")?;
        let now = crate::freshness::unix_now();
        let mut build = compare(dir, &manifest, package.files(), entrypoint, None, now);
        // A main EXE that differs: the release's one is fetched, it may be
        // signed after the build.
        let differs = (build.files.iter())
            .any(|f| f.path == entrypoint && f.state == FileState::Differ);
        if let Some(signed) = differs.then(|| self.release_digest(&package, &manifest)).flatten() {
            build = compare(dir, &manifest, package.files(), entrypoint, Some(&signed), now);
        }
        record(&self.source.builds, &build)?;
        self.wake();
        Ok(build)
    }

    /// The Authenticode SHA-256 of the main EXE of release `manifest`,
    /// fetched and checked by BLAKE3 (supporting both unpacked files and files
    /// inside a transport pack); none when it is not had or no PE.
    fn release_digest(&self, package: &Package, manifest: &Hash) -> Option<Hash> {
        let entrypoint = package.game().entrypoint.as_deref()?;
        let index = package.files().iter().position(|f| f.path == entrypoint)?;
        let file = &package.files()[index];
        let packed = dodged_net::tree::packed(&package.content).ok()?;
        let (object, offset) = dodged_net::tree::holder(&package.content, &packed, index)?;
        let exact = ObjectSize::Exact(object.size);
        let path = self.object(&object.blake3, exact, manifest, SOURCES_LIMIT).ok()?;
        let mut input = std::fs::File::open(path).ok()?;
        std::io::Seek::seek(&mut input, std::io::SeekFrom::Start(offset)).ok()?;
        let mut bytes = Vec::with_capacity(file.size.min(MAX_FILE_BYTES) as usize);
        input.take(file.size).read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 == file.size && blake3::hash(&bytes).as_bytes() == &file.blake3)
            .then(|| crate::authenticode::digest(&bytes))
            .flatten()
    }

    /// «Проверить файл…»: is the file at `path` a file of the current
    /// release of the launcher's own record, by BLAKE3. The record is read
    /// with proofs now; an installer is no file of a release, and the
    /// answer says so.
    pub(super) fn check_file(&self, path: &Path) -> Result<Checked> {
        let record = self
            .source
            .own
            .context("У этой сборки лаунчера нет своей записи: сверить файл не с чем.")?;
        let read = (self.source.reads)(record).context("запись лаунчера не прочитана в TON")?;
        let (manifest, _) = read.current().context("в записи лаунчера нет релиза")?;
        let release_id = read.record.current.as_ref().map_or(0, |r| r.release_id);
        let package = self.release_files(&manifest)?;
        let meta = std::fs::metadata(path)?;
        ensure!(meta.is_file(), "выбран не файл");
        ensure!(
            meta.len() <= MAX_FILE_BYTES,
            "файл больше {} МиБ: не читается",
            MAX_FILE_BYTES >> 20
        );
        let hash = hash_file(path, meta.len())?;
        let found = package.files().iter().find(|f| f.blake3 == hash);
        let entrypoint = package.game().entrypoint.as_deref().unwrap_or("");
        let of = format!("лаунчера №{}, релиз №{release_id}", read.game_id);
        let (matches, text) = match found {
            Some(file) if file.path == entrypoint => (
                "entry",
                format!("Совпадает: это главный EXE ({}) {of}.", file.path),
            ),
            Some(file) => (
                "file",
                format!("Совпадает с файлом {} {of}; это не главный EXE.", file.path),
            ),
            None => (
                "none",
                format!(
                    "Не совпадает ни с одним файлом {of}. Установщик в релиз не входит: сверить можно только файлы релиза — главный EXE {entrypoint} и то, что лежит рядом с ним."
                ),
            ),
        };
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        Ok(Checked {
            file: name.unwrap_or_default(),
            blake3: hex::encode(hash),
            game_id: read.game_id,
            release_id,
            matches,
            path: found.map(|f| f.path.clone()),
            text,
        })
    }
}

/// The folder of a save or a comparison must exist; the dialog gives it.
pub(super) fn folder(path: Option<PathBuf>) -> Result<Option<PathBuf>> {
    match path {
        Some(path) if !path.is_dir() => bail!("выбрана не папка"),
        other => Ok(other),
    }
}
