//! The install folder and the switch: versions side by side in `versions\<key>\`
//! and `launcher.json`, a new version on trial and the way back at the next start
//! (`before_tauri`). A file is written only after its BLAKE3 matched.
//!
//! - **Where** — per user, `%LOCALAPPDATA%\Programs\DODGED` (policy §9). A
//!   new version lies next to the running one in `versions\<key>\` (its
//!   `manifestHash`; `0` — the installer's build).
//! - **What** — a release is one file, the EXE: the WebView2 loader and the
//!   licenses it needs are inside it (`runtime.rs`).
//! - **The switch** — «Перезапустить» (after the rule ran again, `pass`)
//!   moves the running EXE into its own version folder (Windows renames a
//!   running EXE, it only refuses to delete or overwrite it), the new EXE
//!   takes its place, and the new process starts once the old one has
//!   exited: two renames.
//! - **Trial** — the new version runs on trial: after [`TRIAL_STARTS`]
//!   starts that did not open the window, `main` switches back before
//!   Tauri; the previous EXE does the same with `--rollback`. Labels never
//!   switch off an installed version; «Вернуть прежнюю версию» is the
//!   player's own button while a previous version is kept. A version that
//!   failed its trial is not kept and not offered again.
//! - **Journal** — [`Journal`], `state\launcher-history.json` of the data
//!   folder: the releases staged here and the publisher of the own record as
//!   last read.

use crate::authenticode::{authenticode, Signature};
use crate::core::wallet_commands::address_shown;
use crate::setup::{LAYOUT, VERSIONS};
use anyhow::{ensure, Context, Result};
use dodged_net::tree::{join, write_files};
use dodged_package::{Hash, ObjectRef, Package, PackageFile};
use dodged_sdk_proto::ids::GameKey;
use dodged_ton::body::Keys as RecordKeys;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Starts of a new version that did not open the window before `main`
/// switches back.
pub const TRIAL_STARTS: u32 = 2;

/// One version of the launcher in the install folder.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    /// The launcher record; none for the build an installer put here.
    #[serde(default)]
    pub record: Option<GameKey>,
    #[serde(default)]
    pub game_id: Option<u64>,
    /// 0 — the installer's build.
    pub release_id: u32,
    /// `manifestHash`, hex; empty for an installer build.
    pub manifest: String,
    /// `manifest.version`, for display.
    pub version: String,
    /// `payload.entrypoint`: where the EXE lies in its version folder.
    pub entrypoint: String,
    /// `payload.source`: the sources the next version is compared with.
    #[serde(default)]
    pub source: Option<ObjectRef>,
    /// The verified files of the release.
    #[serde(default)]
    pub files: Vec<PackageFile>,
    #[serde(default)]
    pub signature: Option<Signature>,
    /// `payload.parent`, hex: the version this one is a step upon.
    #[serde(default)]
    pub parent: Option<String>,
    /// The publisher of its record when it was installed, as an address.
    #[serde(default)]
    pub author: Option<String>,
    /// `activationAt` of its release when it was installed (block time).
    #[serde(default)]
    pub activation_at: Option<u32>,
}

/// The release a version is staged from: its record, the record's number,
/// the `releaseId`, and what the proven read said of its publisher and time.
pub struct Origin {
    pub record: GameKey,
    pub game_id: u64,
    pub release_id: u32,
    /// The publisher of the record, as an address (`Version.author`).
    pub author: Option<String>,
    pub activation_at: Option<u32>,
}

/// A `manifestHash` of 64 hex digits; none — not one.
pub(super) fn hash_of(hex: &str) -> Option<Hash> {
    hex::decode(hex).ok()?.try_into().ok()
}

/// The per-user install folder and the file name of the running EXE at its
/// top.
#[derive(Clone, Debug)]
pub struct InstallPlace {
    pub dir: PathBuf,
    pub exe: String,
}

