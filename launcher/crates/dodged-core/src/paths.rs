use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Paths {
    pub app_data: PathBuf,
    /// The default library ([`crate::libraries`]).
    pub library: PathBuf,
    pub saves: PathBuf,
    /// The libraries the user added in «Настройки», after the default one.
    pub libraries: Vec<PathBuf>,
    /// The folders of the games installed with the library layout
    /// (`<library>\common\<game folder>`), by [`crate::game::GameIdentity::key`];
    /// any other game lives in `local-games\<key>`. The install journal
    /// keeps them ([`crate::PackLibrary::paths`]).
    #[serde(skip)]
    pub game_folders: BTreeMap<String, PathBuf>,
}

/// The network worker receives only these explicit roots, never the whole
/// launcher state or the wallet directory.
pub struct NetworkRolePaths {
    pub root: PathBuf,
    /// The roots of the libraries after the default one whose stores the
    /// role gets, in the order of its stores (store 0 is the default one's).
    pub libraries: Vec<PathBuf>,
    /// The download cache of every store, writable.
    pub caches: Vec<PathBuf>,
    /// The packs of every store, read-only.
    pub packs: Vec<PathBuf>,
    /// The installed game folders (`<library>/common`) of every store, read-only,
    /// so slice-backed raw packs can be seeded directly from game files.
    pub common: Vec<PathBuf>,
    pub state: PathBuf,
    pub temporary: PathBuf,
}

impl Paths {
    pub fn discover() -> Result<Self> {
        let mut paths = Self::discover_base()?;
        paths.libraries = crate::preferences::saved_libraries(&paths.app_data)
            .into_iter()
            .filter(|lib| !crate::libraries::same_folder(lib, &paths.library))
            .collect();
        Ok(paths)
    }

    /// The managed roots without the user's libraries: no settings file is read.
    fn discover_base() -> Result<Self> {
        let app_data =
            dodged_ipc::managed_data_root().context("DODGED managed data root is unavailable")?;
        let saves = saves_root(&app_data, dirs::document_dir().as_deref());
        Ok(Self {
            library: app_data.join("library"),
            app_data,
            saves,
            libraries: Vec::new(),
            game_folders: BTreeMap::new(),
        })
    }

    pub fn for_test(root: impl AsRef<Path>) -> Self {
        Self {
            app_data: root.as_ref().join("app-data"),
            library: root.as_ref().join("library"),
            saves: root.as_ref().join("saves"),
            libraries: Vec::new(),
            game_folders: BTreeMap::new(),
        }
    }

