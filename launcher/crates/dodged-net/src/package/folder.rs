//! Safe reads of the publisher's folder: directory names are pinned until
//! the operation completes, links and reparse points are rejected, a file
//! stays inside the payload root and is checked by its size and hash.

use anyhow::{ensure, Context, Result};
use dodged_package::ObjectRef;
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

/// The packer's walk of the author's folder: files are bounded by the
/// protocol, directories by this tool.
pub(super) const MAX_FOLDER_ENTRIES: usize = 4 * dodged_package::MAX_FILES;

/// Keep directory names fixed until the operation completes. Windows pins use
/// the same deny-delete sharing as the launcher's original-input pins. Other
/// platforms still reject links, but cannot promise Windows rename blocking.
#[derive(Debug, Default)]
pub(super) struct DirectoryPins {
    handles: Vec<File>,
    paths: std::collections::HashSet<PathBuf>,
}

impl DirectoryPins {
    pub(super) fn ancestors(&mut self, directory: &Path) -> Result<()> {
        let absolute = std::path::absolute(directory)?;
        for path in absolute.ancestors().collect::<Vec<_>>().into_iter().rev() {
            self.pin(path)?;
        }
        Ok(())
    }

    pub(super) fn relative_parent(&mut self, root: &Path, relative: &str) -> Result<()> {
        dodged_package::validate_relative_path(relative)?;
        let mut directory = root.to_path_buf();
        let mut parts = relative.split('/').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_some() {
                directory.push(part);
                self.pin(&directory)?;
            }
        }
        Ok(())
    }

    pub(super) fn pin(&mut self, directory: &Path) -> Result<()> {
        if self.paths.contains(directory) {
            return Ok(());
        }
        ensure!(
            self.handles.len() < MAX_FOLDER_ENTRIES,
            "too many publisher directories"
        );
        reject_publisher_link(directory)?;
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::*;
            options
                .access_mode(FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
        }
        let handle = options
            .open(directory)
            .with_context(|| format!("pin publisher directory {}", directory.display()))?;
        ensure!(
            handle.metadata()?.is_dir(),
            "publisher parent is not a directory"
        );
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::*;
            let mut info = unsafe { std::mem::zeroed() };
            ensure!(
                unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } != 0,
                "publisher directory information: {}",
                std::io::Error::last_os_error()
            );
            ensure!(
                info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
                    && info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0,
                "publisher directory is a reparse point or not a directory"
            );
        }
        self.paths.insert(directory.to_path_buf());
        self.handles.push(handle);
        Ok(())
    }
}

pub(super) fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "descriptor exceeds {limit} bytes"
    );
    Ok(bytes)
}

pub(super) fn publisher_file(root: &Path, relative: &str) -> Result<PathBuf> {
    dodged_package::validate_relative_path(relative)?;
    let mut path = root.to_path_buf();
    for component in relative.split('/') {
        path.push(component);
        reject_publisher_link(&path)?;
    }
    ensure!(
        path.is_file() && path.canonicalize()?.starts_with(root),
        "publisher file is outside payload root"
    );
    Ok(path)
}

pub(super) fn reject_publisher_link(path: &Path) -> Result<()> {
    dodged_package::link_free(path)?
        .with_context(|| format!("publisher file {}", path.display()))?;
    Ok(())
}

pub(super) fn check_file(path: &Path, expected: ObjectRef) -> Result<()> {
    check_file_into(path, expected, None)
}

pub(super) fn open_publisher_file(path: &Path) -> Result<File> {
    reject_publisher_link(path)?;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options
        .open(path)
        .with_context(|| format!("read publisher file {}", path.display()))?;
    ensure!(
        file.metadata()?.is_file(),
        "publisher input is not a regular file"
    );
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;
        let mut info = unsafe { std::mem::zeroed() };
        ensure!(
            unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } != 0,
            "publisher file information: {}",
            std::io::Error::last_os_error()
        );
        ensure!(
            info.dwFileAttributes & 0x400 == 0 && info.nNumberOfLinks == 1,
            "publisher file is a reparse point or hard link"
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            file.metadata()?.nlink() == 1,
            "publisher file is a hard link"
        );
    }
    Ok(file)
}

pub(super) fn check_file_into(
    path: &Path,
    expected: ObjectRef,
    mut pack: Option<&mut blake3::Hasher>,
) -> Result<()> {
    let file = open_publisher_file(path)?;
    ensure!(
        file.metadata()?.len() == expected.size,
        "publisher file size mismatch: {}",
        path.display()
    );
    let mut hash = blake3::Hasher::new();
    let mut input = file.take(expected.size + 1);
    let mut buffer = [0u8; 128 * 1024];
    let mut read = 0u64;
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        read += count as u64;
        hash.update(&buffer[..count]);
        if let Some(pack) = pack.as_deref_mut() {
            pack.update(&buffer[..count]);
        }
    }
    ensure!(
        read == expected.size && hash.finalize().as_bytes() == &expected.blake3,
        "publisher file hash mismatch: {}",
        path.display()
    );
    Ok(())
}