/// How the version a switch makes the running one starts.
#[derive(Clone, Copy)]
enum Start {
    /// A new version: on trial ([`TRIAL_STARTS`]).
    Trial,
    /// The kept previous version: as it is.
    Kept,
}

impl Version {
    /// The name of its folder in `versions\`: the `manifestHash`, `0` for the
    /// installer's build (release ids repeat across records).
    fn key(&self) -> String {
        if self.manifest.is_empty() {
            "0".to_owned()
        } else {
            self.manifest.clone()
        }
    }

    /// «лаунчер №4, релиз №2»; never the title of its page.
    pub fn label(&self) -> String {
        match self.game_id {
            Some(id) => format!("лаунчер №{id}, релиз №{}", self.release_id),
            None => "версия из установщика".to_owned(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Layout {
    current: Option<Version>,
    previous: Option<Version>,
    staged: Option<Version>,
    /// The current version runs on trial: starts that did not open the
    /// window yet (policy §2, «После установки»).
    #[serde(default)]
    trial: Option<Trial>,
    /// The file name of the EXE at the top: `--rollback` of a version EXE
    /// finds it here.
    #[serde(default)]
    exe: Option<String>,
    /// `manifestHash` of the version that did not pass its trial here: it
    /// is not offered again (policy §2, «После установки»).
    #[serde(default)]
    failed: Option<String>,
}

/// `launcher.json` of the folder `dir`; none or damaged (kept as `.bad`) —
/// the installer's build alone.
fn read_layout(dir: &Path) -> Layout {
    dodged_core::load_json(&dir.join(LAYOUT)).unwrap_or_default()
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Trial {
    pub starts: u32,
}

/// The journal of installs, `launcher-history.json` in `state\` of the data
/// folder: apart from `launcher.json` (an older version that runs again
/// after a rollback rewrites that one), and kept when the launcher is
/// removed or installed anew from a file. Everything in it comes from
/// proven reads of TON: the publisher byte for byte as an address, the time
/// as block time.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Journal {
    /// The releases staged here, oldest first, at most [`JOURNAL_STEPS`];
    /// an entry is never rewritten. On disk — `steps`.
    #[serde(default, rename = "steps")]
    pub entries: Vec<Entry>,
    /// The publisher of the own record as the last pass read it.
    #[serde(default)]
    pub seen: Option<Seen>,
}

/// One staged release and the publisher of its record by the read the
/// install window was shown on.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub manifest: String,
    pub record: GameKey,
    pub game_id: u64,
    pub release_id: u32,
    pub publisher: String,
    /// Block time of that read.
    pub at: u32,
}

/// The publisher and the guardian of the own record last read (raw, hex),
/// and the block time a change of either was first noticed: it stays until
/// the own record changes.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Seen {
    pub record: GameKey,
    pub publisher: String,
    #[serde(default)]
    pub guardian: String,
    #[serde(default)]
    pub changed_at: Option<u32>,
}

/// Entries the journal keeps.
pub const JOURNAL_STEPS: usize = 32;
const JOURNAL: &str = "launcher-history.json";

impl Journal {
    /// The journal in the folder `dir`; none yet — empty.
    pub fn open(dir: &Path) -> Result<Self> {
        match std::fs::read(dir.join(JOURNAL)) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("launcher-history.json"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).context("launcher-history.json"),
        }
    }

    /// The journal of `dir` for a write. A damaged one goes to
    /// `launcher-history.json.bad` and a new one begins, its change of the
    /// own record `own` noticed at block time `at`: what the lost journal
    /// knew is not known, so the alarm is up and the developer's path
    /// closed.
    pub fn open_or_new(dir: &Path, own: Option<GameKey>, at: u32) -> Result<Self> {
        let path = dir.join(JOURNAL);
        match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(journal) => Ok(journal),
                Err(error) => {
                    dodged_core::keep_bad(&path, &error);
                    let seen = own.map(|record| Seen {
                        record,
                        publisher: String::new(),
                        guardian: String::new(),
                        changed_at: Some(at),
                    });
                    Ok(Self {
                        entries: Vec::new(),
                        seen,
                    })
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).context("launcher-history.json"),
        }
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir)?;
        dodged_core::atomic_json(&dir.join(JOURNAL), self)
    }

    /// A journal an earlier version kept in the install folder `from` goes
    /// to `to` once, unless `to` has one already.
    pub fn move_once(from: &Path, to: &Path) {
        let (old, new) = (from.join(JOURNAL), to.join(JOURNAL));
        if old.is_file() && !new.exists() && std::fs::create_dir_all(to).is_ok() {
            let _ = std::fs::rename(old, new);
        }
    }

    /// The entry of `manifest` (hex), if it was staged here.
    pub fn entry(&self, manifest: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.manifest == manifest)
    }

    /// Adds `entry` unless its release is there already; the oldest entries
    /// go past [`JOURNAL_STEPS`].
    pub fn add(&mut self, entry: Entry) {
        if self.entry(&entry.manifest).is_some() {
            return;
        }
        self.entries.push(entry);
        let over = self.entries.len().saturating_sub(JOURNAL_STEPS);
        self.entries.drain(..over);
    }

    /// The keys of the own record `record` read at block time `at`: another
    /// publisher or guardian than last seen, byte for byte, marks the change
    /// once, and the mark stays (A→X→A keeps it). Another own record starts
    /// anew, from the publisher of its last entry if it has one. True — the
    /// journal changed.
    pub fn note_seen(&mut self, record: GameKey, keys: &RecordKeys, at: u32) -> bool {
        let before = self.seen.clone();
        let (publisher, guardian) = (keys.publisher.to_hex(), keys.guardian.to_hex());
        let (changed, since) = match self.seen.take().filter(|s| s.record == record) {
            Some(seen) => (
                seen.publisher != publisher || seen.guardian != guardian,
                seen.changed_at,
            ),
            None => {
                let shown = address_shown(&keys.publisher, false);
                let last = self.entries.iter().rev().find(|e| e.record == record);
                (last.is_some_and(|e| e.publisher != shown), None)
            }
        };
        self.seen = Some(Seen {
            record,
            publisher,
            guardian,
            changed_at: since.or(changed.then_some(at)),
        });
        self.seen != before
    }

    /// When a change of the publisher of the own record `own` was noticed.
    pub fn changed(&self, own: Option<GameKey>) -> Option<u32> {
        let seen = self.seen.as_ref()?;
        (Some(seen.record) == own).then_some(seen.changed_at)?
    }
}