    /// The managed roots and `state/`, checked for links; at launcher start.
    /// When `app_data` lives under `Program Files`, every private data folder
    /// gets a protected DACL (SYSTEM, Administrators, current user) so
    /// AppContainer sandboxes cannot read wallet, state, saves or other games.
    /// An added library is made when it is used: its disk may be away.
    pub fn create(&self) -> Result<()> {
        for root in [&self.app_data, &self.library, &self.saves] {
            ensure!(root.is_absolute(), "DODGED data paths must be absolute");
        }
        for root in [&self.app_data, &self.library, &self.saves] {
            ensure_dir(root)?;
        }
        let state = self.state();
        ensure_dir(&state)?;
        if under_program_files(&self.app_data) {
            for name in PRIVATE_SUBDIRS {
                let dir = self.app_data.join(name);
                if *name != "local-games" {
                    ensure_dir(&dir)?;
                }
                if dir.is_dir() {
                    protect_private_dir(&dir)?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn state(&self) -> PathBuf {
        self.app_data.join("state")
    }
    pub(crate) fn downloads(&self) -> PathBuf {
        self.app_data.join("cache").join("downloads")
    }
    /// `state/`, created and checked for links like the other managed folders.
    pub fn ensure_state(&self) -> Result<PathBuf> {
        let state = self.state();
        ensure_dir(&state)?;
        if under_program_files(&self.app_data) {
            protect_private_dir(&state)?;
        }
        Ok(state)
    }
    /// `state/` of this user's managed data root ([`Self::discover`], then
    /// [`Self::ensure_state`]): the journals and settings of the launcher.
    pub fn state_dir() -> Result<PathBuf> {
        Self::discover_base()?.ensure_state()
    }
    /// Installed network packs `<blake3>.pack` of the default library; the
    /// role `net` resolves the same folder from its `library` slot.
    pub fn library_packs(&self) -> PathBuf {
        self.library.join("packs")
    }

    /// Every library, the default one first.
    pub fn all_libraries(&self) -> Vec<PathBuf> {
        std::iter::once(self.library.clone())
            .chain(self.libraries.iter().cloned())
            .collect()
    }
    /// The packs of the library `root`.
    pub fn packs_of(&self, root: &Path) -> PathBuf {
        root.join("packs")
    }
    /// The installed games folder (`<root>/common`) of the library `root`.
    pub fn common_of(&self, root: &Path) -> PathBuf {
        root.join(crate::libraries::COMMON)
    }
    /// The download cache (a store of the network role) of the library `root`.
    pub fn downloads_of(&self, root: &Path) -> PathBuf {
        match crate::libraries::same_folder(root, &self.library) {
            true => self.downloads().join("packs"),
            false => root.join("downloads"),
        }
    }
    /// The library root that owns game folder `key`, else the default library.
    pub fn game_library(&self, key: &str) -> PathBuf {
        self.game_folders
            .get(key)
            .and_then(|folder| folder.parent()?.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| self.library.clone())
    }
    /// Mutable/private per-game runtime directory (`<library>/runtime/<key>`)
    /// for library-installed games, kept strictly outside `<library>/common` so
    /// the network role never sees BYOA outputs, launch context, or game logs.
    pub fn game_runtime_root(&self, key: &str) -> Option<PathBuf> {
        self.game_folders.contains_key(key).then(|| {
            self.game_library(key).join("runtime").join(key)
        })
    }
    /// The packs of every library, the default one first.
    pub fn pack_dirs(&self) -> Vec<PathBuf> {
        let libraries = self.all_libraries();
        libraries.iter().map(|root| self.packs_of(root)).collect()
    }
    /// The download caches of every library, the default one first.
    pub fn download_dirs(&self) -> Vec<PathBuf> {
        let libraries = self.all_libraries();
        libraries.iter().map(|root| self.downloads_of(root)).collect()
    }
    /// The packs, then the download caches of every library: where a
    /// sealed object of a release is looked for.
    pub fn object_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = self.pack_dirs();
        dirs.extend(self.download_dirs());
        dirs
    }
    fn object_file(&self, hash: &[u8; 32], ext: &str) -> PathBuf {
        let name = format!("{}.{ext}", hex::encode(hash));
        self.pack_dirs()
            .into_iter()
            .map(|dir| dir.join(&name))
            .find(|path| path.is_file())
            .unwrap_or_else(|| self.library_packs().join(name))
    }
    /// The installed pack `hash`: in the first library that holds it, else
    /// its place in the default library.
    pub fn pack_file(&self, hash: &[u8; 32]) -> PathBuf {
        self.object_file(hash, "pack")
    }
    /// The installed slice map `<hash>.slices`: in the first library that holds
    /// it, else its place in the default library.
    pub fn slices_file(&self, hash: &[u8; 32]) -> PathBuf {
        self.object_file(hash, "slices")
    }
    /// Whether `hash` is installed in any library as either `.pack` or `.slices`.
    pub fn has_pack(&self, hash: &[u8; 32]) -> bool {
        self.pack_file(hash).is_file() || self.slices_file(hash).is_file()
    }

    /// The folders of the network role, created: the default library's
    /// store, then the store of every added library whose disk is there.
    /// Main calls this with the previous network worker stopped.
    pub fn prepare_network_role(&self) -> Result<NetworkRolePaths> {
        ensure!(
            self.app_data.is_absolute(),
            "Network data root must be absolute"
        );
        ensure!(
            self.library == self.app_data.join("library"),
            "Network library must use the managed location"
        );
        let mut paths = NetworkRolePaths {
            root: self.app_data.clone(),
            libraries: Vec::new(),
            caches: vec![self.downloads_of(&self.library)],
            packs: vec![self.library_packs()],
            common: vec![self.common_of(&self.library)],
            state: self.state().join("net"),
            temporary: self.app_data.join("temp").join("net"),
        };
        for path in [
            &paths.caches[0],
            &paths.packs[0],
            &paths.common[0],
            &paths.state,
            &paths.temporary,
        ] {
            ensure_dir(path)?;
        }
        if under_program_files(&self.app_data) {
            for name in ["library", "state", "cache", "temp"] {
                protect_private_dir(&self.app_data.join(name))?;
            }
        }
        for root in &self.libraries {
            let (cache, packs, common) = (
                self.downloads_of(root),
                self.packs_of(root),
                self.common_of(root),
            );
            // A library whose disk is away is left out until it is back.
            let made = root.is_absolute()
                && root.is_dir()
                && ensure_dir(&cache)
                    .and_then(|()| ensure_dir(&packs))
                    .and_then(|()| ensure_dir(&common))
                    .is_ok();
            if made {
                paths.libraries.push(root.clone());
                paths.caches.push(cache);
                paths.packs.push(packs);
                paths.common.push(common);
            }
        }
        Ok(paths)
    }
}

/// Saves live in `<app data>\saves`. Documents is no place for them: it is
/// often redirected into OneDrive, whose folders are reparse points, and the
/// sandbox refuses every reparse point in the paths it grants (an ACL would
/// reach through a link). A `Documents\DODGED\saves` folder made by an
/// earlier build stays in use: saves are never moved silently.
fn saves_root(app_data: &Path, documents: Option<&Path>) -> PathBuf {
    documents
        .map(|documents| documents.join("DODGED").join("saves"))
        .filter(|earlier| earlier.is_dir())
        .unwrap_or_else(|| app_data.join("saves"))
}

/// Subdirectories of `app_data` that hold private user/game/launcher data.
/// When `app_data` lives under `C:\Program Files\DODGED`, each of these receives
/// a protected NTFS DACL (`SYSTEM`, `Administrators`, installing user) so
/// `Program Files`'s inherited `ALL APPLICATION PACKAGES (RX)` and `Users (RX)`
/// never leak wallet, state, saves or games across AppContainer sandboxes.
/// Top-level `dodged.exe`, `versions\`, `runtime\` and `licenses\` keep
/// inherited `RX` so `DODGED.Net` can execute `dodged.exe` and WebView2 can
/// load `WebView2Loader.dll`.
pub const PRIVATE_SUBDIRS: &[&str] = &[
    "library",
    "saves",
    "state",
    "wallet",
    "cache",
    "publish",
    "temp",
    "webview",
    "local-games",
];

fn under_program_files(path: &Path) -> bool {
    std::env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .is_some_and(|pf| crate::libraries::inside(path, &pf))
}

fn current_user_sid() -> Result<String> {
    use std::ptr;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, LocalFree},
        Security::{
            Authorization::ConvertSidToStringSidW, GetTokenInformation, TokenUser, TOKEN_QUERY,
            TOKEN_USER,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    unsafe {
        let mut token = ptr::null_mut();
        ensure!(
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) != 0,
            "Cannot identify current user SID"
        );
        let mut needed = 0u32;
        GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
        let mut buf = vec![0usize; (needed as usize).div_ceil(std::mem::size_of::<usize>())];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        );
        CloseHandle(token);
        ensure!(ok != 0 && needed > 0, "Cannot read current user SID");
        let user = &*(buf.as_ptr().cast::<TOKEN_USER>());
        let mut wide_sid = ptr::null_mut();
        ensure!(
            ConvertSidToStringSidW(user.User.Sid, &mut wide_sid) != 0 && !wide_sid.is_null(),
            "Cannot encode current user SID"
        );
        let mut len = 0usize;
        while *wide_sid.add(len) != 0 {
            len += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(wide_sid, len));
        LocalFree(wide_sid.cast());
        Ok(sid)
    }
}

fn dacl_is_protected(path_wide: &[u16]) -> Result<bool> {
    use std::ptr;
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT},
            GetSecurityDescriptorControl, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
            SE_DACL_PROTECTED,
        },
    };
    unsafe {
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        let code = GetNamedSecurityInfoW(
            path_wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut sd,
        );
        ensure!(
            code == 0,
            "Cannot read directory security descriptor (Windows error {code})"
        );
        let mut control = 0u16;
        let mut revision = 0u32;
        let ok = GetSecurityDescriptorControl(sd, &mut control, &mut revision);
        LocalFree(sd.cast());
        ensure!(ok != 0, "Cannot inspect directory DACL control flags");
        Ok(control & SE_DACL_PROTECTED != 0)
    }
}

