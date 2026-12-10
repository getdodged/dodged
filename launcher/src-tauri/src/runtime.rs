//! What the single EXE carries besides its code: the WebView2 loader, the
//! setup of the WebView2 Runtime and the licenses of the libraries. All are
//! embedded and laid in the data folder, each set in a folder named by its
//! BLAKE3:
//!
//! - `runtime\<hash>\WebView2Loader.dll`, laid at every start and loaded by
//!   its full path before the first call of WebView2 (the release build
//!   imports it by delayed load, and the module that is already loaded
//!   answers the later load by name);
//! - `runtime\<hash>\MicrosoftEdgeWebview2Setup.exe`, laid and run only when
//!   Windows has no WebView2 Runtime and the player said «Да» (`main.rs`;
//!   one start at a time, [`setup_turn`]), held unchanged from its check to
//!   the end of its run;
//! - `licenses\<hash>\`, what the button «Лицензии» opens.
//!
//! A file that is there with the right hash is not written again; every
//! laying compares the hashes. Folders of other hashes (earlier versions)
//! and files of no set go. The folders lie under the data root of the user
//! and have the access rights of the other data of the launcher.

use anyhow::{ensure, Context, Result};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const LOADER_NAME: &str = "WebView2Loader.dll";
/// Embedded for every Windows target (see `build.rs`); only the gnu build
/// lays it out and loads it ([`prepare`]).
const LOADER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/WebView2Loader.dll"));
const SETUP_NAME: &str = "MicrosoftEdgeWebview2Setup.exe";
/// The Evergreen Bootstrapper of the WebView2 Runtime as Microsoft publishes
/// it (1.3.315.17, signed by Microsoft Corporation; its notice is among
/// [`LICENSES`]); `build.rs` stops the build of any other file by its
/// SHA-256. It downloads the Runtime from the servers of Microsoft and,
/// started without elevation, installs it for the user.
const SETUP: &[u8] = include_bytes!("../assets/MicrosoftEdgeWebview2Setup.exe");
/// What `runtime\<hash of this set>\` holds; each file is laid when needed.
const RUNTIME: [(&str, &[u8]); 2] = [(LOADER_NAME, LOADER), (SETUP_NAME, SETUP)];
const LICENSES: [(&str, &[u8]); 6] = [
    (
        "DotGothic16-OFL.txt",
        include_bytes!("../../assets/licenses/DotGothic16-OFL.txt"),
    ),
    (
        "Lucide-LICENSE.txt",
        include_bytes!("../../assets/licenses/Lucide-LICENSE.txt"),
    ),
    (
        "Manrope-OFL.txt",
        include_bytes!("../../assets/licenses/Manrope-OFL.txt"),
    ),
    (
        "THIRD-PARTY-NOTICES.txt",
        include_bytes!("../../assets/licenses/THIRD-PARTY-NOTICES.txt"),
    ),
    (
        "TON-GRAM-SOURCES.txt",
        include_bytes!("../../assets/licenses/TON-GRAM-SOURCES.txt"),
    ),
    (
        "WebView2-Setup-NOTICE.txt",
        include_bytes!("../../assets/licenses/WebView2-Setup-NOTICE.txt"),
    ),
];

/// One hash for a set: names and bytes, each with its length.
fn set_hash(files: &[(&str, &[u8])]) -> String {
    let mut hasher = blake3::Hasher::new();
    for (name, bytes) in files {
        hasher.update(&(name.len() as u64).to_le_bytes());
        hasher.update(name.as_bytes());
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    }
    hasher.finalize().to_hex().to_string()
}

fn runtime_hash() -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| set_hash(&RUNTIME))
}

fn licenses_hash() -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| set_hash(&LICENSES))
}

/// A folder of ours: not a link, not a reparse point.
fn plain_dir(path: &Path) -> Result<()> {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        let reparse = {
            use std::os::windows::fs::MetadataExt;
            meta.file_attributes() & 0x400 != 0
        };
        ensure!(
            meta.is_dir() && !meta.file_type().is_symlink() && !reparse,
            "{} должна быть обычной папкой",
            path.display()
        );
    }
    std::fs::create_dir_all(path).with_context(|| format!("папка {}", path.display()))
}

/// Whether `path` is a regular file with exactly `bytes`.
fn holds(path: &Path, bytes: &[u8]) -> bool {
    let regular = std::fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.len() == bytes.len() as u64);
    regular && std::fs::read(path).is_ok_and(|found| found == bytes)
}