/// The per-user install folder (policy §9): the running EXE at its top,
/// `versions\<key>\` and `launcher.json`.
pub struct Install {
    dir: PathBuf,
    /// File name of the running EXE at the top of `dir`.
    exe: String,
    layout: Layout,
}

impl Install {
    /// Reads `launcher.json`; [`Install::recover`] repairs an interrupted
    /// switch (only under the updater's lock: it renames).
    pub fn open(dir: &Path, exe: &str) -> Result<Self> {
        Ok(Self {
            dir: dir.to_owned(),
            exe: exe.to_owned(),
            layout: read_layout(dir),
        })
    }

    /// The version running at the top; an installer build when none is named.
    pub fn current(&self) -> Version {
        self.layout.current.clone().unwrap_or_else(|| Version {
            record: None,
            game_id: None,
            release_id: 0,
            manifest: String::new(),
            version: "установлена установщиком".to_owned(),
            entrypoint: self.exe.clone(),
            source: None,
            files: Vec::new(),
            signature: None,
            parent: None,
            author: None,
            activation_at: None,
        })
    }

    /// `manifestHash` of the version that did not pass its trial here.
    pub fn failed(&self) -> Option<&str> {
        self.layout.failed.as_deref()
    }

    pub fn previous(&self) -> Option<&Version> {
        self.layout.previous.as_ref()
    }

    pub fn staged(&self) -> Option<&Version> {
        self.layout.staged.as_ref()
    }

