//! The commands of the saved preferences (`state/preferences.json`, the
//! `PreferencesService` of `dodged-core`): favorites, the marks «Flagged»
//! (each saved one is told to the listener `main` puts here),
//! and the settings of the network. A setting the role must hear is told to delivery after it is
//! saved; the sharing button is here because its choice is saved as well.

use crate::autostart::{Autostart, Status};
use crate::catalog::Showcase;
use crate::delivery::{Delivery, SharingStatus};
use crate::work::blocking;
use anyhow::{ensure, Context};
use dodged_core::{libraries, Preferences, PreferencesService};
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tauri::State;

pub struct PreferencesState {
    preferences: Result<Arc<PreferencesService>, String>,
    /// Told after a favorite or a mark is saved: `main` hands it to the
    /// collection, which publishes it when it publishes itself.
    marks_changed: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl PreferencesState {
    pub fn new(root: Option<&Path>) -> Self {
        let root = root.ok_or_else(|| "Каталог библиотеки недоступен".to_owned());
        Self {
            preferences: root.and_then(|root| {
                PreferencesService::new(root)
                    .map(Arc::new)
                    .map_err(crate::work::text)
            }),
            marks_changed: None,
        }
    }

    /// `told` hears every saved favorite and mark.
    pub fn on_marks_changed(&mut self, told: impl Fn() + Send + Sync + 'static) {
        self.marks_changed = Some(Arc::new(told));
    }

    /// A favorite or a mark was saved: the listener hears it.
    fn marks_saved(&self) {
        if let Some(told) = &self.marks_changed {
            told();
        }
    }

    /// Read-only handle to the saved preferences service.
    pub fn service(&self) -> Result<Arc<PreferencesService>, String> {
        self.preferences.clone()
    }

    /// Saved preferences for startup wiring outside a command.
    pub fn status(&self) -> Result<Preferences, String> {
        let preferences = self.preferences.clone()?;
        preferences.status().map_err(crate::work::text)
    }

    /// One change of the preferences: `change` on the service, off the
    /// interface thread; answers what is saved now.
    async fn change(
        &self,
        change: impl FnOnce(&PreferencesService) -> anyhow::Result<Preferences> + Send + 'static,
    ) -> Result<Preferences, String> {
        let preferences = self.preferences.clone()?;
        blocking(move || change(&preferences)).await
    }
}

/// The preferences, with the favorites and the marks of games that left
/// the showcase taken off first (`Showcase::tidy`, policy §6).
#[tauri::command]
pub async fn preferences_status(
    state: State<'_, PreferencesState>,
    showcase: State<'_, Showcase>,
) -> Result<Preferences, String> {
    let showcase = showcase.inner().clone();
    state.change(move |preferences| showcase.tidy(preferences)).await
}

#[tauri::command]
pub async fn set_game_favorite(
    state: State<'_, PreferencesState>,
    game_key: String,
    enabled: bool,
) -> Result<Preferences, String> {
    let change =
        move |preferences: &PreferencesService| preferences.set_favorite(&game_key, enabled);
    let saved = state.change(change).await?;
    state.marks_saved();
    Ok(saved)
}

/// The button «Flagged» of a game's page: the mark on the record
/// `game_key`, set or taken back. It goes into the curator's list with the
/// next `Publish` of it — at once, when the list publishes itself.
#[tauri::command]
pub async fn set_game_mark(
    state: State<'_, PreferencesState>,
    game_key: String,
    enabled: bool,
) -> Result<Preferences, String> {
    let change =
        move |preferences: &PreferencesService| preferences.set_unacceptable(&game_key, enabled);
    let saved = state.change(change).await?;
    state.marks_saved();
    Ok(saved)
}

#[tauri::command]
pub async fn set_network_limits(
    state: State<'_, PreferencesState>,
    sharing: State<'_, Delivery>,
    download_bytes_per_second: u64,
    upload_bytes_per_second: u64,
) -> Result<Preferences, String> {
    let sharing = sharing.inner().clone();
    let change = move |preferences: &PreferencesService| {
        let saved =
            preferences.set_network_limits(download_bytes_per_second, upload_bytes_per_second)?;
        // The running role hears the limits at once: a request to its
        // process, not for the interface thread either.
        let (download, upload) = (
            saved.download_bytes_per_second,
            saved.upload_bytes_per_second,
        );
        let told = sharing.set_limits(download, upload);
        told.map_err(anyhow::Error::msg)?;
        Ok(saved)
    };
    state.change(change).await
}

/// The field «Свои узлы DHT» of the settings, one node per line. A running
/// network role restarts immediately with the updated list.
#[tauri::command]
pub async fn set_dht_nodes(
    state: State<'_, PreferencesState>,
    sharing: State<'_, Delivery>,
    nodes: Vec<String>,
) -> Result<Preferences, String> {
    let sharing = sharing.inner().clone();
    let change = move |preferences: &PreferencesService| {
        let saved = preferences.set_dht_nodes(&nodes)?;
        sharing
            .set_dht_nodes(saved.dht_nodes.clone(), true)
            .map_err(anyhow::Error::msg)?;
        Ok(saved)
    };
    state.change(change).await
}

/// The field «Свои relay» of the settings, one relay per line. A running
/// network role restarts immediately with the updated list.
#[tauri::command]
pub async fn set_relays(
    state: State<'_, PreferencesState>,
    sharing: State<'_, Delivery>,
    relays: Vec<String>,
) -> Result<Preferences, String> {
    let sharing = sharing.inner().clone();
    let change = move |preferences: &PreferencesService| {
        let saved = preferences.set_relays(&relays)?;
        sharing
            .set_relays(saved.relays.clone(), true)
            .map_err(anyhow::Error::msg)?;
        Ok(saved)
    };
    state.change(change).await
}

/// The sharing button; the choice survives a restart (`mvp-plan` §10,
/// decision 4). Starting the role builds its sandbox: not on the interface
/// thread.
#[tauri::command]
pub async fn set_sharing_enabled(
    state: State<'_, Delivery>,
    preferences: State<'_, PreferencesState>,
    enabled: bool,
) -> Result<SharingStatus, String> {
    let delivery = state.inner().clone();
    let shared = delivery.clone();
    let change = move |preferences: &PreferencesService| {
        shared.set_sharing(enabled).map_err(anyhow::Error::msg)?;
        let saved = preferences.set_sharing(enabled)?;
        if !enabled {
            shared.enforce_seeding_disabled();
        }
        Ok(saved)
    };
    preferences.change(change).await?;
    blocking(move || Ok::<_, String>(delivery.status())).await
}

/// The switch «Обновлять лаунчер автоматически» of the settings; the
/// updater hears it at once.
#[tauri::command]
pub async fn set_launcher_auto_update(
    state: State<'_, PreferencesState>,
    updater: State<'_, crate::core::Updater>,
    enabled: bool,
) -> Result<Preferences, String> {
    let updater = updater.inner().clone();
    let change = move |preferences: &PreferencesService| {
        let saved = preferences.set_launcher_auto_update(enabled)?;
        updater.set_auto(saved.launcher_auto_update);
        if saved.launcher_auto_update {
            updater.wake();
        }
        Ok(saved)
    };
    state.change(change).await
}

/// The switch «Запускать при входе в Windows» of the settings.
#[tauri::command]
pub async fn autostart_status(state: State<'_, Autostart>) -> Result<Status, String> {
    let autostart = state.inner().clone();
    blocking(move || Ok::<_, String>(autostart.status())).await
}

/// The player's own choice: it is kept, and the entry is written or removed.
#[tauri::command]
pub async fn set_autostart(state: State<'_, Autostart>, enabled: bool) -> Result<Status, String> {
    let autostart = state.inner().clone();
    blocking(move || autostart.set(enabled)).await
}

/// A folder of «Папки библиотек» in the settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryFolder {
    path: String,
    /// Free bytes on its disk; none while the disk is away.
    free_bytes: Option<u64>,
    /// The default library: it stays in the list.
    default: bool,
    /// Games lie in it: it is not removed.
    in_use: bool,
}

