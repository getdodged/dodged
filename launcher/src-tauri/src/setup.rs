//! The one file installs itself (policy §9). `dodged.exe` started from
//! anywhere but `%LOCALAPPDATA%\Programs\DODGED` puts itself there, writes
//! what a program of Windows has, starts the installed copy with its own
//! arguments and exits. No pages, no questions: a small window with a line
//! and a bar.
//!
//! - [`decide`] is the whole rule, pure: a start from the install folder is
//!   an ordinary start; an empty folder is installed into; the same file is
//!   only repaired around; a newer copy, and one of the same version the
//!   updater has put there, are started as they are; an older one is
//!   replaced (a running one is asked to make way first); a file that is
//!   not a launcher at all is replaced.
//! - What is written: the EXE (a file beside, checked by BLAKE3, renamed
//!   over), the entry of the installed programs, the shortcuts of the Start
//!   menu and of the desktop, the scheme of links. Another file put there
//!   is a new install: the versions of the updater (`launcher.json`,
//!   `versions\`) go with the file they described. The start with Windows
//!   is the business of the installed copy (`autostart`), by its own rules.
//! - Nothing comes from the network: the version installed is the one in
//!   the file. A newer one is offered by the page «Лаунчер», by its rule.
//! - `--uninstall` takes all of it back and leaves the data folder.
//! - A development build, `--portable` and the variable `DODGED_PORTABLE`
//!   install nothing.

use std::path::{Path, PathBuf};

const EXE: &str = "dodged.exe";
/// The layout of the per-user install folder; `core::updater` writes it.
pub(crate) const LAYOUT: &str = "launcher.json";
/// The folders of the versions the updater keeps beside the EXE.
pub(crate) const VERSIONS: &str = "versions";
const SHORTCUT: &str = "DODGED.lnk";
/// A copy started with this variable set runs where it lies.
const PORTABLE_VAR: &str = "DODGED_PORTABLE";
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\DODGED";

const INSTALLING: &str = "Установка…";
const STARTING: &str = "Запуск…";
const ASK_REMOVE: &str = "Удалить DODGED? Игры и аккаунт останутся в папке данных.";
const ASK_CLOSE: &str = "DODGED сейчас запущен. Закройте его значком в трее и нажмите «ОК».";
const CLOSING: &str = "Закрываем прежнюю версию…";
const ASK_REPLACE: &str = "Запущена прежняя версия DODGED. Закройте её значком в трее («Завершить DODGED») и нажмите «ОК», чтобы обновить. «Отмена» — открыть прежнюю версию.";
/// The first version whose running launcher makes way by itself
/// (`--replace`); an older one is closed by the player.
const MAKES_WAY: Version = [0, 1, 21, 0];
const REMOVED: &str = "DODGED удалён. Игры и аккаунт остались в папке данных.";

/// The four numbers of a file version.
pub type Version = [u16; 4];

/// `0.1.16` → `[0, 1, 16, 0]`: up to four numbers with dots.
pub fn parse_version(text: &str) -> Option<Version> {
    let mut version = [0u16; 4];
    let mut parts = text.split('.');
    for slot in &mut version {
        match parts.next() {
            Some(part) => *slot = part.parse().ok()?,
            None => break,
        }
    }
    parts.next().is_none().then_some(version)
}

/// `[0, 1, 22, 0]` → `0.1.22`: the fourth number only when it is not 0.
pub fn version_text(version: Version) -> String {
    let [a, b, c, d] = version;
    match d {
        0 => format!("{a}.{b}.{c}"),
        d => format!("{a}.{b}.{c}.{d}"),
    }
}

/// The version in the resources of the file `path`.
pub fn file_version(path: &Path) -> Option<Version> {
    system::read_version(path)
}

fn own_version() -> Version {
    parse_version(env!("CARGO_PKG_VERSION")).unwrap_or_default()
}

/// The file that already lies in the install folder.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Found {
    /// The bytes of this very file.
    pub same: bool,
    /// The version in its resources; none — empty, cut or not a launcher.
    pub version: Option<Version>,
    /// A process runs from the install folder.
    pub running: bool,
    /// The updater has put a version there: `launcher.json` names it. It
    /// stays before a file of the same version.
    pub updated: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    /// The ordinary start of this very process.
    Start,
    /// Put the file (the same one is not written again), write what is
    /// around it, start the installed copy.
    Install,
    /// Leave everything as it is and start the installed copy.
    Run,
    /// An older copy runs from the install folder: ask it to make way, then
    /// install.
    Replace,
}

/// `inside` — this EXE lies in the install folder; `found` — the file
/// there; `own` — the version of this EXE.
pub fn decide(inside: bool, found: Option<Found>, own: Version) -> Action {
    let Some(found) = found else {
        return if inside { Action::Start } else { Action::Install };
    };
    match found.version {
        _ if inside => Action::Start,
        _ if found.same => Action::Install,
        // An older running copy makes way; any other running launcher is
        // shown by its single instance.
        Some(version) if found.running && version < own => Action::Replace,
        _ if found.running => Action::Run,
        // Damaged: replaced whatever its version was.
        None => Action::Install,
        // A newer file stays; of the same version, the one the updater put
        // there stays. An older one is replaced: the player started a newer
        // file, as any program (policy §2).
        Some(version) if version > own || (version == own && found.updated) => Action::Run,
        Some(_) => Action::Install,
    }
}

/// `path` lies in the folder `dir`, at any depth; the case of letters does
/// not matter.
pub fn under(path: &str, dir: &str) -> bool {
    let (path, dir) = (path.to_lowercase(), dir.to_lowercase());
    path.strip_prefix(dir.trim_end_matches('\\'))
        .is_some_and(|rest| rest.starts_with('\\'))
}

fn inside(exe: &Path, dir: &Path) -> bool {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
    under(&real(exe).to_string_lossy(), &real(dir).to_string_lossy())
}

/// A value of the registry names a file of the folder `dir`.
fn names(value: &str, dir: &Path) -> bool {
    let dir = format!("{}\\", dir.display()).to_lowercase();
    value.to_lowercase().contains(&dir)
}

/// A value of the entry of the installed programs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Value {
    Text(String),
    Number(u32),
}

/// The entry of the installed programs for the EXE `exe` of `bytes` bytes.
pub fn entry(exe: &Path, version: &str, bytes: u64) -> Vec<(&'static str, Value)> {
    let text = |text: String| Value::Text(text);
    let folder = exe.parent().unwrap_or(exe);
    vec![
        ("DisplayName", text("DODGED".to_owned())),
        ("DisplayVersion", text(version.to_owned())),
        ("Publisher", text("DODGED".to_owned())),
        ("DisplayIcon", text(exe.display().to_string())),
        ("InstallLocation", text(folder.display().to_string())),
        (
            "UninstallString",
            text(format!("\"{}\" --uninstall", exe.display())),
        ),
        ("NoModify", Value::Number(1)),
        ("NoRepair", Value::Number(1)),
        (
            "EstimatedSize",
            Value::Number(u32::try_from(bytes.div_ceil(1024)).unwrap_or(u32::MAX)),
        ),
    ]
}

/// The one phrase of an install that did not work.
pub fn failure(error: &std::io::Error) -> &'static str {
    // ERROR_HANDLE_DISK_FULL, ERROR_DISK_FULL.
    if matches!(error.raw_os_error(), Some(39 | 112)) {
        "Не хватило места на диске: DODGED не установлен и откроется из этой папки."
    } else if error.kind() == std::io::ErrorKind::PermissionDenied {
        "Нет прав на запись в папку установки: DODGED не установлен и откроется из этой папки."
    } else {
        "Не удалось установить DODGED: он откроется из этой папки."
    }
}

fn hash_file(path: &Path) -> std::io::Result<blake3::Hash> {
    let mut hasher = blake3::Hasher::new();
    std::io::copy(&mut std::fs::File::open(path)?, &mut hasher)?;
    Ok(hasher.finalize())
}

/// A regular file with exactly these bytes.
fn holds(path: &Path, hash: &blake3::Hash) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
        && hash_file(path).is_ok_and(|found| found == *hash)
}

/// A folder of ours: not a link, not a reparse point.
fn plain_dir(path: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    let reparse = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    };
    if meta.is_dir() && !reparse {
        Ok(())
    } else {
        Err(std::io::ErrorKind::InvalidInput.into())
    }
}

/// The updater has put a version into the folder `dir`.
fn updated(dir: &Path) -> bool {
    std::fs::read(dir.join(LAYOUT))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .is_some_and(|layout| layout.get("current").is_some_and(|current| !current.is_null()))
}

/// The file in the folder `dir`, if any. `hash` — of this EXE.
fn inspect(
    dir: &Path,
    hash: &blake3::Hash,
    version: impl FnOnce(&Path) -> Option<Version>,
    running: impl FnOnce(&Path) -> bool,
) -> Option<Found> {
    let path = dir.join(EXE);
    std::fs::symlink_metadata(&path).ok()?;
    Some(Found {
        same: holds(&path, hash),
        version: version(&path),
        running: running(dir),
        updated: updated(dir),
    })
}