/// The names of the files of `set`.
fn names<const N: usize>(set: &[(&'static str, &[u8]); N]) -> [&'static str; N] {
    set.map(|(name, _)| name)
}

/// Lays `files` in `<parent>\<key>`, removes there every file not named in
/// `kept` (case aside) and the other folders of `parent`. A file with the
/// right hash stays untouched; any other (missing, changed, a link) is
/// written anew beside and renamed over.
fn lay(parent: &Path, key: &str, files: &[(&str, &[u8])], kept: &[&str]) -> Result<PathBuf> {
    let folder = parent.join(key);
    plain_dir(&folder)?;
    for (name, bytes) in files {
        let path = folder.join(name);
        if holds(&path, bytes) {
            continue;
        }
        let part = folder.join(format!("{name}.{}.part", std::process::id()));
        std::fs::write(&part, bytes).with_context(|| format!("файл {}", part.display()))?;
        if let Err(error) = std::fs::rename(&part, &path) {
            let _ = std::fs::remove_file(&part);
            return Err(error).with_context(|| format!("файл {}", path.display()));
        }
        ensure!(holds(&path, bytes), "файл {} не совпал после записи", path.display());
    }
    // Another process may still use an older folder (the old version runs
    // while the new one starts) or a file of this one: what cannot go now
    // goes at a later start.
    for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !kept.iter().any(|kept| kept.eq_ignore_ascii_case(&name)) {
            let _ = match entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                true => std::fs::remove_dir_all(entry.path()),
                false => std::fs::remove_file(entry.path()),
            };
        }
    }
    if let Ok(entries) = std::fs::read_dir(parent) {
        for entry in entries.flatten() {
            if entry.file_name() != key {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    Ok(folder)
}

/// Lays `file` in `runtime\<key>\`; its path.
fn lay_runtime(root: &Path, key: &str, file: (&str, &[u8])) -> Result<PathBuf> {
    let parent = root.join("runtime");
    plain_dir(&parent)?;
    Ok(lay(&parent, key, &[file], &names(&RUNTIME))?.join(file.0))
}

/// `licenses\<hash>` of the licenses this EXE carries.
pub fn licenses_dir(root: &Path) -> PathBuf {
    root.join("licenses").join(licenses_hash())
}

/// Lays the embedded licenses into `root\licenses\<hash>` (idempotent).
/// Called off the startup critical path and on-demand when opening licenses.
pub fn ensure_licenses(root: &Path) -> PathBuf {
    let parent = root.join("licenses");
    let laid = |()| lay(&parent, licenses_hash(), &LICENSES, &names(&LICENSES));
    if let Err(error) = plain_dir(&parent).and_then(laid) {
        eprintln!("licenses: {error:#}");
    }
    licenses_dir(root)
}

/// The first call of `main`: a DLL loaded by its name alone comes from
/// System32 only, never from the folder of the EXE (Downloads at the first
/// start) or the current folder. The imports of the EXE itself are held the
/// same way by the linker flag `--dependent-load-flag=0x800`
/// (`.cargo/config.toml`); the WebView2 loader is loaded by its full path.
pub fn system_dlls_only() -> Result<()> {
    use windows_sys::Win32::System::LibraryLoader::{
        SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    // SAFETY: a flag, no pointers.
    let done = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
    ensure!(
        done != 0,
        "Windows не ограничила поиск DLL папкой System32 ({}).",
        std::io::Error::last_os_error()
    );
    Ok(())
}

/// Blocks loading DLLs from remote shares (UNC/WebDAV) and prefers System32,
/// in every role of `dodged.exe`.
///
/// `NoLowMandatoryLabelImages` (`0x2`) is intentionally NOT set on the parent
/// launcher process because Windows monotonically inherits it into child
/// AppContainer game processes (cannot be cleared via
/// `IMAGE_LOAD_NO_LOW_LABEL_ALWAYS_OFF`), which blocks `LoadLibraryExW` on DLLs
/// generated inside a game's own Low-IL `%LOCALAPPDATA%` (`AC\`). Instead, the
/// launcher itself is already restricted to `System32` via
/// `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` and
/// `--dependent-load-flag=0x800`, and the network role enables
/// `IMAGE_LOAD_NO_LOW_LABEL_ALWAYS_ON` via `PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY`.
pub fn harden_image_loads() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessMitigationPolicy, ProcessImageLoadPolicy,
        SetProcessMitigationPolicy,
    };
    // PROCESS_MITIGATION_IMAGE_LOAD_POLICY: NoRemoteImages |
    // PreferSystem32Images (winnt.h).
    const WANTED: u32 = 0x1 | 0x4;
    let mut current = 0u32;
    // SAFETY: `current` and `policy` are plain u32 buffers of size 4.
    unsafe {
        if GetProcessMitigationPolicy(
            GetCurrentProcess(),
            ProcessImageLoadPolicy,
            (&mut current as *mut u32).cast(),
            std::mem::size_of::<u32>(),
        ) != 0
            && current & WANTED == WANTED
        {
            return;
        }
        let policy = current | WANTED;
        let _ = SetProcessMitigationPolicy(
            ProcessImageLoadPolicy,
            (&policy as *const u32).cast(),
            std::mem::size_of::<u32>(),
        );
    }
}

/// Loads the DLL `path`; it stays loaded while the process lives.
fn load_library(path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: a NUL-terminated path that lives through the call.
    let module = unsafe { LoadLibraryW(wide.as_ptr()) };
    ensure!(
        !module.is_null(),
        "Файл {} не загружается ({}).",
        path.display(),
        std::io::Error::last_os_error()
    );
    Ok(())
}

/// Called in `main` before Tauri, with the data root. Lays and loads the
/// WebView2 loader — a build with the static loader (MSVC, development)
/// needs no file. A loader that cannot be laid or loaded is an error with a
/// text, not a crash at the first call of WebView2. Licenses are laid lazily
/// or in the background via [`ensure_licenses`].
pub fn prepare(root: &Path) -> Result<()> {
    if cfg!(target_env = "gnu") {
        let path = lay_runtime(root, runtime_hash(), (LOADER_NAME, LOADER))
            .context("Не удалось разложить WebView2Loader.dll в папке данных DODGED")?;
        load_library(&path)?;
    }
    Ok(())
}

/// `path` opened so that nobody writes, renames or deletes it while the
/// handle lives (only reading is shared: Windows still starts it), and
/// checked through that handle to hold `bytes`.
fn held(path: &Path, bytes: &[u8]) -> Result<std::fs::File> {
    use std::io::Read;
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
        .with_context(|| format!("файл {}", path.display()))?;
    let mut found = Vec::with_capacity(bytes.len());
    file.read_to_end(&mut found)?;
    ensure!(
        found == bytes,
        "файл {} не совпал перед запуском",
        path.display()
    );
    Ok(file)
}

/// Lays the setup of the WebView2 Runtime beside the loader and runs it by
/// its full path, no shell between, with its own window (`/install`: the
/// player sees the progress), until it ends; then removes it. From its
/// check to its end nobody changes the file ([`held`]). Its exit code.
pub fn run_webview_setup(root: &Path) -> Result<i32> {
    let path = lay_runtime(root, runtime_hash(), (SETUP_NAME, SETUP))?;
    let pinned = held(&path, SETUP)?;
    let status = std::process::Command::new(&path)
        .arg("/install")
        .current_dir(path.parent().unwrap_or(root))
        .status()
        .with_context(|| format!("файл {}", path.display()));
    drop(pinned);
    let _ = std::fs::remove_file(&path);
    Ok(status?.code().unwrap_or(-1))
}

/// The mutex of the user's session a start holds while it asks for and
/// installs the WebView2 Runtime ([`setup_turn`]).
const SETUP_TURN: &str = r"Local\DODGED-WebView2-setup";

/// The turn of this process to ask for and install the WebView2 Runtime:
/// [`SETUP_TURN`] is held until it drops.
pub struct SetupTurn(windows_sys::Win32::Foundation::HANDLE);

impl Drop for SetupTurn {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::ReleaseMutex;
        if !self.0.is_null() {
            // SAFETY: the handle of the mutex this thread owns, released
            // and closed once.
            unsafe {
                ReleaseMutex(self.0);
                CloseHandle(self.0);
            }
        }
    }
}

/// Takes the turn to install the WebView2 Runtime; none — another start had
/// it, and this one waited until it was done: its question and its setup
/// were that start's. A mutex Windows does not give is a turn all the same.
pub fn setup_turn() -> Option<SetupTurn> {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        CreateMutexW, ReleaseMutex, WaitForSingleObject, INFINITE,
    };
    let name: Vec<u16> = SETUP_TURN.encode_utf16().chain(Some(0)).collect();
    // SAFETY: a NUL-terminated name; the handle is closed here or by the
    // turn.
    unsafe {
        let mutex = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if mutex.is_null() || WaitForSingleObject(mutex, 0) != WAIT_TIMEOUT {
            return Some(SetupTurn(mutex));
        }
        WaitForSingleObject(mutex, INFINITE);
        ReleaseMutex(mutex);
        CloseHandle(mutex);
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// `mklink /J link target`: a link to a folder that needs no right to make
    /// symbolic links; the tests of the crate that need a reparse point use it.
    pub(crate) fn junction(link: &Path, target: &Path) {
        let native = |path: &Path| path.display().to_string().replace('/', "\\");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([native(link), native(target)])
            .output()
            .unwrap();
        assert!(made.status.success(), "mklink /J: {made:?}");
    }

    fn hex(bytes: &[u8]) -> String {
        blake3::hash(bytes).to_hex().to_string()
    }

    /// A loader alone in a set, in the folder of its own hash.
    fn lay_loader(root: &Path, loader: &[u8]) -> Result<PathBuf> {
        lay_runtime(root, &hex(loader), (LOADER_NAME, loader))
    }

    /// The setup goes beside the loader, in the folder of the set: laying it
    /// removes nothing the running launcher has loaded.
    #[test]
    fn the_setup_is_laid_beside_the_loader_only_when_asked() -> Result<()> {
        let root = tempfile::tempdir()?;
        let key = set_hash(&RUNTIME);
        let loader = lay_runtime(root.path(), &key, (LOADER_NAME, LOADER))?;
        let folder = root.path().join("runtime").join(&key);
        assert_eq!(std::fs::read_dir(&folder)?.count(), 1);
        let setup = lay_runtime(root.path(), &key, (SETUP_NAME, SETUP))?;
        assert_eq!(setup, folder.join(SETUP_NAME));
        assert!(holds(&setup, SETUP) && holds(&loader, LOADER));
        assert_eq!(std::fs::read_dir(root.path().join("runtime"))?.count(), 1);
        // A changed file is written back before it is run.
        std::fs::write(&setup, b"MZ not of Microsoft")?;
        lay_runtime(root.path(), &key, (SETUP_NAME, SETUP))?;
        assert!(holds(&setup, SETUP));
        // A file of no set in the folder (a write cut short, one put there)
        // goes at the next laying; the files of the set stay.
        std::fs::write(folder.join("version.dll"), b"MZ planted")?;
        std::fs::write(folder.join(format!("{SETUP_NAME}.7.part")), b"cut")?;
        std::fs::create_dir(folder.join("extra"))?;
        lay_runtime(root.path(), &key, (LOADER_NAME, LOADER))?;
        let mut left: Vec<String> = std::fs::read_dir(&folder)?
            .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
            .collect::<Result<_>>()?;
        left.sort();
        assert_eq!(left, [SETUP_NAME, LOADER_NAME]);
        Ok(())
    }

    /// From the check to the end of its run nobody writes, renames or
    /// deletes the setup, and Windows still starts it. The test EXE of the
    /// updater stands in for the setup: it only exits with code 7. (Under
    /// the name of the setup Windows would ask to elevate it: it has no
    /// manifest, the setup of Microsoft has.)
    #[test]
    fn the_setup_is_held_unchanged_while_it_runs() -> Result<()> {
        let program = include_bytes!("core/updater/testnet/dodged.exe").as_slice();
        let root = tempfile::tempdir()?;
        let path = root.path().join("probe.exe");
        std::fs::write(&path, program)?;
        let pinned = held(&path, program)?;
        assert!(std::fs::write(&path, b"MZ other").is_err());
        assert!(std::fs::remove_file(&path).is_err());
        assert!(std::fs::rename(&path, path.with_extension("old")).is_err());
        let status = std::process::Command::new(&path).status()?;
        assert_eq!(status.code(), Some(7));
        drop(pinned);
        std::fs::remove_file(&path)?;
        // A file that is not the one checked is not held to be run.
        std::fs::write(&path, b"MZ other")?;
        assert!(held(&path, program).is_err());
        Ok(())
    }

    /// A second start while the first one asks and installs waits for it,
    /// then goes on without a turn of its own: it asks nothing.
    #[test]
    fn a_second_start_waits_for_the_setup_of_the_first() {
        let first = setup_turn().expect("the first start has the turn");
        let (done, waited) = std::sync::mpsc::channel();
        let second = std::thread::spawn(move || {
            let turn = setup_turn();
            done.send(()).unwrap();
            turn.is_none()
        });
        let wait = std::time::Duration::from_millis(300);
        assert!(
            waited.recv_timeout(wait).is_err(),
            "the second did not wait"
        );
        drop(first);
        assert!(second.join().unwrap(), "the second took a turn of its own");
        // Free again: the next start has the turn.
        assert!(setup_turn().is_some());
    }

    #[test]
    fn the_loader_is_laid_by_its_hash_and_checked_at_every_start() -> Result<()> {
        let root = tempfile::tempdir()?;
        let loader = b"loader of the build".as_slice();
        let path = lay_loader(root.path(), loader)?;
        assert_eq!(
            path,
            root.path().join("runtime").join(hex(loader)).join(LOADER_NAME)
        );
        assert_eq!(std::fs::read(&path)?, loader);

        // A file with the right hash is not written again.
        let before = std::fs::metadata(&path)?.modified()?;
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(lay_loader(root.path(), loader)?, path);
        assert_eq!(std::fs::metadata(&path)?.modified()?, before);

        // A changed file is written back at the next start.
        std::fs::write(&path, b"changed")?;
        lay_loader(root.path(), loader)?;
        assert_eq!(std::fs::read(&path)?, loader);
        std::fs::remove_file(&path)?;
        lay_loader(root.path(), loader)?;
        assert_eq!(std::fs::read(&path)?, loader);
        Ok(())
    }

    #[test]
    fn folders_of_other_hashes_go() -> Result<()> {
        let root = tempfile::tempdir()?;
        let old = lay_loader(root.path(), b"old loader")?;
        let new = lay_loader(root.path(), b"new loader")?;
        assert!(!old.exists() && !old.parent().unwrap().exists());
        assert!(new.is_file());
        let runtime = root.path().join("runtime");
        assert_eq!(std::fs::read_dir(runtime)?.count(), 1);
        Ok(())
    }

    #[test]
    fn a_licenses_folder_changes_with_any_name_or_byte() {
        let one = [("a.txt", b"x".as_slice()), ("b.txt", b"y".as_slice())];
        let renamed = [("a.txt", b"x".as_slice()), ("c.txt", b"y".as_slice())];
        let changed = [("a.txt", b"x".as_slice()), ("b.txt", b"z".as_slice())];
        let shifted = [("a.txt", b"xb.txt".as_slice()), ("", b"y".as_slice())];
        let hashes = [one, renamed, changed, shifted].map(|files| set_hash(&files));
        for (n, hash) in hashes.iter().enumerate() {
            assert!(hashes[n + 1..].iter().all(|other| other != hash));
        }
    }

    #[test]
    fn the_embedded_licenses_are_laid_whole() -> Result<()> {
        let root = tempfile::tempdir()?;
        let parent = root.path().join("licenses");
        plain_dir(&parent)?;
        let folder = lay(&parent, &set_hash(&LICENSES), &LICENSES, &names(&LICENSES))?;
        assert_eq!(folder, licenses_dir(root.path()));
        for (name, bytes) in LICENSES {
            assert!(!bytes.is_empty(), "{name}");
            assert_eq!(std::fs::read(folder.join(name))?, bytes);
        }
        Ok(())
    }

    /// The DLL of the build, laid and loaded by its full path, is then found by
    /// its name alone — the way the delayed import of the EXE looks for it.
    /// The search is held to System32 first, as `main` does; the call holds
    /// for the whole test process, as it holds for the whole launcher.
    #[test]
    fn the_embedded_loader_loads_by_its_full_path_and_is_found_by_name() -> Result<()> {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        assert!(!LOADER.is_empty(), "build.rs embedded no loader");
        system_dlls_only()?;
        let root = tempfile::tempdir()?;
        let path = lay_loader(root.path(), LOADER)?;
        load_library(&path)?;
        let name: Vec<u16> = LOADER_NAME.encode_utf16().chain(Some(0)).collect();
        // SAFETY: a NUL-terminated name.
        let module = unsafe { GetModuleHandleW(name.as_ptr()) };
        assert!(!module.is_null(), "the loaded DLL is not found by name");
        Ok(())
    }

    #[test]
    fn a_link_in_place_of_the_folder_stops_the_laying() -> Result<()> {
        let root = tempfile::tempdir()?;
        let elsewhere = tempfile::tempdir()?;
        let runtime = root.path().join("runtime");
        std::fs::create_dir(&runtime)?;
        let key = hex(b"loader");
        // A junction is a reparse point as a symbolic link is, and needs no
        // right to make it.
        junction(&runtime.join(&key), elsewhere.path());
        assert!(lay_loader(root.path(), b"loader").is_err());
        assert_eq!(std::fs::read_dir(elsewhere.path())?.count(), 0);
        Ok(())
    }
}
