//! Scoped, per-SID ACL entries. Removal edits the *current* DACL and preserves
//! entries added for other live games. We never restore a whole stale DACL.

use super::{check, invalid, wide};
use std::{
    collections::HashMap,
    fs::{self, File},
    io,
    mem::{size_of, zeroed},
    os::windows::{
        fs::MetadataExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Component, Path, PathBuf, Prefix},
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex, OnceLock,
    },
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
};

#[derive(Clone, Eq, PartialEq, Hash)]
struct Key {
    volume: u32,
    index: u64,
    ace: Vec<u8>,
}
struct Entry {
    references: usize,
}
fn entries() -> &'static Mutex<HashMap<Key, Entry>> {
    static ENTRIES: OnceLock<Mutex<HashMap<Key, Entry>>> = OnceLock::new();
    ENTRIES.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) struct Lease {
    file: File,
    keys: Vec<Key>,
    keep_on_drop: bool,
}

/// A hard link, junction, symlink or other reparse point inside a sandbox
/// directory: the entry that refuses the launch. An ACL would reach through
/// it to a file outside the directory.
#[derive(Debug)]
pub struct LinkedEntry(pub PathBuf);
impl std::fmt::Display for LinkedEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "link or reparse point in a sandbox directory: {}",
            self.0.display()
        )
    }
}
impl std::error::Error for LinkedEntry {}

/// The entry named by a refused launch, when a link was the reason.
pub fn linked_entry(error: &io::Error) -> Option<&Path> {
    let entry = error.get_ref()?.downcast_ref::<LinkedEntry>()?;
    Some(&entry.0)
}
fn linked(path: PathBuf) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, LinkedEntry(path))
}
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Access {
    Code,
    Data,
    SharedData,
    Writable,
}
impl Lease {
    pub(super) fn grant(
        path: &Path,
        sid: PSID,
        access: Access,
        cancel: Option<&AtomicBool>,
    ) -> io::Result<Self> {
        validate_path(path)?;
        let directory = path.is_dir();
        // An inheritable entry stays on a directory: removing it would walk
        // the whole tree again after every launch.
        let keep_on_drop = directory;
        // Installed launcher files normally inherit ALL APPLICATION PACKAGES RX
        // from Program Files. Use those existing rights without requiring the
        // unelevated launcher to rewrite an administrator-owned DACL. Keep the
        // immutable pin; CreateProcess and token verification remain authoritative.
        if access == Access::Code && !directory {
            let (file, info) = open_pinned_info(path, false, false)?;
            if info.nNumberOfLinks != 1 {
                return Err(invalid("hard-linked sandbox file"));
            }
            if common_code_access(&read_acl(&file)?)? {
                return Ok(Self {
                    file,
                    keys: Vec::new(),
                    keep_on_drop: false,
                });
            }
        }
        let (file, info) = open_pinned_info(path, true, directory)?;
        if !directory && info.nNumberOfLinks != 1 {
            return Err(invalid("hard-linked sandbox file"));
        }
        let mask = match access {
            Access::Code => FILE_GENERIC_READ | FILE_GENERIC_EXECUTE,
            Access::Data | Access::SharedData => FILE_GENERIC_READ,
            Access::Writable => FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE | FILE_DELETE_CHILD,
        };
        let flags = if directory {
            OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
        } else {
            0
        };
        let mut grants = vec![allowed_ace(sid, mask, flags as u8)?];
        if access != Access::Code && directory {
            // FILE_TRAVERSE shares a bit with FILE_EXECUTE. Inherit this entry
            // on directories only; never grant execute access to data/save files.
            grants.push(allowed_ace(
                sid,
                FILE_TRAVERSE,
                CONTAINER_INHERIT_ACE as u8,
            )?);
        }
        // Only walk a directory subtree when we actually need to add an
        // inheritable ACE via `write_acl` (`SetSecurityInfo`), which is the
        // operation that would propagate permissions through a hard link or
        // junction. When every required ACE is already present on the pinned
        // directory, `write_acl` is not called, so repeat launches do not walk
        // hundreds of thousands of cached files.
        let mut validated_tree = !directory;
        if directory {
            let initial_aces = read_acl(&file)?;
            let needs_write = grants
                .iter()
                .any(|ace| !initial_aces.iter().any(|existing| existing == ace));
            if needs_write {
                validate_tree(path, cancel)?;
                validated_tree = true;
            }
        }
        let mut lease = Self {
            file,
            keys: Vec::new(),
            keep_on_drop,
        };
        let mut entries = entries()
            .lock()
            .map_err(|_| invalid("sandbox ACL lock poisoned"))?;
        let mut current_aces = None;
        let mut acl_dirty = false;
        for ace in grants {
            let key = Key {
                volume: info.dwVolumeSerialNumber,
                index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
                ace,
            };
            if let Some(entry) = entries.get_mut(&key) {
                entry.references += 1;
            } else {
                let aces = match &mut current_aces {
                    Some(aces) => aces,
                    None => current_aces.insert(read_acl(&lease.file)?),
                };
                if !aces.iter().any(|ace| ace == &key.ace) {
                    // Explicit allows follow explicit denies and precede inherited
                    // entries. Preserve the ordering of all existing entries.
                    let position = aces
                        .iter()
                        .position(|ace| ace[1] & INHERITED_ACE as u8 != 0)
                        .unwrap_or(aces.len());
                    aces.insert(position, key.ace.clone());
                    acl_dirty = true;
                }
                // These exact per-profile entries are launcher-owned, including
                // a leftover entry from a previous launcher crash.
                entries.insert(key.clone(), Entry { references: 1 });
            }
            lease.keys.push(key);
        }
        if acl_dirty {
            if !validated_tree {
                // Defensive guard if an external process stripped the ACE
                // between our unlocked read and acquiring `entries`.
                validate_tree(path, cancel)?;
            }
            if let Some(aces) = &current_aces {
                write_acl(&lease.file, aces)?;
            }
        }
        drop(entries);
        Ok(lease)
    }
}

