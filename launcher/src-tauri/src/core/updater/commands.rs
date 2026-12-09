//! The commands of the updater: status, versions, install, restart and
//! rollback, and the player's own build checks. Each calls `Updater`; none
//! decides anything itself. A folder or a file comes from the native dialog
//! only, never from the WebView.

use super::builds::{folder, Build, Checked};
use super::install::{hash_of, relaunch};
use super::pass::Updater;
use super::steps::{Base, History};
use super::view::{Versions, View};
use crate::sources::history::Diff;
use crate::work::blocking;
use dodged_sdk_proto::ids::GameKey;
use tauri::{AppHandle, State};

fn manifest_hash(manifest: &str) -> Result<[u8; 32], String> {
    hash_of(manifest).ok_or_else(|| "manifestHash — 64 hex-цифры".to_owned())
}

/// «Сверить мою сборку…»: the files of the folder chosen in the native
/// dialog that the release `manifest` names, against the release, by
/// BLAKE3. The answer is written to the journal of builds. `null` — the
/// dialog was closed.
#[tauri::command]
pub async fn launcher_compare_build(
    updater: State<'_, Updater>,
    manifest: String,
) -> Result<Option<Build>, String> {
    let hash = manifest_hash(&manifest)?;
    let updater = updater.inner().clone();
    blocking(move || -> anyhow::Result<_> {
        let title = "Папка с файлами вашей сборки релиза";
        let chosen = folder(crate::folder_dialog::choose(title, true)?)?;
        chosen
            .map(|dir| updater.compare_build(hash, &dir))
            .transpose()
    })
    .await
}

/// «Проверить файл…»: is the file chosen in the native dialog a file of the
/// current release of the launcher's own record. `null` — the dialog was
/// closed.
#[tauri::command]
pub async fn launcher_check_file(updater: State<'_, Updater>) -> Result<Option<Checked>, String> {
    let updater = updater.inner().clone();
    blocking(move || -> anyhow::Result<_> {
        let chosen = crate::folder_dialog::choose("Скачанный файл лаунчера", false)?;
        chosen.map(|path| updater.check_file(&path)).transpose()
    })
    .await
}

/// The state of the updater; the install folder is read off the interface
/// thread.
#[tauri::command]
pub async fn launcher_update_status(updater: State<'_, Updater>) -> Result<View, String> {
    let updater = updater.inner().clone();
    blocking(move || Ok::<_, String>(updater.view())).await
}

/// The versions of the page «Лаунчер» as the last pass saw them.
#[tauri::command]
pub fn launcher_versions(updater: State<'_, Updater>) -> Versions {
    updater.versions()
}

/// The history of the launcher as steps, as the last pass saw it. A step
/// carries its numbers only while the sources of both its sides lie on this
/// disk: this command fetches nothing.
#[tauri::command]
pub fn launcher_history(updater: State<'_, Updater>) -> History {
    updater.history()
}

/// «Проверить сейчас»: starts a pass of the updater. The versions and the
/// history change when it ends; the window reads them again.
#[tauri::command]
pub fn launcher_refresh(updater: State<'_, Updater>) {
    updater.wake();
}

/// The diff of the step `manifest` (64 hex digits) with its flags. `base`
/// is `"running"` (the default: everything between the running version and
/// the step; against its parent for the running version itself) or
/// `"parent"` (against the version the step names as its parent; against
/// the running one when it names none). With `path` the
/// answer lists that one file, whole; without it — the files of the step,
/// the big ones folded. What is not on the disk is fetched.
#[tauri::command]
pub async fn launcher_diff(
    updater: State<'_, Updater>,
    manifest: String,
    base: Option<String>,
    path: Option<String>,
) -> Result<Diff, String> {
    let hash = manifest_hash(&manifest)?;
    let base = match base.as_deref() {
        Some("parent") => Base::Parent,
        None | Some("running") => Base::Running,
        Some(_) => return Err("base — parent или running".into()),
    };
    let updater = updater.inner().clone();
    blocking(move || updater.step_diff(hash, base, path.as_deref())).await
}