/// «Папки библиотек» and «Ставить новые игры в» (the path of one of them).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryFolders {
    folders: Vec<LibraryFolder>,
    install: String,
}

/// The libraries of the settings, each with the free space of its disk.
fn library_folders(saved: &Preferences, delivery: &Delivery) -> Result<LibraryFolders, String> {
    let default = delivery.library(|library| Ok(library.paths().library.clone()))?;
    let roots = std::iter::once(default.clone()).chain(saved.libraries.iter().cloned());
    let folders = roots
        .map(|root| {
            let used = delivery.library(|library| Ok(library.library_has_games(&root)));
            let common = std::fs::read_dir(root.join(libraries::COMMON));
            let in_use = used.unwrap_or(true) || common.is_ok_and(|mut games| games.next().is_some());
            LibraryFolder {
                path: root.display().to_string(),
                free_bytes: dodged_net::available_space(&root).ok(),
                default: root == default,
                in_use,
            }
        })
        .collect();
    let install = saved.install_library.as_ref().unwrap_or(&default);
    Ok(LibraryFolders {
        folders,
        install: install.display().to_string(),
    })
}

/// The libraries changed: delivery and the network role hear it.
fn libraries_saved(
    saved: Preferences,
    delivery: &Delivery,
    restart: bool,
) -> anyhow::Result<LibraryFolders> {
    delivery
        .set_libraries(saved.libraries.clone(), restart)
        .map_err(anyhow::Error::msg)?;
    library_folders(&saved, delivery).map_err(anyhow::Error::msg)
}

/// The saved library that `path` names (the window names a folder of the
/// list, never a new one).
fn listed(saved: &Preferences, path: &str) -> anyhow::Result<PathBuf> {
    let found = saved.libraries.iter().find(|root| libraries::same_folder(root, Path::new(path)));
    found.cloned().context("Такой папки библиотеки нет в списке")
}