fn common_code_access(aces: &[Vec<u8>]) -> io::Result<bool> {
    let common = super::LocalSid::parse("S-1-15-2-1")?;
    let mut allowed = 0u32;
    for ace in aces {
        // Be conservative about denied, conditional or object-specific ACEs.
        // A simple allow is not evidence that a later denial is ineffective.
        if ace.first() != Some(&0) || ace.len() < 8 {
            return Ok(false);
        }
        if ace[1] & INHERIT_ONLY_ACE as u8 != 0 {
            continue;
        }
        let sid_bytes = &ace[8..];
        if sid_bytes.len() < 8 || 8 + 4 * usize::from(sid_bytes[1]) != sid_bytes.len() {
            return Err(invalid("invalid sandbox resource SID length"));
        }
        unsafe {
            let sid = ace.as_ptr().add(8) as PSID;
            if IsValidSid(sid) == 0 || GetLengthSid(sid) as usize != ace.len() - 8 {
                return Err(invalid("invalid sandbox resource SID"));
            }
            if EqualSid(sid, common.0) != 0 {
                let mut mask = u32::from_le_bytes(ace[4..8].try_into().unwrap());
                let mapping = GENERIC_MAPPING {
                    GenericRead: FILE_GENERIC_READ,
                    GenericWrite: FILE_GENERIC_WRITE,
                    GenericExecute: FILE_GENERIC_EXECUTE,
                    GenericAll: FILE_ALL_ACCESS,
                };
                MapGenericMask(&mut mask, &mapping);
                allowed |= mask;
            }
        }
    }
    let required = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;
    Ok(allowed & required == required)
}
impl Drop for Lease {
    fn drop(&mut self) {
        let Ok(mut entries) = entries().lock() else {
            return;
        };
        let mut to_remove = Vec::new();
        for key in &self.keys {
            let Some(entry) = entries.get_mut(key) else {
                continue;
            };
            entry.references -= 1;
            if entry.references != 0 {
                continue;
            }
            if self.keep_on_drop {
                entries.remove(key);
                continue;
            }
            to_remove.push(key.clone());
        }
        if to_remove.is_empty() {
            return;
        }
        let result = (|| {
            let mut aces = read_acl(&self.file)?;
            let mut changed = false;
            for key in &to_remove {
                if let Some(position) = aces.iter().position(|ace| ace == &key.ace) {
                    aces.remove(position);
                    changed = true;
                }
            }
            if changed {
                write_acl(&self.file, &aces)?;
            }
            Ok::<_, io::Error>(())
        })();
        match result {
            Ok(()) => {
                for key in &to_remove {
                    entries.remove(key);
                }
            }
            // Keep refs=0 so the next grant/release retries the cleanup.
            Err(error) => eprintln!("sandbox ACL lease cleanup failed: {error}"),
        }
    }
}