/// Puts `source` (its BLAKE3 is `hash`) into `dir` as `dodged.exe`: a file
/// beside, read back and compared, renamed over. A file with these bytes
/// is not written again. `progress` gets 0..=100.
fn put(
    source: &Path,
    hash: &blake3::Hash,
    dir: &Path,
    mut progress: impl FnMut(u32),
) -> std::io::Result<PathBuf> {
    use std::io::{Read, Write};
    std::fs::create_dir_all(dir)?;
    plain_dir(dir)?;
    let target = dir.join(EXE);
    if holds(&target, hash) {
        progress(100);
        return Ok(target);
    }
    // What an interrupted install left.
    for entry in std::fs::read_dir(dir)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&format!("{EXE}.")) && name.ends_with(".part") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let part = dir.join(format!("{EXE}.{}.part", std::process::id()));
    let mut copy = || -> std::io::Result<()> {
        let mut input = std::fs::File::open(source)?;
        let total = input.metadata()?.len().max(1);
        let mut output = std::fs::File::create(&part)?;
        let mut buffer = vec![0u8; 1024 * 1024];
        let mut written = 0u64;
        loop {
            let n = input.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            output.write_all(&buffer[..n])?;
            written += n as u64;
            progress((written * 90 / total).min(90) as u32);
        }
        output.sync_all()?;
        drop(output);
        if hash_file(&part)? != *hash {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        // A launcher that has just exited may hold its file a moment more
        // (the system, an antivirus): the rename is tried for two seconds.
        let mut renamed = std::fs::rename(&part, &target);
        for _ in 0..10 {
            if renamed.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            renamed = std::fs::rename(&part, &target);
        }
        renamed
    };
    let result = copy();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result?;
    progress(100);
    Ok(target)
}

/// Another file has been put at the top of `dir`: the versions of the
/// updater described the one it replaced, and they go. The journal of
/// installs lives in the data folder and stays.
fn forget_updates(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(LAYOUT));
    let versions = dir.join(VERSIONS);
    if plain_dir(&versions).is_ok() {
        let _ = std::fs::remove_dir_all(&versions);
    }
}

/// Entries of the install folder that belong to the launcher program itself
/// (never user data such as `wallet/`, `library/`, `saves/`, `state/`).
fn is_program_entry(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == EXE
        || lower == LAYOUT
        || lower == VERSIONS
        || (lower.starts_with(&format!("{EXE}.")) && lower.ends_with(".part"))
}

/// Removes only the launcher program entries in `dir` (`dodged.exe`, `.part`,
/// `launcher.json`, `versions/`), all but `keep` (the running EXE cannot be
/// deleted), and removes `dir` itself only when nothing is left — so user data
/// living beside `dodged.exe` in `C:\Program Files\DODGED` is never deleted.
fn clear(dir: &Path, keep: Option<&Path>) {
    if plain_dir(dir).is_err() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_program_entry(&name) {
            continue;
        }
        if keep.is_some_and(|keep| keep.file_name() == path.file_name()) {
            continue;
        }
        let folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
        let _ = if folder {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
    }
    let _ = std::fs::remove_dir(dir);
}

/// One-time atomic migration of `%LOCALAPPDATA%\DODGED` data into
/// `C:\Program Files\DODGED` when the managed root has moved to Program Files
/// and Program Files holds no state or wallet yet. Runs before any store or
/// log opens; errors are logged to stderr and leave the legacy folder intact.
pub fn migrate_legacy_data() {
    if cfg!(debug_assertions) || portable() {
        return;
    }
    let (Ok(target), Ok(legacy)) = (
        dodged_ipc::managed_data_root(),
        dodged_ipc::legacy_data_root(),
    ) else {
        return;
    };
    if dodged_core::libraries::same_folder(&legacy, &target) {
        return;
    }
    if let Err(error) = migrate_legacy_data_between(&legacy, &target) {
        eprintln!("setup: migration to {} skipped: {error}", target.display());
    }
}

const USER_DATA_DIRS: &[&str] = &[
    "wallet",
    "state",
    "saves",
    "publish",
    "library",
    "cache",
    "local-games",
];

const REGENERABLE_CACHE_DIRS: &[&str] = &["webview", "runtime", "licenses", "temp"];

fn dir_has_entries(path: &Path) -> bool {
    std::fs::read_dir(path)
        .ok()
        .and_then(|mut it| it.next())
        .is_some()
}

/// Replaces a leading `old_prefix` (case-insensitive on Windows, with or
/// without `\\?\`) in `value` with `new_prefix`.
fn rewrite_path_prefix(value: &str, old_prefix: &Path, new_prefix: &Path) -> Option<String> {
    fn strip_verbatim(s: &str) -> &str {
        s.strip_prefix(r"\\?\").unwrap_or(s)
    }
    let has_verbatim = value.starts_with(r"\\?\");
    let raw = strip_verbatim(value);
    let old_raw = old_prefix.to_string_lossy();
    let old_clean = strip_verbatim(&old_raw).trim_end_matches(['\\', '/']);
    let new_raw = new_prefix.to_string_lossy();
    let new_clean = strip_verbatim(&new_raw).trim_end_matches(['\\', '/']);
    let raw_lower = raw.to_ascii_lowercase();
    let old_lower = old_clean.to_ascii_lowercase();
    if raw_lower == old_lower {
        return Some(if has_verbatim {
            format!(r"\\?\{new_clean}")
        } else {
            new_clean.to_owned()
        });
    }
    let rest = raw
        .get(old_clean.len()..)
        .filter(|rest| {
            raw_lower.starts_with(&old_lower)
                && (rest.starts_with('\\') || rest.starts_with('/'))
        })?;
    Some(if has_verbatim {
        format!(r"\\?\{new_clean}{rest}")
    } else {
        format!("{new_clean}{rest}")
    })
}

fn rewrite_migrated_references(legacy: &Path, target: &Path) {
    let old_lib = legacy.join("library");
    let new_lib = target.join("library");

    // 1. Update `folders` in `state/network-installs.json`.
    let journal = target.join("state").join("network-installs.json");
    if let Ok(bytes) = std::fs::read(&journal) {
        if let Ok(mut doc) = serde_json::from_slice::<serde_json::Value>(&bytes) {
            let mut changed = false;
            if let Some(folders) = doc.get_mut("folders").and_then(|v| v.as_object_mut()) {
                for value in folders.values_mut() {
                    if let Some(rewritten) = value
                        .as_str()
                        .and_then(|s| rewrite_path_prefix(s, &old_lib, &new_lib))
                    {
                        *value = serde_json::Value::String(rewritten);
                        changed = true;
                    }
                }
            }
            if changed {
                let _ = dodged_core::atomic_json(&journal, &doc);
            }
        }
    }

    // 2. Clean redundant default library entries in `state/preferences.json`.
    let prefs = target.join("state").join("preferences.json");
    if let Ok(bytes) = std::fs::read(&prefs) {
        if let Ok(mut doc) = serde_json::from_slice::<serde_json::Value>(&bytes) {
            let mut changed = false;
            if let Some(libs) = doc.get_mut("libraries").and_then(|v| v.as_array_mut()) {
                let before = libs.len();
                libs.retain(|entry| {
                    let Some(text) = entry.as_str() else {
                        return true;
                    };
                    let path = Path::new(text);
                    !dodged_core::libraries::same_folder(path, &old_lib)
                        && !dodged_core::libraries::same_folder(path, &new_lib)
                });
                if libs.len() != before {
                    changed = true;
                }
            }
            if let Some(chosen) = doc.get("installLibrary").and_then(|v| v.as_str()) {
                let path = Path::new(chosen);
                if dodged_core::libraries::same_folder(path, &old_lib)
                    || dodged_core::libraries::same_folder(path, &new_lib)
                {
                    if let Some(obj) = doc.as_object_mut() {
                        obj.remove("installLibrary");
                        changed = true;
                    }
                }
            }
            if changed {
                let _ = dodged_core::atomic_json(&prefs, &doc);
            }
        }
    }

    // 3. Rewrite `base` in any compacted `library/packs/*.slices` maps.
    let packs = new_lib.join("packs");
    if let Ok(entries) = std::fs::read_dir(&packs) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("slices") {
                continue;
            }
            if let Ok(bytes) = std::fs::read(&path) {
                if let Ok(mut doc) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    if let Some(rewritten) = doc
                        .get("base")
                        .and_then(|v| v.as_str())
                        .and_then(|s| rewrite_path_prefix(s, &old_lib, &new_lib))
                    {
                        doc["base"] = serde_json::Value::String(rewritten);
                        let _ = dodged_core::atomic_json(&path, &doc);
                    }
                }
            }
        }
    }
}