/// Locks a private data directory with a protected NTFS DACL granting full
/// control only to `SYSTEM`, `Administrators`, and `sid` — stripping inherited
/// `Users` and `ALL APPLICATION PACKAGES` read rights from `Program Files`.
/// O(1) no-op if `SE_DACL_PROTECTED` is already set.
pub fn protect_private_dir_for_sid(path: &Path, sid: &str) -> Result<()> {
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SetNamedSecurityInfoW,
                SE_FILE_OBJECT,
            },
            GetSecurityDescriptorDacl, DACL_SECURITY_INFORMATION,
            PROTECTED_DACL_SECURITY_INFORMATION,
        },
    };
    reject_link(path)?;
    let mut path_wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    if dacl_is_protected(&path_wide)? {
        return Ok(());
    }
    let sddl = format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{sid})");
    let sddl_wide: Vec<u16> = OsStr::new(&sddl).encode_wide().chain(Some(0)).collect();
    unsafe {
        let mut descriptor = ptr::null_mut();
        ensure!(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide.as_ptr(),
                1,
                &mut descriptor,
                ptr::null_mut(),
            ) != 0,
            "Cannot create protected directory DACL"
        );
        let mut present = 0;
        let mut defaulted = 0;
        let mut dacl = ptr::null_mut();
        let dacl_ok = GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted);
        if dacl_ok == 0 || present == 0 {
            LocalFree(descriptor);
            anyhow::bail!("Cannot obtain protected directory DACL");
        }
        let code = SetNamedSecurityInfoW(
            path_wide.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl,
            ptr::null_mut(),
        );
        LocalFree(descriptor);
        ensure!(
            code == 0,
            "Cannot protect private directory {} (Windows error {code})",
            path.display()
        );
    }
    Ok(())
}