/// «Установить эту версию» of the current release of the launcher's own
/// record `game_key`: downloads and stages it, then immediately switches and
/// restarts into it unless a game or native window is open.
#[tauri::command]
pub async fn launcher_install(
    app: AppHandle,
    updater: State<'_, Updater>,
    sharing: State<'_, crate::delivery::Delivery>,
    game_key: GameKey,
) -> Result<(), String> {
    let (updater, sharing) = (updater.inner().clone(), sharing.inner().clone());
    let staged = updater.clone();
    blocking(move || {
        let result = staged.install_checked(game_key);
        staged.wake();
        result
    })
    .await?;
    if !sharing.game_process_alive() && !crate::core::window_open() {
        switch_and_restart(app, updater, sharing, Updater::restart_checked).await?;
    }
    Ok(())
}

/// Synchronous core of [`switch_and_restart`]: stops the sandboxed network
/// role (which pins `dodged.exe` read-only with no delete sharing) before
/// renaming EXEs, rolls back and restores the role on failure, then relaunches
/// the new EXE and exits this process.
pub(crate) fn switch_and_restart_sync(
    app: &AppHandle,
    updater: &Updater,
    sharing: &crate::delivery::Delivery,
    switch: fn(&Updater) -> anyhow::Result<std::path::PathBuf>,
) -> Result<(), String> {
    if sharing.game_process_alive() {
        return Err("Сначала закройте игру: перезапуск лаунчера остановит её".into());
    }
    let was_running = sharing.role_running().unwrap_or(false);
    // The network role AppContainer holds a FILE_SHARE_READ-only pin on
    // `dodged.exe`; stopping it releases the handle so Windows can move the
    // running EXE into `versions\`.
    let _ = sharing.stop_role();
    let top = match switch(updater) {
        Ok(top) => top,
        Err(error) => {
            if was_running {
                let _ = sharing.start_role();
            }
            return Err(crate::work::text(error));
        }
    };
    if let Err(error) = relaunch(&top) {
        // The new EXE did not start: the version that runs now stays.
        let _ = (|| -> anyhow::Result<()> {
            let _busy = updater.busy();
            if let Some(mut install) = updater.install()? {
                install.rollback()?;
            }
            Ok(())
        })();
        if was_running {
            let _ = sharing.start_role();
        }
        return Err(crate::work::text(error));
    }
    app.exit(0);
    Ok(())
}

/// Automatically switches and restarts into a ready canonical update when
/// automatic updates are on and no game, active game download/install, native
/// window, or seed-phrase backup onboarding is in progress.
pub(crate) fn auto_restart_if_ready(
    app: &AppHandle,
    updater: &Updater,
    sharing: &crate::delivery::Delivery,
) {
    if !updater.should_auto_restart()
        || sharing.busy_for_auto_restart()
        || crate::core::window_open()
        || crate::core::account_onboarding()
    {
        return;
    }
    if let Err(error) = switch_and_restart_sync(app, updater, sharing, Updater::restart_checked) {
        eprintln!("launcher auto-restart: {error}");
    }
}

/// The switch `switch` makes (`Updater::restart_checked` or
/// `Updater::rollback_checked`), then the EXE at the top starts and this
/// process exits.
async fn switch_and_restart(
    app: AppHandle,
    updater: Updater,
    sharing: crate::delivery::Delivery,
    switch: fn(&Updater) -> anyhow::Result<std::path::PathBuf>,
) -> Result<(), String> {
    blocking(move || switch_and_restart_sync(&app, &updater, &sharing, switch)).await
}

/// «Перезапустить»: into the staged version after a fresh pass of the rule.
#[tauri::command]
pub async fn launcher_restart(
    app: AppHandle,
    updater: State<'_, Updater>,
    sharing: State<'_, crate::delivery::Delivery>,
) -> Result<(), String> {
    let (updater, sharing) = (updater.inner().clone(), sharing.inner().clone());
    switch_and_restart(app, updater, sharing, Updater::restart_checked).await
}

/// «Вернуть прежнюю версию»: the player's own button while a previous
/// version is kept, after the native confirmation window.
#[tauri::command]
pub async fn launcher_rollback(
    app: AppHandle,
    updater: State<'_, Updater>,
    sharing: State<'_, crate::delivery::Delivery>,
) -> Result<(), String> {
    let (updater, sharing) = (updater.inner().clone(), sharing.inner().clone());
    switch_and_restart(app, updater, sharing, Updater::rollback_checked).await
}