pub(super) fn validate_path(path: &Path) -> io::Result<()> {
    if !path.is_absolute() || path.components().count() < 3 {
        return Err(invalid("sandbox root must be an absolute local child path"));
    }
    for component in path.components() {
        match component {
            Component::Prefix(prefix)
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) => {}
            Component::Prefix(_) | Component::ParentDir => {
                return Err(invalid("device, UNC or parent sandbox path"))
            }
            Component::Normal(value)
                if value == "." || value == ".." || value.to_string_lossy().contains(':') =>
            {
                return Err(invalid("relative or alternate stream sandbox path"))
            }
            _ => {}
        }
    }
    for ancestor in path.ancestors() {
        let metadata = fs::symlink_metadata(ancestor)?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid("reparse point in sandbox path"));
        }
    }
    Ok(())
}

fn cancelled(cancel: Option<&AtomicBool>) -> io::Result<()> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "game operation cancelled",
        ));
    }
    Ok(())
}

/// Checks every descendant of `root`: a link or reparse point at any depth
/// refuses the whole tree and names the entry ([`LinkedEntry`]). Nothing
/// stays open: the files a launch must keep unchanged are pinned by whoever
/// verified their bytes, and the child may open its own data exclusively.
fn validate_tree(root: &Path, cancel: Option<&AtomicBool>) -> io::Result<()> {
    let mut pending = vec![root.to_owned()];
    let mut files = Vec::new();
    while let Some(directory) = pending.pop() {
        cancelled(cancel)?;
        for entry in fs::read_dir(directory)? {
            cancelled(cancel)?;
            let entry = entry?;
            let metadata = entry.metadata()?;
            let path = entry.path();
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(linked(path));
            }
            if metadata.is_dir() {
                pending.push(path);
            } else if !metadata.is_file() {
                return Err(linked(path));
            } else {
                files.push(path);
            }
        }
    }
    if files.len() <= 64 {
        for path in files {
            cancelled(cancel)?;
            if link_count(&path)? != 1 {
                return Err(linked(path));
            }
        }
        return Ok(());
    }
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 8)
        .min(files.len());
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let first_error: Mutex<Option<io::Error>> = Mutex::new(None);
    let files = &files;
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let next = &next;
            let stop = &stop;
            let first_error = &first_error;
            scope.spawn(move || loop {
                if stop.load(Ordering::Acquire) {
                    return;
                }
                if let Err(err) = cancelled(cancel) {
                    stop.store(true, Ordering::Release);
                    let mut slot = first_error
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if slot.is_none() {
                        *slot = Some(err);
                    }
                    return;
                }
                let start = next.fetch_add(32, Ordering::Relaxed);
                if start >= files.len() {
                    return;
                }
                let end = (start + 32).min(files.len());
                for path in &files[start..end] {
                    if stop.load(Ordering::Acquire) {
                        return;
                    }
                    if let Err(err) = cancelled(cancel) {
                        stop.store(true, Ordering::Release);
                        let mut slot = first_error
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if slot.is_none() {
                            *slot = Some(err);
                        }
                        return;
                    }
                    let err = match link_count(path) {
                        Ok(1) => continue,
                        Ok(_) => linked(path.clone()),
                        Err(err) => err,
                    };
                    stop.store(true, Ordering::Release);
                    let mut slot = first_error
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if slot.is_none() {
                        *slot = Some(err);
                    }
                    return;
                }
            });
        }
    });
    if let Some(err) = first_error
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        return Err(err);
    }
    Ok(())
}

