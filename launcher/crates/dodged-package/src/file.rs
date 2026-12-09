//! The one atomic write of a file, shared by `dodged-core`, `dodged-net` and
//! the application, and its link check: the crate's only I/O.

use anyhow::{ensure, Context, Result};
use std::{
    fs,
    io::Write,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

/// Atomic replace of the file at `path` by `bytes`. A symbolic link, a
/// junction or another reparse point, or anything but a regular file at
/// `path` is refused. The bytes go to a synced temporary file of this writer
/// alone beside it, which is then renamed over `path`: two writers of one
/// file never write through each other, and a crash never leaves it short.
pub fn replace_file(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(meta) = link_free(path)? {
        ensure!(meta.is_file(), "Expected regular file: {}", path.display());
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut name = path
        .file_name()
        .with_context(|| format!("No file name: {}", path.display()))?
        .to_owned();
    let unique = NEXT.fetch_add(1, Ordering::Relaxed);
    name.push(format!(".{}-{unique}.tmp", std::process::id()));
    let temporary = path.with_file_name(name);
    let written = (|| {
        // `create_new` never opens through a link left at the name.
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written.with_context(|| format!("Cannot atomically replace {}", path.display()))
}

/// The metadata of `path` itself (`None` when there is nothing), refusing a
/// symbolic link and, on Windows, any reparse point (a junction included).
pub fn link_free(path: &Path) -> Result<Option<fs::Metadata>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("Cannot inspect {}", path.display()))
        }
    };
    ensure!(
        !meta.file_type().is_symlink(),
        "Path must not be a symbolic link: {}",
        path.display()
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Path must not be a reparse point: {}",
            path.display()
        );
    }
    Ok(Some(meta))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An ordinary write creates the file, replaces it whole and leaves no
    /// temporary file beside it.
    #[test]
    fn replace_file_writes_and_replaces() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("node.key");
        replace_file(&path, b"first").unwrap();
        replace_file(&path, b"second").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second");
        let names: Vec<_> = fs::read_dir(root.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["node.key"]);
    }

    /// A junction (a link to a folder that needs no right to make symbolic
    /// links) or a symbolic link at the path is refused and what it points
    /// to stays untouched; a folder is refused too.
    #[test]
    fn replace_file_refuses_links_and_folders() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("kept"), b"kept").unwrap();

        let junction = root.path().join("junction.key");
        link_folder(&junction, &target);
        let refused = replace_file(&junction, b"x").unwrap_err().to_string();
        assert!(
            refused.contains("reparse point") || refused.contains("symbolic link"),
            "{refused}"
        );
        assert_eq!(fs::read(target.join("kept")).unwrap(), b"kept");

        // A symbolic link to a file needs a right Windows gives only to some
        // accounts; where it cannot be made, the junction above stands.
        let file = root.path().join("real.key");
        fs::write(&file, b"real").unwrap();
        let symlink = root.path().join("symlink.key");
        if file_symlink(&file, &symlink) {
            let refused = replace_file(&symlink, b"x").unwrap_err().to_string();
            assert!(refused.contains("symbolic link"), "{refused}");
            assert_eq!(fs::read(&file).unwrap(), b"real");
            assert!(fs::symlink_metadata(&symlink)
                .unwrap()
                .file_type()
                .is_symlink());
        }

        let folder = root.path().join("folder.key");
        fs::create_dir(&folder).unwrap();
        let refused = replace_file(&folder, b"x").unwrap_err().to_string();
        assert!(refused.contains("regular file"), "{refused}");
        assert!(folder.is_dir());
    }

    /// `mklink /J link target` on Windows; a symbolic link elsewhere.
    fn link_folder(link: &Path, target: &Path) {
        #[cfg(windows)]
        {
            let native = |path: &Path| path.display().to_string().replace('/', "\\");
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .args([native(link), native(target)])
                .output()
                .unwrap();
            assert!(made.status.success(), "mklink /J: {made:?}");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    fn file_symlink(target: &Path, link: &Path) -> bool {
        #[cfg(windows)]
        return std::os::windows::fs::symlink_file(target, link).is_ok();
        #[cfg(unix)]
        return std::os::unix::fs::symlink(target, link).is_ok();
    }
}