    pub fn top(&self) -> PathBuf {
        self.dir.join(&self.exe)
    }

    fn version_dir(&self, version: &Version) -> PathBuf {
        self.dir.join(VERSIONS).join(version.key())
    }

    /// Where the EXE of `version` lies while it is not the running one.
    fn home(&self, version: &Version) -> PathBuf {
        join(&self.version_dir(version), &version.entrypoint)
    }

    fn save(&self) -> Result<()> {
        let layout = Layout {
            exe: Some(self.exe.clone()),
            ..self.layout.clone()
        };
        dodged_core::atomic_json(&self.dir.join(LAYOUT), &layout)
    }

    /// The trial of the current version, if it runs on one.
    #[cfg(test)]
    pub fn trial(&self) -> Option<Trial> {
        self.layout.trial
    }

    /// Called before Tauri: one more start of a version on trial. After
    /// [`TRIAL_STARTS`] starts that did not open the window the previous
    /// version comes back and the failed one goes: it is neither kept as
    /// the previous nor offered again. True — switched back.
    pub fn trial_start(&mut self) -> Result<bool> {
        let Some(mut trial) = self.layout.trial else {
            return Ok(false);
        };
        if trial.starts >= TRIAL_STARTS && self.layout.previous.is_some() {
            self.rollback()?;
            let failed = self.layout.previous.take().map(|v| v.manifest);
            self.layout.failed = failed;
            self.save()?;
            self.prune();
            return Ok(true);
        }
        trial.starts += 1;
        self.layout.trial = Some(trial);
        self.save()?;
        Ok(false)
    }

    /// The window of the version on trial has opened: the trial is over.
    pub fn trial_passed(&mut self) -> Result<()> {
        if self.layout.trial.take().is_some() {
            self.save()?;
        }
        Ok(())
    }

    /// A switch interrupted by a crash. Between its two renames there is no
    /// EXE at the top: the current one goes back. After both renames but
    /// before `launcher.json` was written, the current EXE lies in its
    /// folder and the one that left its folder runs: the layout says so.
    pub fn recover(&mut self) -> Result<()> {
        let current = self.current();
        let home = self.home(&current);
        if !self.top().exists() {
            if home.is_file() {
                std::fs::rename(&home, self.top()).context("вернуть EXE лаунчера на место")?;
            }
            return Ok(());
        }
        if !home.is_file() {
            return Ok(());
        }
        let moved: Vec<Version> = [self.layout.staged.clone(), self.layout.previous.clone()]
            .into_iter()
            .flatten()
            .filter(|v| v.key() != current.key() && !self.home(v).exists())
            .collect();
        if let [next] = moved.as_slice() {
            if self
                .layout
                .staged
                .as_ref()
                .is_some_and(|s| s.key() == next.key())
            {
                self.layout.staged = None;
            }
            self.layout.previous = Some(current);
            self.layout.current = Some(next.clone());
            self.save()?;
        }
        Ok(())
    }

    /// Writes the release `origin` names from verified objects to its
    /// version folder and names it staged. A complete folder is checked and
    /// reused. The sources of a version are not copied here: they stay
    /// sealed in the role's store under their hashes (`Updater::tip`).
    pub fn stage(
        &mut self,
        origin: Origin,
        manifest: &Hash,
        package: &Package,
        objects: &Path,
    ) -> Result<&Version> {
        ensure!(
            hex::encode(manifest) != self.current().manifest,
            "эта версия уже установлена"
        );
        let game = package.game();
        let entrypoint = game
            .entrypoint
            .clone()
            .context("в релизе лаунчера не указан главный EXE")?;
        let version = Version {
            record: Some(origin.record),
            game_id: Some(origin.game_id),
            release_id: origin.release_id,
            parent: package.manifest.parent().map(hex::encode),
            author: origin.author,
            activation_at: origin.activation_at,
            manifest: hex::encode(manifest),
            version: package.manifest.version.clone(),
            entrypoint,
            source: game.source,
            files: package.files().to_vec(),
            signature: None,
        };
        let dir = self.version_dir(&version);
        if verify_tree(&dir, &version.files).is_err() {
            let part = dir.with_extension("part");
            remove_dir(&part)?;
            remove_dir(&dir)?;
            write_files(objects, &package.content, &part)?;
            std::fs::rename(&part, &dir).context("папка новой версии")?;
            verify_tree(&dir, &version.files)?;
        }
        let signature = authenticode(&self.home(&version));
        self.layout.staged = Some(Version {
            signature: Some(signature),
            ..version
        });
        self.save()?;
        self.prune();
        Ok(self.layout.staged.as_ref().expect("just staged"))
    }

