//! DODGED's local core: the install journal and library, native game
//! launch with original assets (BYOA), settings and the managed paths.
// The sandbox and the native game exist on Windows only.
#[cfg(not(windows))]
compile_error!("dodged-core is built for Windows only");

pub mod game;
mod library;
pub mod libraries;
pub mod originals;
mod paths;
pub mod played;
mod preferences;

use anyhow::Result;
pub use library::{verify_and_move, GameMetadata, PackHash, PackLibrary, Release, VerifiedPack};
pub use paths::{
    protect_private_dir, protect_private_dir_for_sid, NetworkRolePaths, Paths, PRIVATE_SUBDIRS,
};
pub use preferences::{
    clamp_upload_limit, Preferences, PreferencesService, MIN_UPLOAD_BYTES_PER_SECOND,
};
use serde::{de::DeserializeOwned, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// 64 lower-case hex digits: a 32-byte BLAKE3 / TON hash key.
pub(crate) fn is_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Atomic replace of a small state record (also used by the launcher for
/// `state/catalog.json`), by [`dodged_package::replace_file`].
pub fn atomic_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    dodged_package::replace_file(path, &bytes)
}

/// «Read — change — write» of a small state record, the one way to do it:
/// under the lock of its path the record is read ([`load_json`]: none is the
/// default, a damaged one is kept beside it as `.bad`), `change` works on it,
/// and what it left is written atomically. A `change` that fails writes
/// nothing. Two updates of one path never lose each other's change; `change`
/// must not update the same path itself.
pub fn update_json<T, R>(path: &Path, change: impl FnOnce(&mut T) -> Result<R>) -> Result<R>
where
    T: DeserializeOwned + Serialize + Default,
{
    static PATHS: Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>> = Mutex::new(BTreeMap::new());
    let lock = {
        let mut paths = PATHS.lock().unwrap_or_else(PoisonError::into_inner);
        paths.entry(path.to_owned()).or_default().clone()
    };
    let _one = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let mut value = load_json(path).unwrap_or_default();
    let answer = change(&mut value)?;
    atomic_json(path, &value)?;
    Ok(answer)
}

/// Reads a small state record; `None` when there is none. A damaged one is
/// not lost silently: see [`keep_bad`].
pub fn load_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes)
        .map_err(|error| keep_bad(path, &error))
        .ok()
}

/// Keeps a copy of a damaged state record beside it as `<name>.bad` and
/// reports it; the caller then starts from an empty record.
pub fn keep_bad(path: &Path, error: &dyn std::fmt::Display) {
    let mut bad = path.as_os_str().to_owned();
    bad.push(".bad");
    let kept = match std::fs::copy(path, &bad) {
        Ok(_) => format!("a copy is kept as {}", Path::new(&bad).display()),
        Err(copy) => format!("its copy could not be kept: {copy}"),
    };
    eprintln!(
        "state record {} is damaged ({error}); starting empty, {kept}",
        path.display()
    );
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    /// `mklink /J link target`: a link to a folder that needs no right to make
    /// symbolic links (as Steam uses). The tests of the crate that need a
    /// reparse point use it.
    pub(crate) fn junction(link: &Path, target: &Path) {
        let native = |path: &Path| path.display().to_string().replace('/', "\\");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([native(link), native(target)])
            .output()
            .unwrap();
        assert!(made.status.success(), "mklink /J: {made:?}");
    }

    /// B10: a damaged record reads as absent and its bytes stay in `.bad`.
    #[test]
    fn damaged_record_is_kept_as_bad() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("state.json");
        assert_eq!(load_json::<Vec<u8>>(&path), None);
        assert!(!root.path().join("state.json.bad").exists());
        fs::write(&path, b"[1, 2").unwrap();
        assert_eq!(load_json::<Vec<u8>>(&path), None);
        assert_eq!(
            fs::read(root.path().join("state.json.bad")).unwrap(),
            b"[1, 2"
        );
        atomic_json(&path, &vec![3u8]).unwrap();
        assert_eq!(load_json::<Vec<u8>>(&path), Some(vec![3]));
    }

    /// Two updates of one record at once: neither change is lost. A damaged
    /// record is kept as `.bad` and the update starts from an empty one; a
    /// change that fails writes nothing.
    #[test]
    fn updates_of_one_record_do_not_lose_each_other() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("state.json");
        let add = |n: u32| {
            update_json(&path, |list: &mut Vec<u32>| {
                // The other thread reads the record in this gap unless the
                // update holds its lock.
                std::thread::sleep(std::time::Duration::from_millis(20));
                list.push(n);
                Ok(list.len())
            })
        };
        std::thread::scope(|scope| {
            for n in 0..8 {
                scope.spawn(move || add(n).unwrap());
            }
        });
        let mut saved = load_json::<Vec<u32>>(&path).unwrap();
        saved.sort();
        assert_eq!(saved, (0..8).collect::<Vec<_>>());

        let refused = update_json(&path, |list: &mut Vec<u32>| {
            list.clear();
            anyhow::bail!("no")
        });
        assert!(refused.map(|()| ()).is_err());
        assert_eq!(load_json::<Vec<u32>>(&path).unwrap().len(), 8);

        fs::write(&path, b"[1, 2").unwrap();
        assert_eq!(add(9).unwrap(), 1);
        assert_eq!(
            fs::read(root.path().join("state.json.bad")).unwrap(),
            b"[1, 2"
        );
        assert_eq!(load_json::<Vec<u32>>(&path), Some(vec![9]));

        dodged_package::replace_file(&path, b"[4]").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"[4]");
    }

    #[test]
    fn isolated_paths_and_atomic_pointer_preserve_saves() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::for_test(root.path());
        paths.create().unwrap();
        let save = paths.saves.join("sentinel.txt");
        fs::write(&save, b"player progress").unwrap();
        let pointer = paths.ensure_state().unwrap().join("current.json");
        atomic_json(&pointer, &serde_json::json!({"release": 1})).unwrap();
        atomic_json(&pointer, &serde_json::json!({"release": 2})).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&fs::read(pointer).unwrap()).unwrap();
        assert_eq!(value["release"], 2);
        assert_eq!(fs::read(save).unwrap(), b"player progress");
        assert!(paths.library.is_dir() && paths.app_data.is_dir());
    }
}