/// Moves user data subdirectories from `legacy` into `target` atomically
/// (same-volume rename with rollback on error), rewrites embedded library
/// paths, locks private folders with protected DACLs, and cleans empty caches.
fn migrate_legacy_data_between(legacy: &Path, target: &Path) -> std::io::Result<bool> {
    if plain_dir(legacy).is_err() || plain_dir(target).is_err() {
        return Ok(false);
    }
    if dodged_core::libraries::same_folder(legacy, target) {
        return Ok(false);
    }
    // Never overwrite an already-initialized target root.
    if dir_has_entries(&target.join("wallet")) || dir_has_entries(&target.join("state")) {
        return Ok(false);
    }
    let has_legacy_data = USER_DATA_DIRS
        .iter()
        .any(|name| dir_has_entries(&legacy.join(name)));
    if !has_legacy_data {
        return Ok(false);
    }

    let mut moved: Vec<(&str, bool)> = Vec::new();
    let move_all = (|| -> std::io::Result<()> {
        for &name in USER_DATA_DIRS {
            let src = legacy.join(name);
            if !src.exists() {
                continue;
            }
            plain_dir(&src)?;
            if !dir_has_entries(&src) {
                continue;
            }
            let dst = target.join(name);
            let mut removed_placeholder = false;
            if dst.exists() {
                plain_dir(&dst)?;
                if dir_has_entries(&dst) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        format!("target subfolder already populated: {name}"),
                    ));
                }
                std::fs::remove_dir(&dst)?;
                removed_placeholder = true;
            }
            std::fs::rename(&src, &dst)?;
            moved.push((name, removed_placeholder));
        }
        Ok(())
    })();

    if let Err(error) = move_all {
        for (name, had_placeholder) in moved.into_iter().rev() {
            let _ = std::fs::rename(target.join(name), legacy.join(name));
            if had_placeholder {
                let _ = std::fs::create_dir(target.join(name));
            }
        }
        return Err(error);
    }

    rewrite_migrated_references(legacy, target);
    for name in dodged_core::PRIVATE_SUBDIRS {
        let dir = target.join(name);
        if dir.is_dir() {
            let _ = dodged_core::protect_private_dir(&dir);
        }
    }
    for name in REGENERABLE_CACHE_DIRS {
        let dir = legacy.join(name);
        if plain_dir(&dir).is_ok() {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
    for name in USER_DATA_DIRS {
        let dir = legacy.join(name);
        if plain_dir(&dir).is_ok() {
            let _ = std::fs::remove_dir(&dir);
        }
    }
    let _ = std::fs::remove_dir(legacy);
    Ok(true)
}

/// This copy runs where it lies: `--portable` (kept in the variable from
/// then on) or the variable itself.
pub fn portable() -> bool {
    std::env::var_os(PORTABLE_VAR).is_some_and(|value| !value.is_empty())
}

/// The installed copy `exe` at its start: the entry of the installed
/// programs names its version, also after the updater changed the EXE.
pub fn refresh_entry(exe: &Path) {
    system::entry_of(UNINSTALL_KEY, exe);
}

/// Called first in `main`, after the network role has taken its own way.
/// True — this process has done its work (installed and started the
/// installed copy, or removed it) and must exit. `run` names the value of
/// this launcher's start with Windows, which the removal takes back.
pub fn before_start(uninstall: bool, portable_flag: bool, run: &'static str) -> bool {
    if portable_flag {
        std::env::set_var(PORTABLE_VAR, "1");
    }
    if cfg!(debug_assertions) || portable() {
        return false;
    }
    system::before_start(uninstall, run)
}

/// Elevated one-shot helper invoked via UAC (`--prepare-program-files=<SID>`):
/// creates `C:\Program Files\DODGED` and `C:\Program Files\DODGED\library`
/// (refusing any symlink/junction) and grants inheritable Modify access to the
/// installing user's SID so the launcher and games run without elevation.
pub fn prepare_program_files(sid: &str) -> std::io::Result<()> {
    system::prepare_program_files(sid)
}

mod system {
    use super::*;
    use crate::registry::wide;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDOK, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK,
        MB_OKCANCEL, MB_SETFOREGROUND, MB_YESNO,
    };

    fn wide_path(path: &Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    /// A native message; the answer of its buttons.
    fn message(text: &str, kind: u32) -> i32 {
        // SAFETY: NUL-terminated strings that live through the call.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                wide(text).as_ptr(),
                wide("DODGED").as_ptr(),
                kind | MB_SETFOREGROUND,
            )
        }
    }

    /// The version in the resources of the file `path`.
    pub fn read_version(path: &Path) -> Option<Version> {
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
        };
        let name = wide_path(path);
        // SAFETY: a NUL-terminated path; a buffer of the size the system
        // asked for; the block it points into lives until the end.
        unsafe {
            let size = GetFileVersionInfoSizeW(name.as_ptr(), std::ptr::null_mut());
            if size == 0 {
                return None;
            }
            let mut block = vec![0u8; size as usize];
            if GetFileVersionInfoW(name.as_ptr(), 0, size, block.as_mut_ptr().cast()) == 0 {
                return None;
            }
            let (mut info, mut length) = (std::ptr::null_mut(), 0u32);
            let found = VerQueryValueW(
                block.as_ptr().cast(),
                wide("\\").as_ptr(),
                &mut info,
                &mut length,
            );
            if found == 0 || (length as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>() {
                return None;
            }
            let info = std::ptr::read_unaligned(info.cast::<VS_FIXEDFILEINFO>());
            (info.dwSignature == 0xFEEF04BD).then_some([
                (info.dwFileVersionMS >> 16) as u16,
                info.dwFileVersionMS as u16,
                (info.dwFileVersionLS >> 16) as u16,
                info.dwFileVersionLS as u16,
            ])
        }
    }

    /// A process other than `skip` runs from a file of the folder `dir`.
    pub fn running_from(dir: &Path, skip: Option<u32>) -> bool {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        let dir = dir.to_string_lossy();
        let mut found = false;
        // SAFETY: the snapshot and every process handle are opened here and
        // closed here; the buffers live through their calls.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return false;
            }
            let mut process: PROCESSENTRY32W = std::mem::zeroed();
            process.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snapshot, &mut process);
            while more != 0 && !found {
                if Some(process.th32ProcessID) != skip {
                    let handle =
                        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process.th32ProcessID);
                    if !handle.is_null() {
                        let mut name = [0u16; 1024];
                        let mut length = name.len() as u32;
                        if QueryFullProcessImageNameW(handle, 0, name.as_mut_ptr(), &mut length)
                            != 0
                        {
                            let name = String::from_utf16_lossy(&name[..length as usize]);
                            found = under(&name, &dir);
                        }
                        CloseHandle(handle);
                    }
                }
                more = Process32NextW(snapshot, &mut process);
            }
            CloseHandle(snapshot);
        }
        found
    }

    /// The shortcut `link` to the EXE `target`, written anew.
    pub fn shortcut(link: &Path, target: &Path) -> anyhow::Result<()> {
        use windows::core::{Interface, HSTRING};
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED,
        };
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
        let (link, target) = (link.to_owned(), target.to_owned());
        // A thread of its own: the apartment of the main thread is Tauri's.
        std::thread::spawn(move || -> anyhow::Result<()> {
            // SAFETY: COM is opened and closed on this thread; the strings
            // live through their calls.
            unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
                struct Apartment;
                impl Drop for Apartment {
                    fn drop(&mut self) {
                        unsafe { CoUninitialize() };
                    }
                }
                let _apartment = Apartment;
                let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                shell.SetPath(&HSTRING::from(target.as_os_str()))?;
                if let Some(folder) = target.parent() {
                    shell.SetWorkingDirectory(&HSTRING::from(folder.as_os_str()))?;
                }
                shell.SetIconLocation(&HSTRING::from(target.as_os_str()), 0)?;
                shell
                    .cast::<IPersistFile>()?
                    .Save(&HSTRING::from(link.as_os_str()), true)?;
            }
            Ok(())
        })
        .join()
        .map_err(|_| anyhow::anyhow!("ярлык"))?
    }

    /// The folders of the shortcuts of this user: the Start menu, the desktop.
    fn shortcut_folders() -> Vec<PathBuf> {
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::Win32::UI::Shell::{
            FOLDERID_Desktop, FOLDERID_Programs, SHGetKnownFolderPath, KF_FLAG_DEFAULT,
        };
        let mut folders = Vec::new();
        for id in [&FOLDERID_Programs, &FOLDERID_Desktop] {
            // SAFETY: the string of the system is read and freed here.
            unsafe {
                if let Ok(path) = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) {
                    if let Ok(text) = path.to_string() {
                        folders.push(PathBuf::from(text));
                    }
                    CoTaskMemFree(Some(path.0.cast()));
                }
            }
        }
        folders
    }

    /// Writes the values of the entry that differ; how many were written.
    pub fn write_entry(key: &str, values: &[(&str, Value)]) -> std::io::Result<usize> {
        let mut written = 0;
        for (name, value) in values {
            match value {
                Value::Text(text) => {
                    if crate::registry::read(key, name).as_deref() != Some(text.as_str()) {
                        crate::registry::write(key, name, text)?;
                        written += 1;
                    }
                }
                Value::Number(number) => {
                    if crate::registry::read_number(key, name) != Some(*number) {
                        crate::registry::write_number(key, name, *number)?;
                        written += 1;
                    }
                }
            }
        }
        Ok(written)
    }

    /// Where the install writes around the EXE; the tests give their own.
    pub struct Places {
        pub uninstall_key: String,
        pub class_key: String,
        pub shortcuts: Vec<PathBuf>,
    }

    impl Places {
        fn windows() -> Self {
            Self {
                uninstall_key: UNINSTALL_KEY.to_owned(),
                class_key: crate::links::CLASS_KEY.to_owned(),
                shortcuts: shortcut_folders(),
            }
        }
    }

    /// What a program of Windows has around its EXE. Each part by itself:
    /// one that failed does not stop the others or the start.
    pub fn register(places: &Places, target: &Path) {
        entry_of(&places.uninstall_key, target);
        for folder in &places.shortcuts {
            if let Err(error) = shortcut(&folder.join(SHORTCUT), target) {
                eprintln!("setup: {error:#}");
            }
        }
        if let Err(error) = crate::links::register(&places.class_key, Some(target)) {
            eprintln!("setup: {error}");
        }
    }

    /// The entry under `key` for the EXE `target` of this version.
    pub fn entry_of(key: &str, target: &Path) {
        let bytes = std::fs::metadata(target).map_or(0, |meta| meta.len());
        let values = entry(target, env!("CARGO_PKG_VERSION"), bytes);
        if let Err(error) = write_entry(key, &values) {
            eprintln!("setup: {error}");
        }
    }

    /// Takes back what [`register`] wrote for the folder `dir`, and the
    /// start with Windows of its EXE. An entry that names another folder
    /// (a portable copy) is not ours.
    pub fn unregister(places: &Places, run: &dyn crate::autostart::Run, dir: &Path) {
        if run.read().is_some_and(|value| names(&value, dir)) {
            let _ = run.remove();
        }
        let command = format!(r"{}\shell\open\command", places.class_key);
        if crate::registry::read(&command, "").is_some_and(|value| names(&value, dir)) {
            crate::registry::remove_tree(&places.class_key);
        }
        for folder in &places.shortcuts {
            let _ = std::fs::remove_file(folder.join(SHORTCUT));
        }
        crate::registry::remove_tree(&places.uninstall_key);
    }

    /// Removes only the launcher program files (`dodged.exe`, `.part`,
    /// `launcher.json`, `versions\`) in `dir` once the running process has
    /// exited, and removes `dir` itself only when empty — never deleting user
    /// data (`wallet\`, `library\`, `saves\`, `state\`) living in the same
    /// `C:\Program Files\DODGED` directory.
    pub fn remove_after_exit(dir: &Path) -> std::io::Result<()> {
        use std::os::windows::process::CommandExt;
        let system = PathBuf::from(std::env::var_os("SystemRoot").ok_or(std::io::ErrorKind::NotFound)?)
            .join("System32");
        std::process::Command::new(system.join("cmd.exe"))
            .raw_arg(concat!(
                "/d /q /c \"for /l %i in (1,1,20) do (",
                "\"%SystemRoot%\\System32\\ping.exe\" -n 2 127.0.0.1 >nul",
                " & del /f /q \"%DODGED_REMOVE%\\dodged.exe\" \"%DODGED_REMOVE%\\dodged.exe.*.part\" \"%DODGED_REMOVE%\\launcher.json\" 2>nul",
                " & rmdir /s /q \"%DODGED_REMOVE%\\versions\" 2>nul",
                " & rmdir \"%DODGED_REMOVE%\" 2>nul",
                " & if not exist \"%DODGED_REMOVE%\\dodged.exe\" exit)\""
            ))
            .env("DODGED_REMOVE", dir)
            .current_dir(&system)
            // CREATE_NO_WINDOW
            .creation_flags(0x08000000)
            .spawn()
            .map(|_| ())
    }

    fn per_user_dir() -> Option<PathBuf> {
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
        Some(local.join("Programs").join("DODGED"))
    }

    fn program_files_dir() -> Option<PathBuf> {
        let pf = PathBuf::from(std::env::var_os("ProgramFiles")?);
        Some(pf.join("DODGED"))
    }

    fn dir_writable(dir: &Path) -> bool {
        if !dir.is_dir() {
            return false;
        }
        let probe = dir.join(format!(".dodged-write-probe-{}", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
        {
            Ok(_) => {
                let _ = std::fs::remove_file(&probe);
                true
            }
            Err(_) => false,
        }
    }

    fn current_user_sid() -> Option<String> {
        use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
        use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
        use windows_sys::Win32::Security::{
            GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER,
        };
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        // SAFETY: queries the current process token user SID and frees the
        // system-allocated string buffer before returning.
        unsafe {
            let mut token = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return None;
            }
            let mut needed = 0u32;
            GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
            if needed == 0 {
                CloseHandle(token);
                return None;
            }
            let mut buf = vec![0u8; needed as usize];
            let ok = GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr().cast(),
                needed,
                &mut needed,
            );
            CloseHandle(token);
            if ok == 0 {
                return None;
            }
            let user = &*(buf.as_ptr().cast::<TOKEN_USER>());
            let mut wide_sid: *mut u16 = std::ptr::null_mut();
            if ConvertSidToStringSidW(user.User.Sid, &mut wide_sid) == 0 || wide_sid.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *wide_sid.add(len) != 0 {
                len += 1;
            }
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(wide_sid, len));
            LocalFree(wide_sid.cast());
            Some(text)
        }
    }

    fn grant_user_modify(dir: &Path, sid_str: &str) -> std::io::Result<()> {
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertStringSidToSidW, GetNamedSecurityInfoW, SetEntriesInAclW,
            SetNamedSecurityInfoW, EXPLICIT_ACCESS_W, GRANT_ACCESS, NO_MULTIPLE_TRUSTEE,
            SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
        };
        use windows_sys::Win32::Security::{
            ACL, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, OBJECT_INHERIT_ACE,
            PSECURITY_DESCRIPTOR, PSID,
        };
        use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
        let mut path_wide = wide_path(dir);
        let sid_wide = wide(sid_str);
        // SAFETY: converts the validated SID string, reads the directory DACL,
        // adds one inheritable FullControl ACE (including WRITE_DAC so the
        // non-elevated launcher can grant AppContainer ACLs on `library/`) for
        // that user SID, writes it back, and frees all system-allocated buffers.
        unsafe {
            let mut psid: PSID = std::ptr::null_mut();
            if ConvertStringSidToSidW(sid_wide.as_ptr(), &mut psid) == 0 || psid.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let mut old_dacl: *mut ACL = std::ptr::null_mut();
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            let code = GetNamedSecurityInfoW(
                path_wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut old_dacl,
                std::ptr::null_mut(),
                &mut sd,
            );
            if code != 0 {
                LocalFree(psid.cast());
                return Err(std::io::Error::from_raw_os_error(code as i32));
            }
            let ea = EXPLICIT_ACCESS_W {
                grfAccessPermissions: FILE_ALL_ACCESS,
                grfAccessMode: GRANT_ACCESS,
                grfInheritance: OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
                Trustee: TRUSTEE_W {
                    pMultipleTrustee: std::ptr::null_mut(),
                    MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                    TrusteeForm: TRUSTEE_IS_SID,
                    TrusteeType: TRUSTEE_IS_USER,
                    ptstrName: psid.cast(),
                },
            };
            let mut new_dacl: *mut ACL = std::ptr::null_mut();
            let code = SetEntriesInAclW(1, &ea, old_dacl, &mut new_dacl);
            if code != 0 {
                LocalFree(sd.cast());
                LocalFree(psid.cast());
                return Err(std::io::Error::from_raw_os_error(code as i32));
            }
            let code = SetNamedSecurityInfoW(
                path_wide.as_mut_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                new_dacl,
                std::ptr::null_mut(),
            );
            LocalFree(new_dacl.cast());
            LocalFree(sd.cast());
            LocalFree(psid.cast());
            if code != 0 {
                return Err(std::io::Error::from_raw_os_error(code as i32));
            }
            Ok(())
        }
    }

    pub fn prepare_program_files(sid: &str) -> std::io::Result<()> {
        let dir = program_files_dir().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "ProgramFiles is not set")
        })?;
        if dir.exists() {
            plain_dir(&dir)?;
        }
        std::fs::create_dir_all(&dir)?;
        plain_dir(&dir)?;
        grant_user_modify(&dir, sid)?;
        for name in dodged_core::PRIVATE_SUBDIRS {
            if *name == "local-games" {
                continue;
            }
            let sub = dir.join(name);
            if sub.exists() {
                plain_dir(&sub)?;
            } else {
                std::fs::create_dir(&sub)?;
            }
            dodged_core::protect_private_dir_for_sid(&sub, sid)
                .map_err(|error| std::io::Error::other(format!("{error:#}")))?;
        }
        Ok(())
    }

    /// Triggers a one-time UAC prompt (`ShellExecuteExW` with `runas`) to run
    /// `--prepare-program-files=<sid>` and waits for it to finish.
    fn elevate_prepare_program_files(exe: &Path, sid: &str) -> bool {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
        use windows_sys::Win32::UI::Shell::{
            ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
        let verb = wide("runas");
        let file = wide_path(exe);
        let params = wide(&format!("{}{sid}", crate::links::PREPARE_PROGRAM_FILES_ARG));
        // SAFETY: `info` points to stack-lived NUL-terminated UTF-16 strings
        // and the returned process handle is waited on and closed here.
        unsafe {
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_NOCLOSEPROCESS;
            info.lpVerb = verb.as_ptr();
            info.lpFile = file.as_ptr();
            info.lpParameters = params.as_ptr();
            info.nShow = SW_HIDE;
            if ShellExecuteExW(&mut info) == 0 {
                return false;
            }
            if info.hProcess.is_null() {
                return false;
            }
            WaitForSingleObject(info.hProcess, 60_000);
            let mut code = 1u32;
            let ok = GetExitCodeProcess(info.hProcess, &mut code) != 0 && code == 0;
            CloseHandle(info.hProcess);
            ok
        }
    }

    fn ensure_program_files_writable(exe: &Path, dir: &Path) -> bool {
        let library = dir.join("library");
        if dir_writable(dir) && (library.is_dir() || std::fs::create_dir_all(&library).is_ok()) {
            return true;
        }
        let Some(sid) = current_user_sid() else {
            return false;
        };
        if !elevate_prepare_program_files(exe, &sid) {
            return false;
        }
        dir_writable(dir)
    }

    fn uninstall(dir: &Path, exe: &Path, run: &'static str) {
        if message(ASK_REMOVE, MB_YESNO | MB_ICONQUESTION) != IDYES {
            return;
        }
        while running_from(dir, Some(std::process::id())) {
            if message(ASK_CLOSE, MB_OKCANCEL | MB_ICONWARNING) != IDOK {
                return;
            }
        }
        unregister(&Places::windows(), &crate::autostart::Registry::windows(run), dir);
        let own = inside(exe, dir);
        clear(dir, own.then_some(exe));
        message(REMOVED, MB_OK | MB_ICONINFORMATION);
        if own && plain_dir(dir).is_ok() {
            let _ = remove_after_exit(dir);
        }
    }

    /// Asks the older launcher running from `dir` to exit (`--replace`
    /// through its single instance) and waits for it; while it is busy the
    /// player is asked to close it. False — the player chose to keep it.
    fn make_way(dir: &Path, target: &Path, version: Option<Version>) -> bool {
        let gone = || {
            (0..40).any(|_| {
                std::thread::sleep(std::time::Duration::from_millis(250));
                !running_from(dir, None)
            })
        };
        let asked = version >= Some(MAKES_WAY)
            && std::process::Command::new(target)
                .arg(crate::links::REPLACE_ARG)
                .current_dir(dir)
                .spawn()
                .is_ok();
        if asked && gone() {
            return true;
        }
        loop {
            if message(ASK_REPLACE, MB_OKCANCEL | MB_ICONWARNING) != IDOK {
                return false;
            }
            if gone() {
                return true;
            }
        }
    }

    pub fn before_start(remove: bool, run: &'static str) -> bool {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let pf = program_files_dir();
        let user = per_user_dir();
        if remove {
            let dir = pf
                .as_ref()
                .filter(|dir| inside(&exe, dir) || dir.join(EXE).is_file())
                .or(user.as_ref());
            if let Some(dir) = dir {
                uninstall(dir, &exe, run);
            }
            return true;
        }
        if pf.as_ref().is_some_and(|dir| inside(&exe, dir))
            || user.as_ref().is_some_and(|dir| inside(&exe, dir))
        {
            return false;
        }
        // Prefer `C:\Program Files\DODGED` (with a one-time UAC elevation to
        // create the folder and grant full access to the current user); if
        // UAC is declined, fall back cleanly to `%LOCALAPPDATA%\Programs\DODGED`.
        let (dir, migrated_from) = match pf {
            Some(dir) if ensure_program_files_writable(&exe, &dir) => (dir, user),
            _ => match user {
                Some(dir) => (dir, None),
                None => return false,
            },
        };
        // If migrating from an earlier per-user install while it is running,
        // ask it to exit so single-instance does not hand launch back to it.
        if let Some(legacy) = migrated_from {
            if running_from(&legacy, None) {
                let legacy_exe = legacy.join(EXE);
                let legacy_ver = file_version(&legacy_exe);
                let _ = make_way(&legacy, &legacy_exe, legacy_ver);
            }
        }
        let Ok(hash) = hash_file(&exe) else {
            return false;
        };
        let found = inspect(&dir, &hash, file_version, |dir| running_from(dir, None));
        let mut action = decide(false, found, own_version());
        if action == Action::Start {
            return false;
        }
        let window = window::Progress::open();
        let show = |text: &str, share: u32| {
            if let Some(window) = &window {
                window.show(text, share);
            }
        };
        let target = dir.join(EXE);
        // The player let the older launcher go: it is not started again
        // silently if this file cannot take its place.
        let replacing = action == Action::Replace;
        if replacing {
            show(CLOSING, 0);
            let version = found.and_then(|found| found.version);
            action = if make_way(&dir, &target, version) { Action::Install } else { Action::Run };
        }
        // What did not work is said in one phrase, and this copy runs where
        // it lies, as a portable one: nothing points to this folder.
        let failed = |error: &std::io::Error| {
            message(failure(error), MB_OK | MB_ICONWARNING);
            std::env::set_var(PORTABLE_VAR, "1");
            false
        };
        show(INSTALLING, 0);
        if action == Action::Install {
            match put(&exe, &hash, &dir, |share| show(INSTALLING, share)) {
                Ok(target) => {
                    if !found.is_some_and(|found| found.same) {
                        forget_updates(&dir);
                    }
                    register(&Places::windows(), &target);
                }
                // A launcher that works is there all the same (it has
                // started meanwhile, or the disk is full): it is started.
                Err(_) if !replacing && found.is_some_and(|found| found.version.is_some()) => {}
                Err(error) => {
                    drop(window);
                    return failed(&error);
                }
            }
        }
        show(STARTING, 100);
        // The arguments as they came: a link, `--background`.
        let started = std::process::Command::new(&target)
            .args(std::env::args_os().skip(1))
            .current_dir(&dir)
            .spawn();
        if let Err(error) = started {
            drop(window);
            return failed(&error);
        }
        // The line stays long enough to be read.
        for _ in 0..12 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            show(STARTING, 100);
        }
        true
    }

    /// The window of the install: a title, a line and a bar; no buttons.
    mod window {
        use super::wide;
        use std::sync::Mutex;
        use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
        use windows_sys::Win32::Graphics::Gdi::{
            BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
            FillRect, InvalidateRect, SelectObject, SetBkMode, SetTextColor, UpdateWindow, HDC,
            PAINTSTRUCT,
        };
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
            GetClientRect, GetSystemMetrics, LoadCursorW, LoadIconW, PeekMessageW,
            RegisterClassW, ShowWindow, TranslateMessage, IDC_ARROW, MSG, PM_REMOVE, SM_CXSCREEN,
            SM_CYSCREEN, SW_SHOWNORMAL, WM_CLOSE, WM_ERASEBKGND, WM_PAINT, WNDCLASSW, WS_CAPTION,
            WS_POPUP,
        };

        /// The line and the share of the bar, 0..=100.
        static SHOWN: Mutex<(String, u32)> = Mutex::new((String::new(), 0));

        fn unit(n: i32) -> i32 {
            // SAFETY: no arguments.
            n * unsafe { GetDpiForSystem() } as i32 / 96
        }

        unsafe fn fill(dc: HDC, rect: &RECT, color: u32) {
            let brush = CreateSolidBrush(color);
            FillRect(dc, rect, brush);
            DeleteObject(brush);
        }

        /// Colors are 0x00BBGGRR.
        unsafe fn paint(window: HWND) {
            let (text, share) = SHOWN.lock().map(|shown| shown.clone()).unwrap_or_default();
            let mut state: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(window, &mut state);
            let mut client: RECT = std::mem::zeroed();
            GetClientRect(window, &mut client);
            fill(dc, &client, 0x00FA_FAFA);
            // Segoe UI, ClearType.
            let font = CreateFontW(
                -unit(15),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                wide("Segoe UI").as_ptr(),
            );
            let before = SelectObject(dc, font);
            // TRANSPARENT
            SetBkMode(dc, 1);
            SetTextColor(dc, 0x002D_2117);
            let mut line = RECT {
                left: unit(24),
                top: unit(20),
                right: client.right - unit(24),
                bottom: unit(46),
            };
            // DT_SINGLELINE | DT_NOPREFIX
            DrawTextW(dc, wide(&text).as_ptr(), -1, &mut line, 0x20 | 0x800);
            SelectObject(dc, before);
            DeleteObject(font);
            let track = RECT {
                left: unit(24),
                top: unit(56),
                right: client.right - unit(24),
                bottom: unit(64),
            };
            fill(dc, &track, 0x00EA_DFD6);
            let done = RECT {
                right: track.left + (track.right - track.left) * share.min(100) as i32 / 100,
                ..track
            };
            fill(dc, &done, 0x00F5_8315);
            EndPaint(window, &state);
        }

        unsafe extern "system" fn procedure(
            window: HWND,
            message: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            match message {
                WM_PAINT => {
                    paint(window);
                    0
                }
                WM_ERASEBKGND => 1,
                // No button closes the install, and no key does.
                WM_CLOSE => 0,
                _ => DefWindowProcW(window, message, wparam, lparam),
            }
        }

        pub struct Progress(HWND);

        impl Progress {
            /// None — no window; the install goes on without it.
            pub fn open() -> Option<Self> {
                // SAFETY: the class and the strings live through the calls;
                // the window belongs to this thread.
                unsafe {
                    let instance = GetModuleHandleW(std::ptr::null());
                    let class = wide("DODGEDSetup");
                    RegisterClassW(&WNDCLASSW {
                        style: 0,
                        lpfnWndProc: Some(procedure),
                        cbClsExtra: 0,
                        cbWndExtra: 0,
                        hInstance: instance,
                        // The icon of the EXE (the id Tauri gives it).
                        hIcon: LoadIconW(instance, 32512 as *const u16),
                        hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                        hbrBackground: std::ptr::null_mut(),
                        lpszMenuName: std::ptr::null(),
                        lpszClassName: class.as_ptr(),
                    });
                    let style = WS_POPUP | WS_CAPTION;
                    let mut frame = RECT {
                        left: 0,
                        top: 0,
                        right: unit(360),
                        bottom: unit(88),
                    };
                    AdjustWindowRectEx(&mut frame, style, 0, 0);
                    let (width, height) = (frame.right - frame.left, frame.bottom - frame.top);
                    let window = CreateWindowExW(
                        0,
                        class.as_ptr(),
                        wide("DODGED").as_ptr(),
                        style,
                        (GetSystemMetrics(SM_CXSCREEN) - width) / 2,
                        (GetSystemMetrics(SM_CYSCREEN) - height) / 2,
                        width,
                        height,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        instance,
                        std::ptr::null(),
                    );
                    if window.is_null() {
                        return None;
                    }
                    ShowWindow(window, SW_SHOWNORMAL);
                    Some(Self(window))
                }
            }

            /// Draws the line and the bar now, and answers the system.
            pub fn show(&self, text: &str, share: u32) {
                if let Ok(mut shown) = SHOWN.lock() {
                    *shown = (text.to_owned(), share);
                }
                // SAFETY: a window of this thread.
                unsafe {
                    InvalidateRect(self.0, std::ptr::null(), 0);
                    UpdateWindow(self.0);
                    let mut message: MSG = std::mem::zeroed();
                    while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
            }
        }

        impl Drop for Progress {
            fn drop(&mut self) {
                // SAFETY: the window this value made.
                unsafe { DestroyWindow(self.0) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: Version = [0, 1, 16, 0];

    fn found() -> Found {
        Found {
            same: false,
            version: Some(OWN),
            running: false,
            updated: false,
        }
    }

    #[test]
    fn versions_are_numbers_with_dots() {
        assert_eq!(parse_version("0.1.16"), Some([0, 1, 16, 0]));
        assert_eq!(parse_version("2.0.1.7"), Some([2, 0, 1, 7]));
        assert_eq!(parse_version("3"), Some([3, 0, 0, 0]));
        for bad in ["", "1.2.3.4.5", "1.x", "1..2", "-1.0", "0.1.16-beta", "70000.0"] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
        // By numbers, not by letters.
        assert!(parse_version("0.1.9") < parse_version("0.1.16"));
        assert!(parse_version("0.2.0") > parse_version("0.1.16"));
        assert!(parse_version("1.0") > parse_version("0.99.99"));
        assert_eq!(parse_version(env!("CARGO_PKG_VERSION")), Some(own_version()));
    }

    #[test]
    fn the_install_folder_starts_and_any_other_place_installs() {
        // From the install folder: the ordinary start, whatever lies there.
        assert_eq!(decide(true, Some(found()), OWN), Action::Start);
        assert_eq!(decide(true, None, OWN), Action::Start);
        let broken = Found {
            version: None,
            ..found()
        };
        assert_eq!(decide(true, Some(broken), OWN), Action::Start);
        // Nothing installed: installed, from a folder of downloads or of an
        // archive alike.
        assert_eq!(decide(false, None, OWN), Action::Install);
    }

    #[test]
    fn an_installed_copy_is_replaced_only_by_a_file_that_is_not_older() {
        let with = |change: fn(&mut Found)| {
            let mut found = found();
            change(&mut found);
            decide(false, Some(found), OWN)
        };
        // The same version, an older one: replaced.
        assert_eq!(with(|_| ()), Action::Install);
        assert_eq!(with(|f| f.version = Some([0, 1, 15, 0])), Action::Install);
        // A newer one stays and is started.
        assert_eq!(with(|f| f.version = Some([0, 1, 17, 0])), Action::Run);
        assert_eq!(with(|f| f.version = Some([0, 1, 16, 1])), Action::Run);
        // A running launcher of the same or a newer version is shown; an
        // older one makes way, also one the updater put there.
        assert_eq!(with(|f| f.running = true), Action::Run);
        assert_eq!(
            with(|f| (f.running, f.version) = (true, Some([0, 1, 17, 0]))),
            Action::Run
        );
        assert_eq!(
            with(|f| (f.running, f.version) = (true, Some([0, 1, 1, 0]))),
            Action::Replace
        );
        assert_eq!(
            with(|f| (f.running, f.updated, f.version) = (true, true, Some([0, 1, 1, 0]))),
            Action::Replace
        );
        // The updater's version stays before a file of the same version or
        // an older one; a newer file replaces it, as any program.
        assert_eq!(with(|f| f.updated = true), Action::Run);
        assert_eq!(
            with(|f| (f.updated, f.version) = (true, Some([0, 1, 17, 0]))),
            Action::Run
        );
        assert_eq!(
            with(|f| (f.updated, f.version) = (true, Some([0, 1, 1, 0]))),
            Action::Install
        );
        // The very same file: nothing to copy, the rest is repaired — also
        // while it runs.
        assert_eq!(with(|f| f.same = true), Action::Install);
        assert_eq!(with(|f| (f.same, f.running) = (true, true)), Action::Install);
        assert_eq!(with(|f| (f.same, f.updated) = (true, true)), Action::Install);
        // Damaged (empty, cut, not a launcher): replaced, even where the
        // updater has been.
        assert_eq!(with(|f| f.version = None), Action::Install);
        assert_eq!(
            with(|f| (f.version, f.updated) = (None, true)),
            Action::Install
        );
    }

    #[test]
    fn a_path_is_under_a_folder_by_whole_names() {
        let dir = r"C:\Users\u\AppData\Local\Programs\DODGED";
        assert!(under(&format!(r"{dir}\dodged.exe"), dir));
        assert!(under(&format!(r"{dir}\versions\0\dodged.exe"), dir));
        assert!(under(r"c:\users\U\appdata\local\programs\dodged\DODGED.EXE", dir));
        assert!(under(&format!(r"{dir}\dodged.exe"), &format!(r"{dir}\")));
        assert!(!under(dir, dir));
        assert!(!under(&format!(r"{dir}2\dodged.exe"), dir));
        assert!(!under(r"C:\Users\u\Downloads\dodged.exe", dir));
        // The folder of a browser's archive is a place like any other.
        let temp = r"C:\Users\u\AppData\Local\Temp\7zO4A1B.zip\dodged.exe";
        assert!(!under(temp, dir));
        assert!(names(&format!(r#""{dir}\dodged.exe" --background"#), Path::new(dir)));
        assert!(!names(r#""D:\Portable\dodged.exe" --background"#, Path::new(dir)));
    }

    #[test]
    fn the_entry_of_installed_programs_names_the_exe_and_its_removal() {
        let exe = Path::new(r"C:\Users\Иван Петров\AppData\Local\Programs\DODGED\dodged.exe");
        let text = |text: &str| Value::Text(text.to_owned());
        assert_eq!(
            entry(exe, "0.1.16", 27_218_944),
            vec![
                ("DisplayName", text("DODGED")),
                ("DisplayVersion", text("0.1.16")),
                ("Publisher", text("DODGED")),
                (
                    "DisplayIcon",
                    text(r"C:\Users\Иван Петров\AppData\Local\Programs\DODGED\dodged.exe")
                ),
                (
                    "InstallLocation",
                    text(r"C:\Users\Иван Петров\AppData\Local\Programs\DODGED")
                ),
                (
                    "UninstallString",
                    text(
                        r#""C:\Users\Иван Петров\AppData\Local\Programs\DODGED\dodged.exe" --uninstall"#
                    )
                ),
                ("NoModify", Value::Number(1)),
                ("NoRepair", Value::Number(1)),
                ("EstimatedSize", Value::Number(26_581)),
            ]
        );
        // Kilobytes, rounded up.
        assert_eq!(entry(exe, "1", 1).pop(), Some(("EstimatedSize", Value::Number(1))));
    }

    #[test]
    fn a_failed_install_says_one_phrase() {
        let full = std::io::Error::from_raw_os_error(112);
        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let other = std::io::Error::from(std::io::ErrorKind::InvalidData);
        assert!(failure(&full).starts_with("Не хватило места на диске"));
        assert!(failure(&denied).starts_with("Нет прав на запись"));
        assert!(failure(&other).starts_with("Не удалось установить"));
        for error in [full, denied, other] {
            assert!(failure(&error).ends_with("откроется из этой папки."));
        }
    }

    fn source(dir: &Path, bytes: &[u8]) -> std::io::Result<(PathBuf, blake3::Hash)> {
        let path = dir.join("downloaded.exe");
        std::fs::write(&path, bytes)?;
        Ok((path, blake3::hash(bytes)))
    }

    #[test]
    fn the_file_is_put_checked_and_not_written_twice() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("Programs").join("DODGED");
        let bytes = vec![7u8; 3 * 1024 * 1024 + 5];
        let (exe, hash) = source(root.path(), &bytes)?;

        let mut shares = Vec::new();
        let target = put(&exe, &hash, &dir, |share| shares.push(share))?;
        assert_eq!(target, dir.join(EXE));
        assert_eq!(std::fs::read(&target)?, bytes);
        assert!(shares.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(shares.last(), Some(&100));
        // Only the EXE lies there, and the source stays.
        assert_eq!(std::fs::read_dir(&dir)?.count(), 1);
        assert!(exe.is_file());

        // The same file: not written again.
        let before = std::fs::metadata(&target)?.modified()?;
        std::thread::sleep(std::time::Duration::from_millis(30));
        put(&exe, &hash, &dir, |_| ())?;
        assert_eq!(std::fs::metadata(&target)?.modified()?, before);

        // Another file and what an interrupted install left: replaced, gone.
        std::fs::write(&target, b"")?;
        std::fs::write(dir.join("dodged.exe.1.part"), b"half")?;
        put(&exe, &hash, &dir, |_| ())?;
        assert_eq!(std::fs::read(&target)?, bytes);
        assert_eq!(std::fs::read_dir(&dir)?.count(), 1);
        Ok(())
    }

    #[test]
    fn a_copy_that_differs_from_the_source_is_not_installed() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("DODGED");
        let (exe, _) = source(root.path(), b"the launcher")?;
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(EXE), b"installed before")?;
        // The source is not the file whose hash was taken.
        let error = put(&exe, &blake3::hash(b"another"), &dir, |_| ()).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read(dir.join(EXE))?, b"installed before");
        assert_eq!(std::fs::read_dir(&dir)?.count(), 1);
        // A file in place of the folder: an error, not a crash.
        let (exe, hash) = source(root.path(), b"the launcher")?;
        assert!(put(&exe, &hash, &exe, |_| ()).is_err());
        Ok(())
    }

    #[test]
    fn the_installed_file_is_inspected() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("DODGED");
        let hash = blake3::hash(b"the launcher");
        let version = |_: &Path| Some(OWN);
        // No folder, an empty folder: nothing is installed.
        assert_eq!(inspect(&dir, &hash, version, |_| false), None);
        std::fs::create_dir_all(&dir)?;
        assert_eq!(inspect(&dir, &hash, version, |_| false), None);

        std::fs::write(dir.join(EXE), b"the launcher")?;
        assert_eq!(
            inspect(&dir, &hash, version, |_| true),
            Some(Found {
                same: true,
                version: Some(OWN),
                running: true,
                updated: false
            })
        );
        // An empty file is there, and it is not the same one.
        std::fs::write(dir.join(EXE), b"")?;
        let empty = inspect(&dir, &hash, |_| None, |_| false);
        assert_eq!(empty, Some(Found::default()));
        assert_eq!(decide(false, empty, OWN), Action::Install);

        // `launcher.json` without a version is an installer's build.
        std::fs::write(dir.join(LAYOUT), br#"{"current":null,"exe":"dodged.exe"}"#)?;
        assert!(!updated(&dir));
        std::fs::write(dir.join(LAYOUT), b"not json")?;
        assert!(!updated(&dir));
        std::fs::write(dir.join(LAYOUT), br#"{"current":{"releaseId":3}}"#)?;
        assert!(updated(&dir));
        assert!(inspect(&dir, &hash, version, |_| false).is_some_and(|found| found.updated));
        Ok(())
    }

    #[test]
    fn another_file_takes_the_updaters_versions_with_it() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("DODGED");
        std::fs::create_dir_all(dir.join(VERSIONS).join("ab12"))?;
        std::fs::write(dir.join(VERSIONS).join("ab12").join(EXE), b"older")?;
        std::fs::write(dir.join(LAYOUT), br#"{"current":{"releaseId":3}}"#)?;
        std::fs::write(dir.join(EXE), b"newer")?;
        forget_updates(&dir);
        assert!(!updated(&dir));
        assert!(!dir.join(LAYOUT).exists() && !dir.join(VERSIONS).exists());
        assert!(dir.join(EXE).is_file());
        // Nothing to forget: nothing happens.
        forget_updates(&dir);
        Ok(())
    }

    #[test]
    fn the_folder_is_emptied_but_for_the_running_exe() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("DODGED");
        let fill = || -> std::io::Result<()> {
            std::fs::create_dir_all(dir.join("versions").join("0"))?;
            std::fs::write(dir.join("versions").join("0").join(EXE), b"old")?;
            std::fs::write(dir.join(LAYOUT), b"{}")?;
            std::fs::write(dir.join(EXE), b"running")
        };
        fill()?;
        clear(&dir, Some(&dir.join(EXE)));
        assert_eq!(std::fs::read_dir(&dir)?.count(), 1);
        assert!(dir.join(EXE).is_file());
        // Nothing to keep: the folder goes, and what lies beside it stays.
        fill()?;
        std::fs::write(root.path().join("beside.txt"), b"data")?;
        clear(&dir, None);
        assert!(!dir.exists());
        assert!(root.path().join("beside.txt").is_file());
        // User data beside the launcher EXE is never deleted by clear().
        fill()?;
        std::fs::create_dir_all(dir.join("wallet"))?;
        std::fs::write(dir.join("wallet").join("vault.json"), b"secret")?;
        std::fs::create_dir_all(dir.join("library").join("common"))?;
        clear(&dir, None);
        assert!(!dir.join(EXE).exists() && !dir.join(LAYOUT).exists() && !dir.join(VERSIONS).exists());
        assert_eq!(std::fs::read(dir.join("wallet").join("vault.json"))?, b"secret");
        assert!(dir.join("library").join("common").is_dir());
        // A folder that is not there is already removed.
        clear(&root.path().join("missing"), None);
        Ok(())
    }

    #[test]
    fn legacy_appdata_migrates_atomically_and_rewrites_library_paths() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let legacy = root.path().join("LocalAppData").join("DODGED");
        let target = root.path().join("Program Files").join("DODGED");
        std::fs::create_dir_all(legacy.join("wallet"))?;
        std::fs::create_dir_all(legacy.join("state"))?;
        std::fs::create_dir_all(legacy.join("library").join("common").join("Dayz"))?;
        std::fs::create_dir_all(legacy.join("library").join("packs"))?;
        std::fs::create_dir_all(legacy.join("webview"))?;
        // Pre-created empty placeholder inside Program Files (from prepare_program_files).
        std::fs::create_dir_all(target.join("library"))?;
        std::fs::create_dir_all(target.join("state"))?;
        std::fs::write(target.join(EXE), b"launcher")?;

        std::fs::write(legacy.join("wallet").join("vault.json"), b"dpapi-vault")?;
        std::fs::write(
            legacy.join("library").join("common").join("Dayz").join("game.bin"),
            b"game-data",
        )?;
        let old_game_dir = legacy.join("library").join("common").join("Dayz");
        let new_game_dir = target.join("library").join("common").join("Dayz");
        std::fs::write(
            legacy.join("state").join("network-installs.json"),
            serde_json::json!({
                "folders": {
                    "abc": old_game_dir.to_string_lossy()
                }
            })
            .to_string(),
        )?;
        std::fs::write(
            legacy.join("state").join("preferences.json"),
            serde_json::json!({
                "libraries": [target.join("library").to_string_lossy(), "D:\\Games"],
                "installLibrary": legacy.join("library").to_string_lossy()
            })
            .to_string(),
        )?;
        let slice_path = legacy.join("library").join("packs").join("deadbeef.slices");
        std::fs::write(
            &slice_path,
            serde_json::json!({
                "base": format!(r"\\?\{}\releases\1\files", old_game_dir.display()),
                "slices": []
            })
            .to_string(),
        )?;
        std::fs::write(legacy.join("webview").join("cache.tmp"), b"stale")?;

        assert!(migrate_legacy_data_between(&legacy, &target)?);
        assert!(!legacy.exists());
        assert_eq!(std::fs::read(target.join("wallet").join("vault.json"))?, b"dpapi-vault");
        assert_eq!(
            std::fs::read(new_game_dir.join("game.bin"))?,
            b"game-data"
        );
        let journal: serde_json::Value = serde_json::from_slice(&std::fs::read(
            target.join("state").join("network-installs.json"),
        )?)
        .unwrap();
        assert_eq!(
            journal["folders"]["abc"].as_str(),
            Some(new_game_dir.to_string_lossy().as_ref())
        );
        let prefs: serde_json::Value = serde_json::from_slice(&std::fs::read(
            target.join("state").join("preferences.json"),
        )?)
        .unwrap();
        assert_eq!(prefs["libraries"], serde_json::json!(["D:\\Games"]));
        assert!(prefs.get("installLibrary").is_none());
        let slices: serde_json::Value = serde_json::from_slice(&std::fs::read(
            target.join("library").join("packs").join("deadbeef.slices"),
        )?)
        .unwrap();
        assert_eq!(
            slices["base"].as_str(),
            Some(format!(r"\\?\{}\releases\1\files", new_game_dir.display()).as_str())
        );
        // Second call is a no-op because target already has state/wallet.
        assert!(!migrate_legacy_data_between(&legacy, &target)?);
        Ok(())
    }

    #[test]
    fn a_portable_copy_installs_and_removes_nothing() {
        assert!(!before_start(true, true, "DODGED"));
        assert!(portable());
    }

    /// DODGED is built for Windows only (`compile_error!` in `main.rs`): no
    /// source has a branch for another system or a wrapper for this one.
    #[test]
    fn the_sources_have_no_branch_for_another_system() {
        let other = concat!("cfg(not(", "windows))");
        let this = concat!("#[cfg(", "windows)]");
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut dirs = vec![src.clone()];
        while let Some(dir) = dirs.pop() {
            for path in std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()) {
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                let name = path.strip_prefix(&src).unwrap().display().to_string();
                if !name.ends_with(".rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                let others = text.matches(other).count();
                assert_eq!(others, usize::from(name == "main.rs"), "{name}: {other}");
                assert!(!text.contains(this), "{name}: {this}");
            }
        }
    }

    mod windows {
        use super::super::system::*;
        use super::super::*;

        /// Keys under `HKCU\Software\DODGEDTest-<pid>-setup` and folders of
        /// the test, removed at the end: the real entries, scheme and
        /// shortcuts of the user are not touched.
        struct Fixture {
            key: String,
            root: tempfile::TempDir,
        }

        impl Fixture {
            fn new(name: &str) -> Self {
                Self {
                    key: format!(r"Software\DODGEDTest-{}-setup-{name}", std::process::id()),
                    root: tempfile::tempdir().unwrap(),
                }
            }
            fn places(&self) -> Places {
                let shortcuts = vec![self.root.path().join("Start"), self.root.path().join("Desktop")];
                for folder in &shortcuts {
                    std::fs::create_dir_all(folder).unwrap();
                }
                Places {
                    uninstall_key: format!(r"{}\Uninstall\DODGED", self.key),
                    class_key: format!(r"{}\Classes\dodged", self.key),
                    shortcuts,
                }
            }
            fn run(&self) -> TestRun {
                TestRun(format!(r"{}\Run", self.key))
            }
        }

        impl Drop for Fixture {
            fn drop(&mut self) {
                crate::registry::remove_tree(&self.key);
            }
        }

        struct TestRun(String);

        impl crate::autostart::Run for TestRun {
            fn read(&self) -> Option<String> {
                crate::registry::read(&self.0, "DODGED")
            }
            fn write(&self, value: &str) -> std::io::Result<()> {
                crate::registry::write(&self.0, "DODGED", value)
            }
            fn remove(&self) -> std::io::Result<()> {
                crate::registry::remove(&self.0, "DODGED")
            }
        }

        #[test]
        fn what_the_install_writes_is_repaired_and_taken_back() -> anyhow::Result<()> {
            use crate::autostart::Run;
            let fixture = Fixture::new("register");
            let places = fixture.places();
            let dir = fixture.root.path().join("Programs").join("DODGED");
            let hash = blake3::hash(b"the launcher");
            std::fs::write(fixture.root.path().join("downloaded.exe"), b"the launcher")?;
            let target = put(&fixture.root.path().join("downloaded.exe"), &hash, &dir, |_| ())?;

            register(&places, &target);
            let key = places.uninstall_key.as_str();
            let read = |name: &str| crate::registry::read(key, name);
            assert_eq!(read("DisplayName").as_deref(), Some("DODGED"));
            assert_eq!(read("DisplayVersion").as_deref(), Some(env!("CARGO_PKG_VERSION")));
            assert_eq!(
                read("UninstallString"),
                Some(format!("\"{}\" --uninstall", target.display()))
            );
            assert_eq!(read("InstallLocation"), Some(dir.display().to_string()));
            assert_eq!(crate::registry::read_number(key, "NoModify"), Some(1));
            assert_eq!(crate::registry::read_number(key, "NoRepair"), Some(1));
            assert_eq!(crate::registry::read_number(key, "EstimatedSize"), Some(1));
            let command = format!(r"{}\shell\open\command", places.class_key);
            assert_eq!(
                crate::registry::read(&command, ""),
                Some(format!("\"{}\" \"%1\"", target.display()))
            );
            for folder in &places.shortcuts {
                assert!(std::fs::metadata(folder.join(SHORTCUT))?.len() > 0);
            }

            // Nothing differs: nothing is written. What went is put back.
            let values = entry(&target, env!("CARGO_PKG_VERSION"), 12);
            assert_eq!(write_entry(key, &values)?, 0);
            crate::registry::remove(key, "UninstallString")?;
            crate::registry::write_number(key, "NoModify", 0)?;
            std::fs::remove_file(places.shortcuts[1].join(SHORTCUT))?;
            assert_eq!(write_entry(key, &values)?, 2);
            register(&places, &target);
            assert!(places.shortcuts[1].join(SHORTCUT).is_file());

            // The removal: the start with Windows of this folder goes, …
            let run = fixture.run();
            run.write(&crate::autostart::entry(&target))?;
            unregister(&places, &run, &dir);
            assert_eq!(run.read(), None);
            assert_eq!(read("DisplayName"), None);
            assert_eq!(crate::registry::read_number(key, "NoModify"), None);
            assert_eq!(crate::registry::read(&command, ""), None);
            for folder in &places.shortcuts {
                assert!(!folder.join(SHORTCUT).exists());
            }
            // … and the entries of a copy in another folder stay.
            let portable = Path::new(r"D:\Portable\dodged.exe");
            run.write(&crate::autostart::entry(portable))?;
            crate::links::register(&places.class_key, Some(portable))?;
            unregister(&places, &run, &dir);
            assert_eq!(run.read(), Some(crate::autostart::entry(portable)));
            assert!(crate::registry::read(&command, "").is_some());
            // The data folder is not named anywhere in the removal: only
            // the install folder is emptied.
            clear(&dir, None);
            assert!(!dir.exists() && fixture.root.path().join("downloaded.exe").is_file());
            Ok(())
        }

        #[test]
        fn a_version_is_read_from_the_resources_of_a_file() -> std::io::Result<()> {
            let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
            let version = file_version(&system.join("kernel32.dll"));
            assert!(version.is_some_and(|version| version[0] >= 6), "{version:?}");
            // Empty, cut, not a program, not there: no version.
            let root = tempfile::tempdir()?;
            let file = root.path().join(EXE);
            assert_eq!(file_version(&file), None);
            std::fs::write(&file, b"")?;
            assert_eq!(file_version(&file), None);
            let whole = std::fs::read(system.join("kernel32.dll"))?;
            std::fs::write(&file, &whole[..4096])?;
            assert_eq!(file_version(&file), None);
            std::fs::write(&file, b"MZ not a launcher")?;
            assert_eq!(file_version(&file), None);
            Ok(())
        }

        #[test]
        fn a_running_process_is_found_by_its_folder() -> std::io::Result<()> {
            let exe = std::env::current_exe()?;
            let folder = exe.parent().unwrap();
            assert!(running_from(folder, None));
            let empty = tempfile::tempdir()?;
            assert!(!running_from(empty.path(), None));
            Ok(())
        }

        #[test]
        fn the_folder_goes_after_the_exit_whatever_its_name() -> std::io::Result<()> {
            let root = tempfile::tempdir()?;
            let dir = root.path().join("Игры & 100% (тест)").join("DODGED");
            std::fs::create_dir_all(dir.join("versions"))?;
            std::fs::write(dir.join(EXE), b"the launcher")?;
            std::fs::write(root.path().join("beside.txt"), b"data")?;
            remove_after_exit(&dir)?;
            for _ in 0..100 {
                if !dir.exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            assert!(!dir.exists());
            assert!(dir.parent().unwrap().is_dir());
            assert!(root.path().join("beside.txt").is_file());
            Ok(())
        }
    }
}
