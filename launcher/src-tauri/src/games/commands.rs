//! The commands of a game page: the update check, download, update, status,
//! originals, preparation, launch, stop and the choices on a release. Each
//! passes the GameKey to `Games` on a blocking thread.

use super::status::GameStatus;
use super::Games;
use crate::core::wallet_address;
use crate::delivery::{ReleaseChoice, ReleaseView, SharingStatus};
use crate::work::blocking;
use dodged_core::game;
use dodged_sdk_proto::ids::GameKey;
use tauri::State;

/// The update check of an opened game page: the record of a library game
/// is read from TON and compared with the installed release. Nothing is
/// downloaded and nothing of the game changes (policy §2): the status then
/// names the release that is offered.
#[tauri::command]
pub async fn game_check_update(
    state: State<'_, Games>,
    game_key: GameKey,
    interactive: Option<bool>,
) -> Result<SharingStatus, String> {
    let games = state.inner().clone();
    let explicit = interactive.unwrap_or(false);
    blocking(move || {
        if explicit {
            crate::ton_reads::clear_offline();
            games
                .delivery
                .recheck_now(game_key, crate::ton_reads::release_record)
        } else {
            crate::ton_reads::in_background(|| {
                games
                    .delivery
                    .recheck_now(game_key, crate::ton_reads::release_record)
            })
        }
    })
    .await?;
    Ok(state.delivery.status())
}

/// «Скачать» and its retry: the first download of a game's current release
/// in TON, or what is left of a download the player started; then the local
/// preparation. It never starts an update of an installed game. The WebView
/// passes only the GameKey: hashes, sizes, peers and request ids are decided
/// in Rust. Downloads start the role in Invisible mode: no upload consent.
#[tauri::command]
pub async fn game_download(
    state: State<'_, Games>,
    game_key: GameKey,
) -> Result<SharingStatus, String> {
    let games = state.inner().clone();
    blocking(move || {
        games
            .delivery
            .download_release(game_key, crate::ton_reads::release_record)?;
        games.start_local_install(game_key, crate::delivery::InstallTrigger::Requested)
    })
    .await?;
    Ok(state.delivery.status())
}

/// «Обновить»: the installed game downloads the current release of its
/// record and switches to it — the only way a newer release reaches an
/// installed game. A frozen record refuses it with the reason.
#[tauri::command]
pub async fn game_update(state: State<'_, Games>, game_key: GameKey) -> Result<GameStatus, String> {
    let games = state.inner().clone();
    blocking(move || {
        games
            .delivery
            .update_release(game_key, crate::ton_reads::release_record)?;
        games.start_local_install(game_key, crate::delivery::InstallTrigger::Requested)?;
        games.install_status(game_key)
    })
    .await
}

/// The release state of a game page; the publisher's check is made against
/// the launcher's wallet.
#[tauri::command]
pub async fn release_status(
    state: State<'_, Games>,
    game_key: GameKey,
) -> Result<ReleaseView, String> {
    let state = state.inner().clone();
    blocking(move || {
        state
            .delivery
            .release_view(game_key, wallet_address().as_ref())
    })
    .await
}

#[tauri::command]
pub async fn release_choose(
    state: State<'_, Games>,
    game_key: GameKey,
    choice: ReleaseChoice,
) -> Result<ReleaseView, String> {
    let state = state.inner().clone();
    blocking(move || {
        state.delivery.release_choose(game_key, choice)?;
        state
            .delivery
            .release_view(game_key, wallet_address().as_ref())
    })
    .await
}

#[tauri::command]
pub async fn game_status(state: State<'_, Games>, game_key: GameKey) -> Result<GameStatus, String> {
    let state = state.inner().clone();
    blocking(move || state.install_status(game_key)).await
}

#[tauri::command]
pub async fn game_find_sources(
    state: State<'_, Games>,
    game_key: GameKey,
) -> Result<GameStatus, String> {
    let state = state.inner().clone();
    blocking(move || state.bind_originals(game_key, None)).await
}

/// «Указать папку»: the folder comes from the native dialog only; a closed
/// dialog changes nothing, and the status is answered as it stands.
#[tauri::command]
pub async fn game_choose_source(
    state: State<'_, Games>,
    game_key: GameKey,
    source_id: String,
) -> Result<GameStatus, String> {
    let state = state.inner().clone();
    blocking(move || state.bind_originals(game_key, Some(source_id))).await
}

/// «Указать свою папку» for a `deps/1` (`payload.uses`) package: the folder
/// comes from the native dialog only; a closed dialog changes nothing.
#[tauri::command]
pub async fn game_choose_dep_folder(
    state: State<'_, Games>,
    game_key: GameKey,
    dep_key: GameKey,
) -> Result<GameStatus, String> {
    let state = state.inner().clone();
    blocking(move || state.choose_dep_folder(game_key, dep_key)).await
}

/// Unbinds a user-chosen local folder for a `deps/1` (`payload.uses`) package.
#[tauri::command]
pub async fn game_clear_dep_folder(
    state: State<'_, Games>,
    game_key: GameKey,
    dep_key: GameKey,
) -> Result<GameStatus, String> {
    let state = state.inner().clone();
    blocking(move || state.clear_dep_folder(game_key, dep_key)).await
}

#[tauri::command]
pub async fn game_prepare(
    state: State<'_, Games>,
    game_key: GameKey,
) -> Result<GameStatus, String> {
    let state = state.inner().clone();
    blocking(move || state.prepare_game(game_key)).await
}

/// A server from the browser: its game address and the key fingerprint of
/// its signed beacon.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectServerArg {
    address: String,
    fingerprint: String,
}

/// Starts the game; with `connect_server` it joins that server
/// (`connect` of its launch context).
#[tauri::command]
pub async fn game_launch(
    state: State<'_, Games>,
    game_key: GameKey,
    connect_server: Option<ConnectServerArg>,
) -> Result<GameStatus, String> {
    let connect = connect_server
        .map(|server| game::ConnectServer::parse(&server.address, &server.fingerprint))
        .transpose()
        .map_err(|error| format!("Неверный адрес сервера: {error:#}"))?;
    let state = state.inner().clone();
    blocking(move || state.run_game(game_key, connect)).await
}

#[tauri::command]
pub async fn game_cancel_prepare(
    state: State<'_, Games>,
    game_key: GameKey,
) -> Result<GameStatus, String> {
    let state = state.inner().clone();
    blocking(move || {
        let _serial = state.delivery.serial()?;
        state.delivery.invalidate_game_operation(game_key)?;
        state.install_status(game_key)
    })
    .await
}

#[tauri::command]
pub async fn game_stop(state: State<'_, Games>, game_key: GameKey) -> Result<GameStatus, String> {
    let state = state.inner().clone();
    blocking(move || {
        state.delivery.stop_game(game_key)?;
        state.install_status(game_key)
    })
    .await
}
