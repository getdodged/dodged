use anyhow::{ensure, Context, Result};
use fs2::FileExt;
use serde::Serialize;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
};

const VAULT_FILE: &str = "vault.json";
const MAX_VAULT: usize = 16 * 1024;

pub(crate) fn reject_links(path: &Path) -> Result<()> {
    for component in path.ancestors() {
        match fs::symlink_metadata(component) {
            Ok(meta) => {
                ensure!(
                    !meta.file_type().is_symlink(),
                    "Wallet path cannot contain symbolic links"
                );
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    ensure!(
                        meta.file_attributes() & 0x400 == 0,
                        "Wallet path cannot contain reparse points"
                    );
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("Cannot inspect wallet path"),
        }
    }
    Ok(())
}

pub(crate) fn prepare_directory(path: &Path) -> Result<()> {
    reject_links(path)?;
    fs::create_dir_all(path).context("Cannot create private wallet directory")?;
    reject_links(path)?;
    ensure!(
        fs::metadata(path)?.is_dir(),
        "Wallet path is not a directory"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(windows)]
    windows_private_directory(path)?;
    Ok(())
}

pub(crate) fn lock(directory: &Path) -> Result<File> {
    reject_links(directory)?;
    let path = directory.join("wallet.lock");
    reject_links(&path)?;
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options
        .open(&path)
        .context("Cannot open wallet operation lock")?;
    ensure!(
        file.metadata()?.is_file(),
        "Wallet operation lock is not a file"
    );
    // Another thread of the launcher holds it only for one short operation
    // (a decryption and a key derivation): wait for it a little instead of
    // failing at once, which callers read as «no account» (22.11, D-1). Never
    // forever: a take that cannot come fails after the wait, as it did.
    let deadline = std::time::Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock_exclusive() {
            Ok(()) => break,
            Err(_) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(error) => {
                return Err(error).context("Another wallet operation is in progress")
            }
        }
    }
    reject_links(&path)?;
    Ok(file)
}

/// How long [`lock`] waits for another wallet operation to end.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

pub(crate) fn read_optional(directory: &Path) -> Result<Option<Vec<u8>>> {
    read_file(directory, VAULT_FILE)
}

/// A bounded private file of the wallet directory (`vault.json`, `device-key.json`).
pub(crate) fn read_file(directory: &Path, name: &str) -> Result<Option<Vec<u8>>> {
    let path = directory.join(name);
    reject_links(&path)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000).share_mode(1); // No follow; FILE_SHARE_READ only while reading.
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("Cannot read wallet vault"),
    };
    ensure!(
        file.metadata()?.is_file() && file.metadata()?.len() <= MAX_VAULT as u64,
        "Wallet vault is not a bounded regular file"
    );
    let mut bytes = Vec::new();
    file.take((MAX_VAULT + 1) as u64).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_VAULT, "Wallet vault exceeds size limit");
    Ok(Some(bytes))
}

fn staged(directory: &Path, vault: &impl Serialize) -> Result<tempfile::NamedTempFile> {
    reject_links(directory)?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(directory).context("Cannot stage encrypted wallet")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    serde_json::to_writer(&mut temporary, vault)?;
    temporary.write_all(b"\n")?;
    ensure!(
        temporary.as_file().metadata()?.len() <= MAX_VAULT as u64,
        "Wallet vault exceeds size limit"
    );
    temporary.as_file().sync_all()?;
    Ok(temporary)
}

pub(crate) fn write_new(directory: &Path, vault: &impl Serialize) -> Result<()> {
    let destination = directory.join(VAULT_FILE);
    reject_links(&destination)?;
    staged(directory, vault)?
        .persist_noclobber(destination)
        .context("A wallet already exists or could not be committed; it was not overwritten")?;
    Ok(())
}

/// Writes or replaces `name` in `directory` atomically (staged, synced,
/// renamed): a private file other than the vault, or the profile state
/// `sdk-session.json`; under the wallet lock.
pub(crate) fn write_file(directory: &Path, name: &str, value: &impl Serialize) -> Result<()> {
    let destination = directory.join(name);
    reject_links(&destination)?;
    staged(directory, value)?
        .persist(destination)
        .context("Could not commit the wallet file")?;
    Ok(())
}

/// Only for authenticated backup-state update, while holding the wallet lock.
pub(crate) fn replace(directory: &Path, vault: &impl Serialize) -> Result<()> {
    let destination = directory.join(VAULT_FILE);
    reject_links(&destination)?;
    ensure!(
        fs::metadata(&destination)?.is_file(),
        "Wallet vault disappeared before backup confirmation"
    );
    staged(directory, vault)?
        .persist(destination)
        .context("Could not commit backup confirmation; previous vault was preserved")?;
    Ok(())
}

#[cfg(windows)]
fn windows_private_directory(path: &Path) -> Result<()> {
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, LocalFree},
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SetNamedSecurityInfoW, SE_FILE_OBJECT,
            },
            GetSecurityDescriptorDacl, GetTokenInformation, TokenUser, DACL_SECURITY_INFORMATION,
            PROTECTED_DACL_SECURITY_INFORMATION, TOKEN_QUERY, TOKEN_USER,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    unsafe {
        let mut token = ptr::null_mut();
        ensure!(
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) != 0,
            "Cannot identify current wallet owner"
        );
        let mut length = 0;
        GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut length);
        let mut data = vec![0usize; (length as usize).div_ceil(std::mem::size_of::<usize>())];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            data.as_mut_ptr().cast(),
            length,
            &mut length,
        );
        CloseHandle(token);
        ensure!(ok != 0, "Cannot read current wallet owner");
        let user = &*(data.as_ptr() as *const TOKEN_USER);
        let mut string_sid = ptr::null_mut();
        ensure!(
            ConvertSidToStringSidW(user.User.Sid, &mut string_sid) != 0,
            "Cannot encode wallet owner"
        );
        let mut sid_length = 0;
        while *string_sid.add(sid_length) != 0 {
            sid_length += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(string_sid, sid_length));
        LocalFree(string_sid.cast());
        let sddl = format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{sid})");
        let sddl: Vec<u16> = OsStr::new(&sddl).encode_wide().chain(Some(0)).collect();
        let mut descriptor = ptr::null_mut();
        ensure!(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut descriptor,
                ptr::null_mut()
            ) != 0,
            "Cannot create private wallet permissions"
        );
        let mut present = 0;
        let mut defaulted = 0;
        let mut dacl = ptr::null_mut();
        let dacl_ok =
            GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted);
        if dacl_ok == 0 || present == 0 {
            LocalFree(descriptor);
            anyhow::bail!("Cannot obtain private wallet permissions");
        }
        let path_wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let result = SetNamedSecurityInfoW(
            path_wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl,
            ptr::null_mut(),
        );
        LocalFree(descriptor);
        ensure!(
            result == 0,
            "Cannot protect wallet directory permissions (Windows error {result})"
        );
    }
    Ok(())
}
