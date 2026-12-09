//! Перенос пака из кэша роли `net` в библиотеку (§5): размер и BLAKE3
//! сверяются по открытому файлу, файл с жёсткими ссылками не принимается,
//! DACL и rename ставятся по тому же дескриптору, в библиотеке пак read-only.

use crate::paths;
use anyhow::{ensure, Context, Result};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::Path;

use super::PackHash;

/// §5 handoff: opens the sealed cache file share-read/deny-write, hashes it
/// with BLAKE3 on all cores, then, by the same handle, replaces its DACL
/// (inherited from the cache, where the role may write) and renames it into
/// the library read-only. A mismatch leaves the library untouched.
pub fn verify_and_move(
    source: &Path,
    destination: &Path,
    hash: &PackHash,
    size: u64,
) -> Result<()> {
    VerifiedPack::open(source, hash, size, |_| Ok(()))?.commit(destination)
}

/// The verified handle stays pinned between hashing and the short journal
/// commit. Callers can cancel/revalidate their release without holding a lock
/// through disk I/O, without reopening an unverified path before the rename.
pub struct VerifiedPack {
    file: File,
}

impl VerifiedPack {
    pub fn open(
        source: &Path,
        hash: &PackHash,
        size: u64,
        mut checkpoint: impl FnMut(u64) -> Result<()>,
    ) -> Result<Self> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{
            DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ,
            FILE_SHARE_READ, FILE_WRITE_ATTRIBUTES, WRITE_DAC,
        };
        checkpoint(0)?;
        paths::reject_link(source)?;
        let file = OpenOptions::new()
            .read(true)
            .access_mode(FILE_GENERIC_READ | DELETE | FILE_WRITE_ATTRIBUTES | WRITE_DAC)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(source)
            .with_context(|| format!("Пак {} не готов в кэше загрузки", hex::encode(hash)))?;
        let metadata = file.metadata()?;
        ensure!(metadata.is_file(), "Пак должен быть обычным файлом");
        ensure!(
            metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Пак не должен быть reparse point"
        );
        // A second hard link would keep a writable name of the library pack.
        ensure!(
            link_count(&file)? == 1,
            "У пака {} есть другие жёсткие ссылки; файл не перенесён в библиотеку",
            hex::encode(hash)
        );
        ensure!(
            metadata.len() == size,
            "Размер пака {} не совпал с манифестом",
            hex::encode(hash)
        );
        let mut hasher = blake3::Hasher::new();
        let mut buffer = vec![0u8; 1 << 20];
        let mut verified = 0;
        loop {
            let read = (&file).read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update_rayon(&buffer[..read]);
            verified += read as u64;
            checkpoint(verified)?;
        }
        ensure!(
            hasher.finalize().as_bytes() == hash,
            "BLAKE3 пака {} не совпал с манифестом; файл не перенесён в библиотеку",
            hex::encode(hash)
        );
        Ok(Self { file })
    }

    pub fn commit(self, destination: &Path) -> Result<()> {
        set_pack_dacl(&self.file)?;
        rename_handle(&self.file, destination)?;
        let mut permissions = self.file.metadata()?.permissions();
        permissions.set_readonly(true);
        self.file.set_permissions(permissions)?;
        Ok(())
    }
}

/// DACL of an installed pack: full access for its owner (the user of main)
/// and SYSTEM, read only for AppContainers (the `net` role, §7.2). The DACL
/// is protected, so nothing inherited from the cache stays.
const PACK_DACL: &str = "D:P(A;;FA;;;OW)(A;;FA;;;SY)(A;;FR;;;AC)";

fn set_pack_dacl(file: &File) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::{LocalFree, ERROR_SUCCESS},
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SetSecurityInfo,
                SDDL_REVISION_1, SE_FILE_OBJECT,
            },
            GetSecurityDescriptorDacl, DACL_SECURITY_INFORMATION,
            PROTECTED_DACL_SECURITY_INFORMATION,
        },
    };
    let sddl = PACK_DACL.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let mut descriptor = std::ptr::null_mut();
    let (mut present, mut defaulted, mut dacl) = (0, 0, std::ptr::null_mut());
    // SAFETY: the SDDL is NUL-terminated; the descriptor is freed below and
    // the handle is open with WRITE_DAC.
    let result = unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        ) == 0
            || GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted) == 0
        {
            std::io::Error::last_os_error().raw_os_error().unwrap_or(-1) as u32
        } else {
            SetSecurityInfo(
                file.as_raw_handle() as _,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dacl,
                std::ptr::null(),
            )
        }
    };
    unsafe { LocalFree(descriptor) };
    ensure!(
        result == ERROR_SUCCESS,
        "Не удалось закрыть пак на запись: {}",
        std::io::Error::from_raw_os_error(result as i32)
    );
    Ok(())
}

fn link_count(file: &File) -> Result<u32> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileStandardInfo, GetFileInformationByHandleEx, FILE_STANDARD_INFO,
    };
    // SAFETY: a zeroed FILE_STANDARD_INFO is valid and the handle is open.
    let mut info: FILE_STANDARD_INFO = unsafe { std::mem::zeroed() };
    let read = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as _,
            FileStandardInfo,
            std::ptr::addr_of_mut!(info).cast(),
            std::mem::size_of::<FILE_STANDARD_INFO>() as u32,
        )
    };
    ensure!(
        read != 0,
        "Не удалось проверить ссылки пака: {}",
        std::io::Error::last_os_error()
    );
    Ok(info.NumberOfLinks)
}

fn rename_handle(file: &File, destination: &Path) -> Result<()> {
    use std::os::windows::{ffi::OsStrExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FileRenameInfo, SetFileInformationByHandle, FILE_RENAME_INFO,
    };
    let name = destination.as_os_str().encode_wide().collect::<Vec<u16>>();
    let size = std::mem::size_of::<FILE_RENAME_INFO>() + name.len() * 2;
    // Zeroed: ReplaceIfExists = false, RootDirectory = null.
    let mut buffer = vec![0u64; size.div_ceil(8)];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: `buffer` is aligned for FILE_RENAME_INFO and holds the header
    // plus the whole name; the handle stays open for the call.
    let renamed = unsafe {
        (*info).FileNameLength = (name.len() * 2) as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            std::ptr::addr_of_mut!((*info).FileName).cast::<u16>(),
            name.len(),
        );
        SetFileInformationByHandle(
            file.as_raw_handle() as _,
            FileRenameInfo,
            info.cast(),
            size as u32,
        )
    };
    ensure!(
        renamed != 0,
        "Не удалось перенести пак в библиотеку: {}",
        std::io::Error::last_os_error()
    );
    Ok(())
}