/// The number of names of the file at `path`; a reparse point counts as a
/// link. Only an open handle tells it; an attribute-only open shares the file
/// with every other open, so a running process never blocks the check.
fn link_count(path: &Path) -> io::Result<u32> {
    let name = verbatim_wide(path)?;
    unsafe {
        let handle = CreateFileW(
            name.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let info = information(&File::from_raw_handle(handle as _))?;
        let plain =
            info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) == 0;
        Ok(if plain { info.nNumberOfLinks } else { 0 })
    }
}

/// Removes the explicit entries of `sid` from the directory `path`; Windows
/// then drops the copies its descendants inherited.
pub(super) fn revoke(path: &Path, sid: PSID) -> io::Result<()> {
    validate_path(path)?;
    let (file, _) = open_pinned_info(path, true, true)?;
    let sid = unsafe {
        if IsValidSid(sid) == 0 {
            return Err(invalid("invalid sandbox SID"));
        }
        std::slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize)
    };
    let mut aces = read_acl(&file)?;
    let before = aces.len();
    // ACE_HEADER and ACCESS_MASK, then the SID (see `allowed_ace`).
    aces.retain(|ace| {
        ace[0] != 0 || ace[1] & INHERITED_ACE as u8 != 0 || ace.get(8..) != Some(sid)
    });
    if aces.len() != before {
        write_acl(&file, &aces)?;
    }
    Ok(())
}

/// Recomputes inherited NTFS DACL entries on `path` from its current parent
/// directory (clearing explicit ACEs and enabling DACL inheritance).
///
/// On Windows NTFS, `std::fs::rename` within the same volume preserves the
/// source file's DACL instead of inheriting the destination directory's entries
/// (such as a sandbox AppContainer grant). Calling this after moving a file
/// into a sandbox directory gives it the same inherited permissions as a newly
/// created file there.
pub fn inherit_parent_acl(path: &Path) -> io::Result<()> {
    validate_path(path)?;
    let mut name = wide(path.as_os_str())?;
    let mut storage = vec![0u32; size_of::<ACL>().div_ceil(size_of::<u32>())];
    unsafe {
        let acl = storage.as_mut_ptr().cast::<ACL>();
        check(InitializeAcl(acl, size_of::<ACL>() as u32, ACL_REVISION_DS))?;
        let code = SetNamedSecurityInfoW(
            name.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | UNPROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            acl,
            null_mut(),
        );
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
    }
    Ok(())
}

#[cfg(test)]
fn open_pinned(path: &Path, acl_write: bool, directory: bool) -> io::Result<File> {
    open_pinned_info(path, acl_write, directory).map(|(file, _)| file)
}

fn verbatim_wide(path: &Path) -> io::Result<Vec<u16>> {
    let mut raw = wide(path.as_os_str())?;
    for unit in &mut raw {
        if *unit == b'/' as u16 {
            *unit = b'\\' as u16;
        }
    }
    if matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_))
    ) {
        let mut prefixed = Vec::with_capacity(raw.len() + 4);
        prefixed.extend_from_slice(&[b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16]);
        prefixed.extend_from_slice(&raw);
        return Ok(prefixed);
    }
    Ok(raw)
}