    /// The files of a version folder are the verified ones.
    pub fn verify(&self, version: &Version) -> Result<()> {
        verify_tree(&self.version_dir(version), &version.files)
    }

    /// Makes `next` (the staged or the previous version) the running one at
    /// the next start: the running EXE moves into its version folder, the
    /// EXE of `next` to the top. The other version stays as the previous.
    fn switch(&mut self, next: Version, start: Start) -> Result<()> {
        let current = self.current();
        ensure!(next.key() != current.key(), "эта версия уже запущена");
        let (top, home, new) = (self.top(), self.home(&current), self.home(&next));
        ensure!(new.is_file(), "нет EXE версии «{}»", next.label());
        ensure!(
            !home.exists(),
            "в папке версии «{}» уже лежит EXE: переключение остановлено",
            current.label()
        );
        std::fs::create_dir_all(home.parent().context("папка версии")?)?;
        rename_retry(&top, &home).context("переместить запущенный EXE в папку его версии")?;
        if let Err(error) = rename_retry(&new, &top) {
            let _ = rename_retry(&home, &top);
            return Err(error).context("поставить EXE новой версии");
        }
        let before = self.layout.clone();
        if self
            .layout
            .staged
            .as_ref()
            .is_some_and(|s| s.key() == next.key())
        {
            self.layout.staged = None;
        }
        self.layout.previous = Some(current);
        self.layout.current = Some(next);
        self.layout.trial = match start {
            Start::Trial => Some(Trial::default()),
            Start::Kept => None,
        };
        if let Err(error) = self.save() {
            let _ = std::fs::rename(&top, &new);
            let _ = std::fs::rename(&home, &top);
            self.layout = before;
            return Err(error);
        }
        self.prune();
        Ok(())
    }

    /// «Перезапустить»: the staged version becomes the running one, on
    /// trial.
    pub fn switch_to_staged(&mut self) -> Result<()> {
        let staged = self
            .layout
            .staged
            .clone()
            .context("новая версия не готова")?;
        self.verify(&staged)?;
        self.switch(staged, Start::Trial)
    }

    /// «Вернуть прежнюю версию»: the previous version runs again, the
    /// current one stays as the previous.
    pub fn rollback(&mut self) -> Result<()> {
        let previous = self.layout.previous.clone().context("прежней версии нет")?;
        self.switch(previous, Start::Kept)
    }

    /// Version folders other than the current, previous and staged ones go.
    fn prune(&self) {
        let keep: Vec<String> = [
            Some(self.current()),
            self.layout.previous.clone(),
            self.layout.staged.clone(),
        ]
        .into_iter()
        .flatten()
        .map(|v| v.key())
        .collect();
        let Ok(entries) = std::fs::read_dir(self.dir.join(VERSIONS)) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !keep.contains(&name) {
                let _ = remove_dir(&entry.path());
            }
        }
    }
}

fn remove_dir(dir: &Path) -> Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).context("удалить папку версии")
        }
        _ => Ok(()),
    }
}

