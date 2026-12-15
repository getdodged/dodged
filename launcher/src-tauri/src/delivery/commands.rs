//! The commands of delivery and the status they answer with. The WebView
//! passes a GameKey or a request id; everything else is decided in Rust.
//! Commands that also need a module above live there and call delivery: the
//! sharing button (`preferences_commands`), the download and the release
//! choices of a game page (`games`).

use super::{Delivery, InstallingGame, LibraryGame, LibraryObject, SharingStatus};
use crate::releases::WizardStep;
use crate::work::blocking;
use dodged_ipc::{Mode, ObjectHash, Reachability};
use dodged_sdk_proto::ids::GameKey;
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use tauri::State;

impl Delivery {
    /// True while a game, preparer, local installation/verification, or active
    /// game download is running (so automatic launcher restart waits).
    pub(crate) fn busy_for_auto_restart(&self) -> bool {
        if self.game_process_alive() {
            return true;
        }
        let has_download = {
            let network = super::lock(&self.network);
            network.downloads.values().any(|d| {
                d.game.is_some()
                    && (d.state == super::DownloadState::Downloading
                        || (d.installing && d.state != super::DownloadState::Failed))
            })
        };
        has_download || self.operations_busy()
    }

    pub(crate) fn status(&self) -> SharingStatus {
        let game_process_alive = self.game_process_alive();
        let (
            installed_games,
            updating_games,
            library_games,
            active,
            backend_ready,
            mode,
            reachability,
            peers,
            download_bytes_per_second,
            download_remaining_seconds,
            upload_bytes_per_second,
            error,
            dht_unreachable,
            downloads,
            installing_map,
        ) = {
            let mut snapshot = None;
            for _ in 0..3 {
                let epoch = self.state_epoch.load(Ordering::Acquire);
                let (installed_games, updating_games, library_games, incomplete_chains) = self
                    .with_library(|library| {
                        let updating = library.updates().keys().copied().collect();
                        let mut incomplete: BTreeMap<GameKey, ObjectHash> = BTreeMap::new();
                        for &game in library.releases().keys().chain(library.updates().keys()) {
                            if let Some(chain) = library.chain(game).filter(|c| !c.installed) {
                                incomplete.insert(game, chain.manifest);
                            }
                        }
                        let games = library
                            .releases()
                            .keys()
                            .map(|&game| {
                                let metadata = library.game_metadata(game);
                                LibraryGame {
                                    game,
                                    title: metadata
                                        .map(|m| m.title.clone())
                                        .unwrap_or_else(|| {
                                            format!("Игра {}…", &game.to_hex()[..8])
                                        }),
                                    genre: metadata.map(|m| m.genre.clone()).unwrap_or_default(),
                                    price: metadata.map(|m| m.price.clone()),
                                    price_usd: metadata.and_then(|m| m.price_usd.clone()),
                                    asset_notice: metadata.and_then(|m| m.asset_notice.clone()),
                                    open_source: metadata.is_some_and(|m| m.open_source),
                                    cover: metadata.and_then(|m| m.cover).map(|c| LibraryObject {
                                        blake3: hex::encode(c.blake3),
                                        size: c.size,
                                    }),
                                }
                            })
                            .collect();
                        Ok((library.installed_games(), updating, games, incomplete))
                    })
                    .unwrap_or_default();
                // Snapshot `network` BEFORE `operations_installing` (and include `removals`
                // from the same lock acquisition) to match `finish_handoff`'s write order
                // and avoid locking `network` inside `operations`.
                let (
                    active,
                    backend_ready,
                    mode,
                    reachability,
                    peers,
                    download_bytes_per_second,
                    download_remaining_seconds,
                    upload_bytes_per_second,
                    error,
                    dht_unreachable,
                    downloads,
                    removals,
                    mut installing_map,
                ) = {
                    let network = super::lock(&self.network);
                    let mut installing_map: BTreeMap<GameKey, InstallingGame> = BTreeMap::new();
                    for download in network.downloads.values() {
                        if let Some(game) = download.game {
                            if download.installing && download.state != super::DownloadState::Failed
                            {
                                installing_map.entry(game).or_insert_with(|| InstallingGame {
                                    game,
                                    phase: "verifying",
                                    message: "Проверка скачанных файлов на диске…".to_owned(),
                                    completed: 0,
                                    total: None,
                                    remaining_seconds: None,
                                });
                            }
                        }
                    }
                    let removals: BTreeMap<GameKey, u64> = incomplete_chains
                        .keys()
                        .filter_map(|&game| network.removals.get(&game).copied().map(|r| (game, r)))
                        .collect();
                    let mode = match network.mode.as_ref() {
                        Some(Mode::Public) => "public",
                        Some(Mode::Invisible) => "invisible",
                        None => "unknown",
                    };
                    let reachability = match network.reachability.as_ref() {
                        Some(Reachability::Open) => "open",
                        Some(Reachability::Upnp) => "upnp",
                        Some(Reachability::Closed) => "closed",
                        Some(Reachability::Registered) => "registered",
                        Some(Reachability::Unknown) | None => "unknown",
                    };
                    let download_remaining_seconds = network
                        .single_downloading_game()
                        .and_then(|game| {
                            network.download_remaining_for(game, std::time::Instant::now())
                        });
                    (
                        network.active,
                        network.backend_ready,
                        mode.to_owned(),
                        reachability.to_owned(),
                        network.peers,
                        network.rates.download_bytes_per_second,
                        download_remaining_seconds,
                        network.rates.upload_bytes_per_second,
                        network.last_error.clone(),
                        network.dht_unreachable,
                        network.downloads.values().cloned().collect(),
                        removals,
                        installing_map,
                    )
                };
                for entry in self.operations_installing(&incomplete_chains, &removals) {
                    installing_map.insert(entry.game, entry);
                }
                snapshot = Some((
                    installed_games,
                    updating_games,
                    library_games,
                    active,
                    backend_ready,
                    mode,
                    reachability,
                    peers,
                    download_bytes_per_second,
                    download_remaining_seconds,
                    upload_bytes_per_second,
                    error,
                    dht_unreachable,
                    downloads,
                    installing_map,
                ));
                if self.state_epoch.load(Ordering::Acquire) == epoch {
                    break;
                }
            }
            snapshot.expect("status retry loop runs at least once")
        };
        let available_updates = installed_games
            .iter()
            .copied()
            .filter(|&game| self.update_offer(game).is_some())
            .collect();
        let alarmed_games = installed_games
            .iter()
            .copied()
            .filter(|&game| self.is_alarmed(game))
            .collect();
        let running_game = self.running_game();
        SharingStatus {
            requested: self.requested.load(Ordering::Acquire),
            active,
            backend_ready,
            mode,
            reachability,
            peers,
            download_bytes_per_second,
            download_remaining_seconds,
            upload_bytes_per_second,
            error,
            dht_unreachable,
            downloads,
            installing_games: installing_map.into_values().collect(),
            installed_games,
            library_games,
            updating_games,
            available_updates,
            alarmed_games,
            running_game,
            game_process_alive,
        }
    }
}