/// «Папки библиотек» of the settings.
#[tauri::command]
pub async fn preferences_libraries(
    state: State<'_, PreferencesState>,
    delivery: State<'_, Delivery>,
) -> Result<LibraryFolders, String> {
    let (preferences, delivery) = (state.service()?, delivery.inner().clone());
    blocking(move || {
        let saved = preferences.status().map_err(crate::work::text)?;
        library_folders(&saved, &delivery)
    })
    .await
}

/// «Добавить папку…»: the folder the player picks in the system dialog
/// becomes a library (`DODGEDLibrary` in it when it is the root of a disk);
/// a closed dialog answers `null`.
#[tauri::command]
pub async fn preferences_add_library(
    state: State<'_, PreferencesState>,
    delivery: State<'_, Delivery>,
) -> Result<Option<LibraryFolders>, String> {
    let (preferences, delivery) = (state.service()?, delivery.inner().clone());
    blocking(move || -> anyhow::Result<_> {
        let Some(picked) = crate::folder_dialog::choose("Папка библиотеки", true)? else {
            return Ok(None);
        };
        let root = libraries::library_root(&picked)?;
        let paths = delivery
            .library(|library| Ok(library.paths().clone()))
            .map_err(anyhow::Error::msg)?;
        for ancestor in root.ancestors() {
            dodged_package::link_free(ancestor)
                .map_err(|_| anyhow::anyhow!("Папка библиотеки не должна вести через символическую ссылку или junction"))?;
        }
        ensure!(
            !libraries::inside(&root, &paths.app_data) && !libraries::inside(&paths.app_data, &root),
            "Папка библиотеки не может лежать в папке данных DODGED или содержать её"
        );
        std::fs::create_dir_all(&root)
            .with_context(|| format!("Не удалось создать папку {}", root.display()))?;
        let canon_root = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        let canon_app = std::fs::canonicalize(&paths.app_data).unwrap_or_else(|_| paths.app_data.clone());
        ensure!(
            !libraries::inside(&canon_root, &canon_app) && !libraries::inside(&canon_app, &canon_root),
            "Папка библиотеки не может лежать в папке данных DODGED или содержать её"
        );
        ensure!(
            libraries::keeps_access_rights(&root)?,
            "Диск этой папки не хранит права доступа (FAT32, exFAT): выберите диск NTFS"
        );
        let saved = preferences.add_library(&root, &paths.library)?;
        match libraries_saved(saved, &delivery, true) {
            Ok(folders) => Ok(Some(folders)),
            Err(error) => {
                // Roll back persisted preferences and restore the role if adding
                // this library failed (e.g. an inner reparse point blocked ACLs).
                if let Ok(reverted) = preferences.remove_library(&root) {
                    let _ = delivery.set_libraries(reverted.libraries, true);
                }
                Err(error)
            }
        }
    })
    .await
}

/// Removes an added library without games from the list; its folder stays
/// on the disk.
#[tauri::command]
pub async fn preferences_remove_library(
    state: State<'_, PreferencesState>,
    delivery: State<'_, Delivery>,
    path: String,
) -> Result<LibraryFolders, String> {
    let (preferences, delivery) = (state.service()?, delivery.inner().clone());
    blocking(move || -> anyhow::Result<_> {
        let saved = preferences.status()?;
        let root = listed(&saved, &path)?;
        let folders = library_folders(&saved, &delivery).map_err(anyhow::Error::msg)?;
        let shown = root.display().to_string();
        let in_use = folders.folders.iter().any(|folder| folder.path == shown && folder.in_use);
        ensure!(!in_use, "В папке библиотеки есть игры: сначала удалите их");
        let saved = preferences.remove_library(&root)?;
        // Restart `DODGED.Net` so directory handles are released immediately,
        // then best-effort revoke persistent NTFS ACEs on the removed folder.
        let result = libraries_saved(saved, &delivery, true)?;
        for sub in ["downloads", "packs", libraries::COMMON] {
            let dir = root.join(sub);
            if dir.is_dir() {
                let _ = dodged_roles::sandbox::revoke_directory("DODGED.Net", &dir);
            }
        }
        Ok(result)
    })
    .await
}

/// «Ставить новые игры в»: one of the libraries (`path`); the default one
/// is the default.
#[tauri::command]
pub async fn set_install_library(
    state: State<'_, PreferencesState>,
    delivery: State<'_, Delivery>,
    path: String,
) -> Result<LibraryFolders, String> {
    let (preferences, delivery) = (state.service()?, delivery.inner().clone());
    blocking(move || -> anyhow::Result<_> {
        let saved = preferences.status()?;
        let default = delivery
            .library(|library| Ok(library.paths().library.clone()))
            .map_err(anyhow::Error::msg)?;
        let root = match libraries::same_folder(&default, Path::new(&path)) {
            true => None,
            false => Some(listed(&saved, &path)?),
        };
        let saved = preferences.set_install_library(root.as_deref())?;
        if let Some(lib) = root.as_deref().filter(|lib| lib.is_dir()) {
            let _ = delivery.ensure_role_store(lib);
        }
        library_folders(&saved, &delivery).map_err(anyhow::Error::msg)
    })
    .await
}