fn open_pinned_info(
    path: &Path,
    acl_write: bool,
    directory: bool,
) -> io::Result<(File, BY_HANDLE_FILE_INFORMATION)> {
    let name = verbatim_wide(path)?;
    unsafe {
        // Attribute-only opens do not participate in Windows data sharing checks.
        // A data-read open makes the omitted FILE_SHARE_WRITE/DELETE actually
        // protect verified file bytes for the lifetime of this lease.
        let rights = FILE_READ_ATTRIBUTES
            | READ_CONTROL
            | FILE_READ_DATA // FILE_LIST_DIRECTORY for directory pins.
            | if acl_write { WRITE_DAC } else { 0 };
        let share = FILE_SHARE_READ | if directory { FILE_SHARE_WRITE } else { 0 };
        let handle = CreateFileW(
            name.as_ptr(),
            rights,
            share,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let file = File::from_raw_handle(handle as _);
        let info = information(&file)?;
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        {
            return Err(invalid("sandbox object changed during validation"));
        }
        Ok((file, info))
    }
}

fn information(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    unsafe {
        let mut info = zeroed();
        check(GetFileInformationByHandle(
            file.as_raw_handle() as _,
            &mut info,
        ))?;
        Ok(info)
    }
}

fn allowed_ace(sid: PSID, mask: u32, flags: u8) -> io::Result<Vec<u8>> {
    unsafe {
        if IsValidSid(sid) == 0 {
            return Err(invalid("invalid sandbox SID"));
        }
        let bytes = GetLengthSid(sid) as usize;
        let size = 8 + bytes; // ACE_HEADER + ACCESS_MASK + SID
        let mut ace = vec![0u8; size];
        ace[0] = 0; // ACCESS_ALLOWED_ACE_TYPE
        ace[1] = flags;
        ace[2..4].copy_from_slice(&(size as u16).to_le_bytes());
        ace[4..8].copy_from_slice(&mask.to_le_bytes());
        std::ptr::copy_nonoverlapping(sid.cast::<u8>(), ace.as_mut_ptr().add(8), bytes);
        Ok(ace)
    }
}

fn read_acl(file: &File) -> io::Result<Vec<Vec<u8>>> {
    unsafe {
        let mut acl = null_mut();
        let mut descriptor = null_mut();
        let code = GetSecurityInfo(
            file.as_raw_handle() as _,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        );
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        struct Descriptor(PSECURITY_DESCRIPTOR);
        impl Drop for Descriptor {
            fn drop(&mut self) {
                unsafe {
                    LocalFree(self.0);
                }
            }
        }
        let _descriptor = Descriptor(descriptor);
        if acl.is_null() || IsValidAcl(acl) == 0 {
            return Err(invalid("sandbox resource must have a valid non-null DACL"));
        }
        let mut result = Vec::new();
        for index in 0..(*acl).AceCount {
            let mut ace = null_mut();
            check(GetAce(acl, u32::from(index), &mut ace))?;
            let header = &*ace.cast::<ACE_HEADER>();
            if header.AceSize < 4 {
                return Err(invalid("invalid sandbox resource ACE"));
            }
            result.push(
                std::slice::from_raw_parts(ace.cast::<u8>(), header.AceSize as usize).to_vec(),
            );
        }
        Ok(result)
    }
}

fn write_acl(file: &File, entries: &[Vec<u8>]) -> io::Result<()> {
    let bytes = size_of::<ACL>() + entries.iter().map(Vec::len).sum::<usize>();
    if bytes > u16::MAX as usize {
        return Err(invalid("sandbox ACL exceeds Windows limit"));
    }
    let mut storage = vec![0u32; bytes.div_ceil(size_of::<u32>())];
    unsafe {
        let acl = storage.as_mut_ptr().cast::<ACL>();
        check(InitializeAcl(acl, bytes as u32, ACL_REVISION_DS))?;
        for ace in entries {
            check(AddAce(
                acl,
                ACL_REVISION_DS,
                u32::MAX,
                ace.as_ptr().cast(),
                ace.len() as u32,
            ))?;
        }
        let code = SetSecurityInfo(
            file.as_raw_handle() as _,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            acl,
            null(),
        );
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn existing_common_code_grant_must_cover_rx_without_denies() {
        let common = super::super::LocalSid::parse("S-1-15-2-1").unwrap();
        let rx = allowed_ace(common.0, FILE_GENERIC_READ | FILE_GENERIC_EXECUTE, 0).unwrap();
        assert!(common_code_access(std::slice::from_ref(&rx)).unwrap());
        let read = allowed_ace(common.0, FILE_GENERIC_READ, 0).unwrap();
        assert!(!common_code_access(&[read]).unwrap());
        let inherited_only = allowed_ace(
            common.0,
            FILE_GENERIC_READ | FILE_GENERIC_EXECUTE,
            INHERIT_ONLY_ACE as u8,
        )
        .unwrap();
        assert!(!common_code_access(&[inherited_only]).unwrap());
        let mut deny = rx.clone();
        deny[0] = 1;
        assert!(!common_code_access(&[rx, deny]).unwrap());
    }

    /// A8: the walk has no entry limit, so a hard link or a junction behind
    /// more than 64 entries (the old silent cut-off) still refuses the tree.
    /// S7: the refusal names the entry.
    #[test]
    fn validate_tree_checks_every_descendant() {
        let root = tempfile::tempdir().unwrap();
        for index in 0..70 {
            fs::write(root.path().join(format!("f{index:02}")), b"x").unwrap();
        }
        let deep = root.path().join("z").join("deep");
        fs::create_dir_all(&deep).unwrap();
        validate_tree(root.path(), None).unwrap();
        // The walk keeps nothing open: a file can be opened with no sharing.
        {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(0)
                .open(root.path().join("f00"))
                .unwrap();
        }

        let link = deep.join("link");
        fs::hard_link(root.path().join("f00"), &link).unwrap();
        let error = validate_tree(root.path(), None).unwrap_err();
        // Either name of the linked file refuses the tree.
        let named = linked_entry(&error).expect("hard link");
        assert!(named == link || named == root.path().join("f00"), "{error}");
        fs::remove_file(&link).unwrap();
        validate_tree(root.path(), None).unwrap();

        let target = tempfile::tempdir().unwrap();
        let junction = deep.join("junction");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([&junction, &target.path().to_path_buf()])
            .output()
            .unwrap();
        assert!(made.status.success(), "mklink /J: {made:?}");
        let error = validate_tree(root.path(), None).unwrap_err();
        assert_eq!(linked_entry(&error), Some(junction.as_path()), "{error}");
        fs::remove_dir(&junction).unwrap();
    }

    #[test]
    fn validate_tree_respects_cancel() {
        let root = tempfile::tempdir().unwrap();
        for index in 0..80 {
            fs::write(root.path().join(format!("f{index:03}")), b"x").unwrap();
        }
        let cancel = AtomicBool::new(true);
        let error = validate_tree(root.path(), Some(&cancel)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn grant_skips_tree_walk_when_ace_present_but_validates_before_new_grant() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("saves");
        fs::create_dir(&dir).unwrap();
        let first_sid = super::super::LocalSid::parse("S-1-15-2-1-2-3-4-5-6-11").unwrap();
        let second_sid = super::super::LocalSid::parse("S-1-15-2-1-2-3-4-5-6-12").unwrap();

        // First grant writes the ACE onto `dir`.
        drop(Lease::grant(&dir, first_sid.0, Access::Writable, None).unwrap());

        // Add a hard link afterwards: re-granting the same SID does not touch
        // the DACL (`write_acl` is not called), so it succeeds without walking
        // the directory tree.
        fs::write(dir.join("a.dat"), b"x").unwrap();
        fs::hard_link(dir.join("a.dat"), dir.join("b.dat")).unwrap();
        drop(Lease::grant(&dir, first_sid.0, Access::Writable, None).unwrap());

        // Granting a different SID WOULD write a new inheritable ACE, so
        // `validate_tree` must refuse the hard link before touching the DACL.
        let error = Lease::grant(&dir, second_sid.0, Access::Writable, None)
            .err()
            .expect("new SID grant must refuse hard link");
        assert!(linked_entry(&error).is_some(), "{error}");

        let sid_bytes = unsafe {
            std::slice::from_raw_parts(
                second_sid.0.cast::<u8>(),
                GetLengthSid(second_sid.0) as usize,
            )
        };
        let aces = read_acl(&open_pinned(&dir, false, true).unwrap()).unwrap();
        assert!(
            !aces.iter().any(|ace| ace.get(8..) == Some(sid_bytes)),
            "refused grant must not write ACE"
        );
    }

    /// S5: a finished preparer loses its write entry on the output directory
    /// and on the files it created there; other entries stay.
    #[test]
    fn revoke_removes_the_entries_of_one_sid_from_a_directory_and_its_files() {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("output");
        fs::create_dir(&output).unwrap();
        let acl_of = |path: &Path, directory| {
            read_acl(&open_pinned(path, false, directory).unwrap()).unwrap()
        };
        let original = acl_of(&output, true);
        // Synthetic test SIDs: no installed profile or real account is touched.
        let preparer = super::super::LocalSid::parse("S-1-15-2-1-2-3-4-5-6-7").unwrap();
        let game = super::super::LocalSid::parse("S-1-15-2-7-6-5-4-3-2-1").unwrap();
        drop(Lease::grant(&output, game.0, Access::Data, None).unwrap());
        drop(Lease::grant(&output, preparer.0, Access::Writable, None).unwrap());
        let file = output.join("made-by-preparer.bin");
        fs::write(&file, b"output").unwrap();
        let of = |sid: PSID, aces: &[Vec<u8>]| {
            let sid =
                unsafe { std::slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize) };
            aces.iter().filter(|ace| ace.get(8..) == Some(sid)).count()
        };
        assert_eq!(of(preparer.0, &acl_of(&output, true)), 2);
        assert_eq!(of(preparer.0, &acl_of(&file, false)), 1);
        revoke(&output, preparer.0).unwrap();
        for (path, directory) in [(&output, true), (&file, false)] {
            let aces = acl_of(path, directory);
            assert_eq!(of(preparer.0, &aces), 0, "{}", path.display());
            assert_ne!(of(game.0, &aces), 0, "{}", path.display());
        }
        revoke(&output, game.0).unwrap();
        assert_eq!(acl_of(&output, true), original);
    }

    #[test]
    fn stale_owned_ace_is_reclaimed_after_the_last_lease() {
        let output = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../.work");
        fs::create_dir_all(&output).unwrap();
        let output = fs::canonicalize(output).unwrap();
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = output.join(format!("sandbox-acl-{}-{unique}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = root.join("fixture.txt");
        fs::write(&path, b"own disposable fixture").unwrap();
        // Synthetic test SID: no installed profile or real account is touched.
        let sid = super::super::LocalSid::parse("S-1-15-2-1-2-3-4-5-6-7").unwrap();
        let ace = allowed_ace(sid.0, FILE_GENERIC_READ | FILE_GENERIC_EXECUTE, 0).unwrap();
        let file = open_pinned(&path, true, false).unwrap();
        let original = read_acl(&file).unwrap();
        let mut stale = original.clone();
        stale.insert(0, ace.clone());
        write_acl(&file, &stale).unwrap();
        let a = Lease::grant(&path, sid.0, Access::Code, None).unwrap();
        let b = Lease::grant(&path, sid.0, Access::Code, None).unwrap();
        drop(a);
        assert_eq!(
            read_acl(&file)
                .unwrap()
                .iter()
                .filter(|entry| **entry == ace)
                .count(),
            1
        );
        drop(b);
        let cleaned = read_acl(&file).unwrap();
        assert!(!cleaned.contains(&ace));
        assert!(original.iter().all(|entry| cleaned.contains(entry)));
        drop(file);
        assert_eq!(root.parent(), Some(output.as_path()));
        fs::remove_dir_all(root).unwrap();
    }

    /// Moving a file across folders on the same NTFS volume preserves its old
    /// DACL instead of inheriting the destination directory's AppContainer ACE.
    /// `inherit_parent_acl` must propagate the destination directory's entries
    /// onto the moved file (and onto a pre-existing staging subdirectory).
    #[test]
    fn inherit_parent_acl_grants_destination_sid_after_same_volume_rename() {
        let root = tempfile::tempdir().unwrap();
        let publish = root.path().join("publish");
        let store = root.path().join("packs");
        let staging = store.join("staging");
        fs::create_dir(&publish).unwrap();
        fs::create_dir(&store).unwrap();
        // Create staging before granting the SID on store (cold net-role start).
        fs::create_dir(&staging).unwrap();

        let net_sid = super::super::LocalSid::parse("S-1-15-2-1-2-3-4-5-6-8").unwrap();
        drop(Lease::grant(&store, net_sid.0, Access::Writable, None).unwrap());

        let src = publish.join("sample.pack");
        fs::write(&src, b"pack-bytes").unwrap();
        let dst = staging.join("sample.pack");
        fs::rename(&src, &dst).unwrap();

        let sid_bytes = unsafe {
            std::slice::from_raw_parts(net_sid.0.cast::<u8>(), GetLengthSid(net_sid.0) as usize)
        };
        let has_net = |path: &Path, dir: bool| {
            let aces = read_acl(&open_pinned(path, false, dir).unwrap()).unwrap();
            aces.iter().any(|ace| ace.get(8..) == Some(sid_bytes))
        };

        // Same-volume rename did NOT inherit `store`'s AppContainer grant.
        assert!(!has_net(&dst, false));

        inherit_parent_acl(&staging).unwrap();
        inherit_parent_acl(&dst).unwrap();

        assert!(has_net(&staging, true));
        assert!(has_net(&dst, false));
        // The file remains readable by the launcher itself.
        assert_eq!(fs::read(&dst).unwrap(), b"pack-bytes");
    }

    /// Moving a staged release directory from `runtime/work/` into
    /// `common/<game>/releases/<manifest>` preserves the source DACL on the
    /// directory and its `files/` subtree. Calling `inherit_parent_acl` on the
    /// moved generation propagates `common/`'s read-only SID down to nested
    /// files while preserving an explicit game SID already placed on `files/`.
    #[test]
    fn inherit_parent_acl_on_moved_release_propagates_to_nested_files() {
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("work");
        let common = root.path().join("common");
        let releases = common.join("game").join("releases");
        fs::create_dir_all(&work).unwrap();
        fs::create_dir_all(&releases).unwrap();

        let net_sid = super::super::LocalSid::parse("S-1-15-2-1-2-3-4-5-6-8").unwrap();
        let game_sid = super::super::LocalSid::parse("S-1-15-2-1-2-3-4-5-6-9").unwrap();
        drop(Lease::grant(&common, net_sid.0, Access::Data, None).unwrap());

        let stage = work.join("release-stage");
        let stage_files = stage.join("files");
        fs::create_dir_all(&stage_files).unwrap();
        drop(Lease::grant(&stage_files, game_sid.0, Access::Code, None).unwrap());
        fs::write(stage_files.join("data.bin"), b"payload").unwrap();

        let generation = releases.join("abc123");
        fs::rename(&stage, &generation).unwrap();
        let files = generation.join("files");
        let data = files.join("data.bin");

        let sid_bytes = |sid: PSID| unsafe {
            std::slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize)
        };
        let has_sid = |path: &Path, dir: bool, sid: PSID| {
            let want = sid_bytes(sid);
            let aces = read_acl(&open_pinned(path, false, dir).unwrap()).unwrap();
            aces.iter().any(|ace| ace.get(8..) == Some(want))
        };

        assert!(!has_sid(&data, false, net_sid.0));
        inherit_parent_acl(&generation).unwrap();

        assert!(has_sid(&generation, true, net_sid.0));
        assert!(has_sid(&files, true, net_sid.0));
        assert!(has_sid(&data, false, net_sid.0));
        assert!(has_sid(&files, true, game_sid.0));
        assert!(has_sid(&data, false, game_sid.0));
    }
}