/// Same as [`protect_private_dir_for_sid`] for the current process user.
pub fn protect_private_dir(path: &Path) -> Result<()> {
    reject_link(path)?;
    use std::os::windows::ffi::OsStrExt;
    let path_wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    if dacl_is_protected(&path_wide)? {
        return Ok(());
    }
    let sid = current_user_sid()?;
    protect_private_dir_for_sid(path, &sid)
}

/// A symbolic link or any reparse point at `path` is refused (the rule lives
/// in `dodged_package::link_free`).
pub(crate) fn reject_link(path: &Path) -> Result<()> {
    dodged_package::link_free(path).map(drop)
}

pub(crate) fn ensure_dir(path: &Path) -> Result<()> {
    // Inspect each existing ancestor before create_dir_all, including a redirected cache parent.
    for component in path.ancestors() {
        reject_link(component)?;
    }
    fs::create_dir_all(path)
        .with_context(|| format!("Cannot create directory {}", path.display()))?;
    ensure!(
        fs::metadata(path)?.is_dir(),
        "Expected directory: {}",
        path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The role gets the store of every library whose folder is there, in
    /// the order of the settings; one whose disk is away is left out.
    #[test]
    fn the_network_role_gets_every_present_library() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut paths = Paths::for_test(temp.path());
        paths.library = paths.app_data.join("library");
        let (first, away, second) = (
            temp.path().join("D").join("DODGEDLibrary"),
            temp.path().join("E").join("Games"),
            temp.path().join("F").join("Games"),
        );
        fs::create_dir_all(&first)?;
        fs::create_dir_all(&second)?;
        paths.libraries = vec![first.clone(), away, second.clone()];
        let role = paths.prepare_network_role()?;
        assert_eq!(role.libraries, [first.clone(), second.clone()]);
        let cache = paths.app_data.join("cache").join("downloads").join("packs");
        assert_eq!(role.caches, [cache, first.join("downloads"), second.join("downloads")]);
        let packs = [paths.library.join("packs"), first.join("packs"), second.join("packs")];
        assert_eq!(role.packs, packs);
        let common = [
            paths.library.join("common"),
            first.join("common"),
            second.join("common"),
        ];
        assert_eq!(role.common, common);
        assert!(role
            .caches
            .iter()
            .chain(&role.packs)
            .chain(&role.common)
            .all(|dir| dir.is_dir()));
        // An installed pack is found in whichever library holds it.
        fs::write(second.join("packs").join(format!("{}.pack", "07".repeat(32))), b"x")?;
        let seventh = second.join("packs").join(format!("{}.pack", "07".repeat(32)));
        assert_eq!(paths.pack_file(&[7; 32]), seventh);
        assert_eq!(paths.pack_file(&[8; 32]).parent(), Some(paths.library_packs().as_path()));
        Ok(())
    }

    /// A5: a new installation keeps saves beside its other data, whatever
    /// Documents is; saves of an earlier build stay where they are.
    #[test]
    fn saves_stay_in_documents_only_where_an_earlier_build_left_them() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let app_data = temp.path().join("local").join("DODGED");
        let documents = temp.path().join("OneDrive").join("Documents");
        let fresh = app_data.join("saves");
        assert_eq!(saves_root(&app_data, None), fresh);
        assert_eq!(saves_root(&app_data, Some(&documents)), fresh);
        fs::create_dir_all(documents.join("DODGED"))?;
        assert_eq!(saves_root(&app_data, Some(&documents)), fresh);
        let earlier = documents.join("DODGED").join("saves");
        fs::create_dir(&earlier)?;
        fs::write(earlier.join("progress.bin"), b"player progress")?;
        assert_eq!(saves_root(&app_data, Some(&documents)), earlier);
        assert_eq!(fs::read(earlier.join("progress.bin"))?, b"player progress");
        Ok(())
    }

    #[test]
    fn protect_private_dir_sets_protected_dacl_and_is_idempotent() -> Result<()> {
        use std::os::windows::ffi::OsStrExt;
        let temp = tempfile::tempdir()?;
        let private = temp.path().join("private-data");
        fs::create_dir_all(&private)?;
        let wide: Vec<u16> = private.as_os_str().encode_wide().chain(Some(0)).collect();
        assert!(!dacl_is_protected(&wide)?);
        protect_private_dir(&private)?;
        assert!(dacl_is_protected(&wide)?);
        // Second call is an O(1) no-op and keeps the folder writable by this user.
        protect_private_dir(&private)?;
        fs::write(private.join("probe.txt"), b"ok")?;
        assert_eq!(fs::read(private.join("probe.txt"))?, b"ok");
        Ok(())
    }
}