/// Retries a file rename across brief Windows sharing locks (e.g. right after
/// stopping the sandboxed network role or an antivirus scan on the EXE).
fn rename_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut last = None;
    for attempt in 0..15 {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error)
                if matches!(error.raw_os_error(), Some(32 | 5))
                    || error.kind() == std::io::ErrorKind::PermissionDenied =>
            {
                last = Some(error);
                if attempt < 14 {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            Err(error) => return Err(error),
        }
    }
    Err(last.expect("rename_retry failed"))
}

/// Every file of `files` lies in `dir` with its size and BLAKE3.
fn verify_tree(dir: &Path, files: &[PackageFile]) -> Result<()> {
    ensure!(!files.is_empty(), "у версии нет файлов");
    for file in files {
        let path = join(dir, &file.path);
        let mut input =
            std::fs::File::open(&path).with_context(|| format!("нет файла {}", file.path))?;
        ensure!(
            input.metadata()?.len() == file.size,
            "размер {} изменился",
            file.path
        );
        let mut digest = blake3::Hasher::new();
        std::io::copy(&mut input, &mut digest)?;
        ensure!(
            digest.finalize().as_bytes() == &file.blake3,
            "файл {} изменился",
            file.path
        );
    }
    Ok(())
}

/// The install folder this launcher runs from, if it does:
/// `C:\Program Files\DODGED` or `%LOCALAPPDATA%\Programs\DODGED`.
pub(super) fn managed_install() -> Option<InstallPlace> {
    let exe = std::env::current_exe().ok()?;
    if let Some(pf) = std::env::var_os("ProgramFiles").map(PathBuf::from) {
        if let Some(place) = managed_in_root(&exe, &pf.join("DODGED")) {
            return Some(place);
        }
    }
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    managed_in(&exe, &local)
}

/// `exe` lies right in `root`: that folder and the EXE's file name.
fn managed_in_root(exe: &Path, root: &Path) -> Option<InstallPlace> {
    let dir = exe.parent()?.canonicalize().ok()?;
    let wanted = root.canonicalize().ok()?;
    let exe = exe.file_name()?.to_str()?.to_owned();
    (dir == wanted).then_some(InstallPlace { dir, exe })
}

/// `exe` lies right in `<local>\Programs\DODGED`: that folder and the
/// EXE's file name.
pub(super) fn managed_in(exe: &Path, local: &Path) -> Option<InstallPlace> {
    managed_in_root(exe, &local.join("Programs").join("DODGED"))
}

/// The EXE of this process when it is the one at the top of the per-user
/// install folder ([`managed_install`]): the copy that registers the scheme
/// of links for its user.
pub fn installed_exe() -> Option<PathBuf> {
    managed_install()?;
    std::env::current_exe().ok()
}

/// Starts the EXE at the top; it waits until this process has exited.
pub(super) fn relaunch(top: &Path) -> Result<()> {
    let _spawning = dodged_roles::spawn_lock();
    std::process::Command::new(top)
        .arg(format!(
            "{}{}",
            crate::links::AFTER_UPDATE_ARG,
            std::process::id()
        ))
        .current_dir(top.parent().context("папка лаунчера")?)
        .spawn()
        .context("запустить новую версию лаунчера")?;
    Ok(())
}

