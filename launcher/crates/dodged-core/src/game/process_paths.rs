//! Paths for native process arguments only. Keep canonical paths for all file
//! verification and ACL grants. Some engines reject verbatim paths and still
//! use MAX_PATH internally, so use existing 8.3 directory names when available.

use anyhow::{ensure, Context, Result};
use std::{
    ffi::OsString,
    fs,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path, PathBuf, Prefix},
};
use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

pub(super) fn directory(path: &Path) -> Result<PathBuf> {
    let canonical = fs::canonicalize(path)
        .with_context(|| format!("resolve native process directory {}", path.display()))?;
    ensure!(canonical.is_dir(), "native process path is not a directory");
    ordinary(&short_directory(&canonical).unwrap_or(canonical))
}

pub(super) fn file(path: &Path) -> Result<PathBuf> {
    ensure!(
        path.is_file(),
        "native process file does not exist: {}",
        path.display()
    );
    let parent = path.parent().context("native process file has no parent")?;
    let name = path
        .file_name()
        .context("native process file has no name")?;
    // Unity derives <game>_Data from the executable's basename. Shortening the
    // file itself (e.g. CHERNA~1.exe) would break that lookup.
    Ok(directory(parent)?.join(name))
}

fn short_directory(path: &Path) -> Option<PathBuf> {
    let input: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let capacity = unsafe { GetShortPathNameW(input.as_ptr(), std::ptr::null_mut(), 0) };
    if capacity == 0 {
        return None;
    }
    let mut output = vec![0; capacity as usize];
    let written = unsafe { GetShortPathNameW(input.as_ptr(), output.as_mut_ptr(), capacity) };
    if written == 0 || written >= capacity {
        return None;
    }
    Some(PathBuf::from(OsString::from_wide(
        &output[..written as usize],
    )))
}

/// Rebuild a local absolute path with ordinary backslashes, preserving native
/// UTF-16. UNC/device paths are outside the managed native-game layout.
fn ordinary(path: &Path) -> Result<PathBuf> {
    let mut components = path.components();
    let drive = match components.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => drive,
            _ => anyhow::bail!("native process path must be on a local drive"),
        },
        _ => anyhow::bail!("native process path must be absolute"),
    };
    ensure!(
        matches!(components.next(), Some(Component::RootDir)),
        "native process path must be absolute"
    );
    let mut result = PathBuf::from(format!("{}:\\", char::from(drive)));
    for component in components {
        ensure!(
            matches!(component, Component::Normal(_)),
            "invalid native process path component"
        );
        result.push(component.as_os_str());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_paths_preserve_real_directory_and_executable_basename() {
        let temp = tempfile::tempdir().unwrap();
        let mut root = temp.path().join("Данные игры с пробелами");
        for index in 0..3 {
            root.push(format!(
                "release {index} {}files",
                "long directory name ".repeat(4)
            ));
        }
        fs::create_dir_all(&root).unwrap();
        assert!(fs::canonicalize(&root).unwrap().as_os_str().len() > 260);
        let executable = root.join("game.exe");
        fs::write(&executable, b"own path fixture, never executed").unwrap();

        let process_dir = directory(&root).unwrap();
        let process_file = file(&fs::canonicalize(&executable).unwrap()).unwrap();
        assert_eq!(
            fs::canonicalize(&process_dir).unwrap(),
            fs::canonicalize(&root).unwrap()
        );
        assert_eq!(
            fs::canonicalize(&process_file).unwrap(),
            fs::canonicalize(&executable).unwrap()
        );
        assert_eq!(process_file.file_name(), executable.file_name());
        assert_eq!(process_file.parent(), Some(process_dir.as_path()));
        for path in [&process_dir, &process_file] {
            let text = path.to_str().unwrap();
            assert!(!text.starts_with(r"\\?\"), "{text}");
            assert!(!text.contains('/'), "{text}");
        }
    }

    #[test]
    fn ordinary_canonical_path_is_a_valid_fallback_without_short_names() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Без коротких имён");
        fs::create_dir_all(&root).unwrap();
        let canonical = fs::canonicalize(&root).unwrap();
        let fallback = ordinary(&canonical).unwrap();
        assert_eq!(fs::canonicalize(&fallback).unwrap(), canonical);
        assert_eq!(fallback.file_name(), root.file_name());
        for rejected in [
            r"\\server\share\game",
            r"\\?\UNC\server\share\game",
            r"\\.\C:\game",
            r"C:game",
            "relative",
        ] {
            assert!(ordinary(Path::new(rejected)).is_err(), "{rejected}");
        }
    }
}