#[tauri::command]
pub async fn sharing_status(state: State<'_, Delivery>) -> Result<SharingStatus, String> {
    let sharing = state.inner().clone();
    blocking(move || Ok::<_, String>(sharing.status())).await
}

/// Deletes an installed network game from the library.
#[tauri::command]
pub async fn game_uninstall(
    state: State<'_, Delivery>,
    game_key: GameKey,
) -> Result<SharingStatus, String> {
    let sharing = state.inner().clone();
    blocking(move || sharing.uninstall(game_key)).await?;
    Ok(state.status())
}

#[tauri::command]
pub fn download_cancel(
    state: State<'_, Delivery>,
    request_id: u64,
) -> Result<SharingStatus, String> {
    if request_id == 0 {
        return Err("request_id должен быть положительным".into());
    }
    state.cancel_download(request_id)?;
    Ok(state.status())
}

/// Pauses every active transfer of `game_key`, keeping already-verified packs
/// on disk so «Продолжить» resumes from the same place.
#[tauri::command]
pub fn game_pause_download(
    state: State<'_, Delivery>,
    game_key: GameKey,
) -> Result<SharingStatus, String> {
    state.pause_game_download(game_key)?;
    Ok(state.status())
}

/// A link of the guardian wizard for the guardian's or the new publisher's
/// device; the record is read with proofs first.
#[tauri::command]
pub async fn release_guardian_link(
    state: State<'_, Delivery>,
    game_key: GameKey,
    step: WizardStep,
) -> Result<String, String> {
    let state = state.inner().clone();
    blocking(move || state.guardian_link(game_key, &step)).await
}