/// Called in `main` before Tauri, with what the one reader of the command
/// line (`links.rs`) found there:
/// - `after_update`: a launcher started by «Перезапустить» waits (up to
///   30 s) until the old process is gone, so that it does not hand itself
///   over to the old one as a second instance;
/// - `rollback` (`--rollback` given by hand to the previous EXE in its
///   version folder) switches the versions back and starts the one at the
///   top;
/// - a version on trial counts its start; after two starts that did not
///   open the window the previous version comes back. Only the first process
///   of the install counts ([`first_instance`]);
/// - `replace` (a newer copy asks this install to make way, `setup.rs`)
///   is only a message to the launcher that runs: with none running there
///   is nothing to open and nothing is counted.
///
/// True — this process must exit.
pub fn before_tauri(after_update: Option<u32>, rollback: bool, replace: bool) -> bool {
    if replace {
        return managed_install().map_or(true, |place| first_instance(&place.dir.join(&place.exe)));
    }
    if let Some(pid) = after_update {
        wait_for_exit(pid, Duration::from_secs(30));
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    if let Some(pf) = std::env::var_os("ProgramFiles").map(PathBuf::from) {
        if let Ok(Some(top)) = early_in_root(&exe, &pf.join("DODGED"), rollback, first_instance) {
            return relaunch(&top).is_ok();
        }
    }
    let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else {
        return false;
    };
    match early(&exe, &local, rollback, first_instance) {
        Ok(Some(top)) => relaunch(&top).is_ok(),
        _ => false,
    }
}

/// The name of the mutex the first process of the install at `top` (its top
/// EXE) holds while it lives.
pub(super) fn instance_mutex_name(top: &Path) -> String {
    let path = top.to_string_lossy().to_lowercase();
    format!(
        r"Local\DODGED-instance-{}",
        blake3::hash(path.as_bytes()).to_hex()
    )
}

/// Only the first process of an install counts as a start of its version on
/// trial: a second one (a `dodged://` link, a shortcut click) hands itself
/// over to the first and says nothing about whether the version opens its
/// window. The first process creates a named mutex of its own — no internals
/// of the single-instance plugin — and holds it until it exits; true — this
/// process created it. A crashed first process leaves no mutex, so the next
/// start counts. A mutex that cannot be created at all counts as a start:
/// the way back from a broken version is kept.
pub(super) fn first_instance(top: &Path) -> bool {
    use windows_sys::Win32::Foundation::{
        GetLastError, SetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS,
    };
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let name: Vec<u16> = instance_mutex_name(top)
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // SAFETY: a NUL-terminated name. The handle is never closed: the
    // mutex lives exactly as long as this process.
    let error = unsafe {
        SetLastError(0);
        CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        GetLastError()
    };
    error != ERROR_ALREADY_EXISTS && error != ERROR_ACCESS_DENIED
}

/// [`before_tauri`] for `exe` under `<local>\Programs\DODGED`: the EXE to
/// start instead of this one, if any. `first` ([`first_instance`]) says
/// whether this process is the first one of the install, by its top EXE.
pub(super) fn early(
    exe: &Path,
    local: &Path,
    rollback: bool,
    first: impl FnOnce(&Path) -> bool,
) -> Result<Option<PathBuf>> {
    early_in_root(exe, &local.join("Programs").join("DODGED"), rollback, first)
}

fn early_in_root(
    exe: &Path,
    root: &Path,
    rollback: bool,
    first: impl FnOnce(&Path) -> bool,
) -> Result<Option<PathBuf>> {
    let root = root.canonicalize()?;
    let here = exe.canonicalize()?;
    if !here.starts_with(&root) {
        return Ok(None);
    }
    let layout = read_layout(&root);
    let top = match (&layout.exe, here.parent() == Some(root.as_path())) {
        (_, true) => here
            .file_name()
            .context("имя EXE")?
            .to_string_lossy()
            .into_owned(),
        (Some(top), false) => top.clone(),
        (None, false) => return Ok(None),
    };
    let mut install = Install::open(&root, &top)?;
    install.recover()?;
    if rollback {
        // The previous EXE asked: it was not the one at the top.
        if here.parent() != Some(root.as_path()) && install.previous().is_some() {
            install.rollback()?;
            return Ok(Some(install.top()));
        }
        return Ok(None);
    }
    // A second instance neither counts a start nor switches back.
    if here.parent() == Some(root.as_path()) && first(&install.top()) && install.trial_start()? {
        return Ok(Some(install.top()));
    }
    Ok(None)
}

pub(super) fn wait_for_exit(pid: u32, limit: Duration) {
    // SAFETY: a handle opened here, waited on and closed.
    unsafe {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
        };
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !process.is_null() {
            WaitForSingleObject(process, limit.as_millis() as u32);
            CloseHandle(process);
        }
    }
}
