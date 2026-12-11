//! User-chosen local folder overrides for `deps/1` (`payload.uses`) packages.
//!
//! Instead of downloading a large data package through
//! DODGED, a player can point any `payload.uses` dependency at an existing
//! local directory via the native folder dialog. The folder is mounted
//! read-only into the game's AppContainer sandbox on launch.

use super::status::GameStatus;
use super::Games;
use crate::folder_dialog;
use dodged_core::Paths;
use dodged_sdk_proto::ids::GameKey;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const FILE_NAME: &str = "dep-folders.json";

fn store_path(paths: &Paths) -> PathBuf {
    paths.app_data.join("state").join(FILE_NAME)
}

/// Reads all currently valid (existing directory) local folder bindings from `state/dep-folders.json`.
pub(super) fn read_all(paths: &Paths) -> BTreeMap<GameKey, PathBuf> {
    let Ok(raw) = fs::read_to_string(store_path(paths)) else {
        return BTreeMap::new();
    };
    let Ok(parsed) = serde_json::from_str::<BTreeMap<String, String>>(&raw) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (hex_key, dir_str) in parsed {
        let Some(key) = GameKey::from_hex(&hex_key) else {
            continue;
        };
        let path = PathBuf::from(dir_str);
        if path.is_dir() {
            out.insert(key, path);
        }
    }
    out
}

fn read_raw(paths: &Paths) -> BTreeMap<String, String> {
    let Ok(raw) = fs::read_to_string(store_path(paths)) else {
        return BTreeMap::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn write_raw(paths: &Paths, map: &BTreeMap<String, String>) -> Result<(), String> {
    let state_dir = paths
        .ensure_state()
        .map_err(|error| format!("Не удалось открыть папку состояния: {error:#}"))?;
    let target = state_dir.join(FILE_NAME);
    let temp = state_dir.join(format!("{FILE_NAME}.tmp"));
    let json = serde_json::to_string_pretty(map)
        .map_err(|error| format!("Не удалось сохранить привязку папки: {error:#}"))?;
    fs::write(&temp, json.as_bytes())
        .map_err(|error| format!("Не удалось записать {}: {error}", temp.display()))?;
    fs::rename(&temp, &target).or_else(|_| {
        let _ = fs::remove_file(&target);
        fs::rename(&temp, &target)
    })
    .map_err(|error| format!("Не удалось обновить {}: {error}", target.display()))
}

pub(super) fn set_folder(paths: &Paths, dep: GameKey, dir: &Path) -> Result<PathBuf, String> {
    if !dir.is_dir() {
        return Err(format!("Папка не найдена: {}", dir.display()));
    }
    let canonical = fs::canonicalize(dir)
        .map_err(|error| format!("Не удалось открыть папку {}: {error}", dir.display()))?;
    if !canonical.is_dir() {
        return Err(format!("Указанный путь не является папкой: {}", dir.display()));
    }
    // Strip Windows extended verbatim prefix (`\\?\`) for clean display while keeping exact path.
    let display = canonical.to_string_lossy();
    let clean = display
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| display.strip_prefix(r"\\?\").map(ToOwned::to_owned))
        .unwrap_or_else(|| display.into_owned());
    let mut map = read_raw(paths);
    map.insert(dep.to_hex(), clean.clone());
    write_raw(paths, &map)?;
    Ok(PathBuf::from(clean))
}

pub(super) fn clear_folder(paths: &Paths, dep: GameKey) -> Result<(), String> {
    let mut map = read_raw(paths);
    if map.remove(&dep.to_hex()).is_some() {
        write_raw(paths, &map)?;
    }
    Ok(())
}

impl Games {
    /// Opens the native folder dialog and binds the chosen local directory to `dep`
    /// (must be declared in `game`'s `payload.uses`). A cancelled dialog changes nothing.
    pub(super) fn choose_dep_folder(
        &self,
        game: GameKey,
        dep: GameKey,
    ) -> Result<GameStatus, String> {
        let paths = self.validate_declared_dep(game, dep)?;
        let Some(chosen) = folder_dialog::choose("Выберите папку с файлами пакета", true)
            .map_err(|error| format!("{error:#}"))?
        else {
            return self.install_status(game);
        };
        set_folder(&paths, dep, &chosen)?;
        self.install_status(game)
    }

    /// Removes the local folder override for `dep`.
    pub(super) fn clear_dep_folder(
        &self,
        game: GameKey,
        dep: GameKey,
    ) -> Result<GameStatus, String> {
        let paths = self.delivery.library(|library| Ok(library.paths().clone()))?;
        clear_folder(&paths, dep)?;
        self.install_status(game)
    }

    fn validate_declared_dep(&self, game: GameKey, dep: GameKey) -> Result<Paths, String> {
        let (paths, chain) = self.delivery.library(|library| {
            Ok((library.paths().clone(), library.chain(game).cloned()))
        })?;
        let Some(chain) = chain else {
            return Err("Игра ещё не добавлена в библиотеку".to_owned());
        };
        let descriptor = self
            .cached_descriptor(&paths, &chain.manifest)
            .map_err(|_| "Сначала дождитесь загрузки описания игры".to_owned())?;
        if !descriptor.manifest.uses().contains(&dep.0) {
            return Err("Этот пакет файлов не указан в манифесте игры".to_owned());
        }
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::{clear_folder, read_all, set_folder};
    use dodged_core::Paths;
    use dodged_sdk_proto::ids::GameKey;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn dep_folder_persists_valid_directory_and_clears() {
        let tmp = TempDir::new().expect("temp dir");
        let paths = Paths::for_test(tmp.path().join("app"));
        let data_dir = tmp.path().join("local-data");
        fs::create_dir_all(&data_dir).expect("create local data dir");
        let dep = GameKey([0x42; 32]);

        let saved = set_folder(&paths, dep, &data_dir).expect("bind local folder");
        assert!(saved.is_dir());
        assert!(
            !saved.to_string_lossy().starts_with(r"\\?\"),
            "saved display path must strip verbatim prefix"
        );

        let all = read_all(&paths);
        assert_eq!(all.get(&dep), Some(&saved));

        clear_folder(&paths, dep).expect("clear folder");
        assert!(read_all(&paths).is_empty());
    }

    #[test]
    fn dep_folder_rejects_missing_directory_and_filters_deleted_ones() {
        let tmp = TempDir::new().expect("temp dir");
        let paths = Paths::for_test(tmp.path().join("app"));
        let missing = tmp.path().join("does-not-exist");
        let dep = GameKey([0x99; 32]);

        assert!(set_folder(&paths, dep, &missing).is_err());

        let transient = tmp.path().join("transient-data");
        fs::create_dir_all(&transient).expect("create transient dir");
        set_folder(&paths, dep, &transient).expect("bind transient dir");
        fs::remove_dir(&transient).expect("remove transient dir");

        assert!(
            read_all(&paths).is_empty(),
            "deleted folder bindings must not be treated as valid"
        );
    }
}
