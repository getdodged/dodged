//! The commands of the showcase: the catalog itself, curator subscriptions
//! and images. `catalog_status` only reads; the actions change the saved
//! subscriptions or ask for a refresh, and the reads run in the background.

use super::reads::{cached, expire, open_page, refresh_claimed, shown_header};
use super::rules::{curator_keys, FRESH_PAGE, FRESH_WINDOW, MAX_CURATORS};
use super::view::{page, view, CatalogView, PageView};
use super::{Catalog, PendingRefresh, Showcase};
use crate::work::blocking;
use anyhow::{ensure, Result};
use dodged_package::Hash;
use dodged_sdk_proto::ids::GameKey;
use tauri::State;

/// Starts a background showcase pass (`Full` or `More`), claiming
/// `refreshing = true` synchronously BEFORE returning so an immediate `view()`
/// never misses the loading state; concurrent requests coalesce into
/// `pending_refresh` (where `Full` supersedes `More`).
fn spawn(state: &Showcase, kind: PendingRefresh, clear_offline: bool) {
    let start = {
        let mut c = state.locked();
        if clear_offline {
            c.clear_offline_on_refresh = true;
        }
        if c.refreshing {
            c.pending_refresh.merge(kind);
            false
        } else {
            c.refreshing = true;
            c.pending_refresh = PendingRefresh::None;
            true
        }
    };
    if start {
        let state = state.clone();
        std::thread::spawn(move || refresh_claimed(&state, kind));
    }
}

pub(super) fn spawn_refresh(state: &Showcase) {
    spawn(state, PendingRefresh::Full, false);
}

fn spawn_more(state: &Showcase) {
    spawn(state, PendingRefresh::More, true);
}

/// Subscribes to curator `key`: subscriptions are direct, at most
/// [`MAX_CURATORS`] (policy §6).
pub(super) fn subscribe(c: &mut Catalog, key: GameKey) -> Result<()> {
    if !c.saved.curators.contains(&key) {
        ensure!(
            c.saved.curators.len() < MAX_CURATORS,
            "Подписок на кураторов — не больше {MAX_CURATORS}"
        );
        c.saved.curators.push(key);
        // What was read of it as a record of the Board is read anew.
        c.curators.remove(&key);
    }
    Ok(())
}

/// The showcase as it stands: what is read so far. Objects keep arriving:
/// the window asks again while the state is "loading".
#[tauri::command]
pub async fn catalog_status(state: State<'_, Showcase>) -> Result<CatalogView, String> {
    let state = state.inner().clone();
    blocking(move || {
        expire(&state);
        Ok::<_, String>(view(&state))
    })
    .await
}

/// Reads TON again in the background; answers the showcase as it stands.
/// Pass `force = true` on explicit user Retry so any active offline cooldown is
/// cleared when the claimed pass begins.
#[tauri::command]
pub async fn catalog_refresh(
    state: State<'_, Showcase>,
    force: Option<bool>,
) -> Result<CatalogView, String> {
    let state = state.inner().clone();
    let explicit = force.unwrap_or(false);
    blocking(move || {
        expire(&state);
        let clear = explicit || state.locked().error.is_some();
        spawn(&state, PendingRefresh::Full, clear);
        Ok::<_, String>(view(&state))
    })
    .await
}

/// The page of one game opened (policy §6): the seeders of its builds are
/// counted, and the showcase answers with them.
#[tauri::command]
pub async fn catalog_count_seeders(
    state: State<'_, Showcase>,
    game_keys: Vec<GameKey>,
) -> Result<CatalogView, String> {
    let state = state.inner().clone();
    blocking(move || -> Result<CatalogView> {
        ensure!(game_keys.len() <= dodged_ipc::MAX_SEEDERS_COUNTED, "слишком много сборок");
        state.count_seeders(&game_keys);
        Ok(view(&state))
    })
    .await
}

/// «Показать ещё»: the next page of «Отборочные» (at most the last
/// [`FRESH_WINDOW`] numbers), read in the background.
#[tauri::command]
pub async fn catalog_more(state: State<'_, Showcase>) -> Result<CatalogView, String> {
    let state = state.inner().clone();
    blocking(move || {
        expire(&state);
        {
            let mut c = state.locked();
            c.shown_fresh = (c.shown_fresh.max(FRESH_PAGE) + FRESH_PAGE).min(FRESH_WINDOW);
        }
        spawn_more(&state);
        Ok::<_, String>(view(&state))
    })
    .await
}

/// «Добавить куратора»: `address` is a link, the text of a QR code or of a
/// file. Subscriptions are direct, at most 20 (policy §6).
#[tauri::command]
pub async fn catalog_subscribe(
    state: State<'_, Showcase>,
    address: String,
) -> Result<CatalogView, String> {
    let state = state.inner().clone();
    blocking(move || -> Result<CatalogView> {
        {
            let mut c = state.locked();
            let network = crate::ton_reads::family().network_id;
            let keys = curator_keys(&address, network)?;
            let added = keys
                .iter()
                .filter(|key| !c.saved.curators.contains(key))
                .count();
            ensure!(
                c.saved.curators.len() + added <= MAX_CURATORS,
                "Подписок на кураторов — не больше {MAX_CURATORS}"
            );
            for key in keys {
                subscribe(&mut c, key)?;
            }
            c.save()?;
        }
        super::snapshot::save(&state, true);
        spawn(&state, PendingRefresh::Full, true);
        Ok(view(&state))
    })
    .await
}

/// Ends the subscription to curator `key` and persists the change.
pub(super) fn unsubscribe(state: &Showcase, key: GameKey) -> Result<()> {
    {
        let mut c = state.locked();
        c.saved.curators.retain(|k| *k != key);
        c.saved.enabled.remove(&key);
        let listed = c.discovered_curators.contains(&key)
            || c.board_places().iter().any(|(k, _)| *k == key);
        if !listed {
            c.curators.remove(&key);
        }
        c.save()?;
    }
    super::reads::share_lists(state);
    super::snapshot::save(state, true);
    Ok(())
}

/// «Отписаться» от куратора `game_key` на витрине.
#[tauri::command]
pub async fn catalog_unsubscribe(
    state: State<'_, Showcase>,
    game_key: GameKey,
) -> Result<CatalogView, String> {
    let state = state.inner().clone();
    blocking(move || -> Result<CatalogView> {
        unsubscribe(&state, game_key)?;
        Ok(view(&state))
    })
    .await
}

/// A card image the showcase downloaded, as a data URL once it is here. The
/// file is read off the interface thread. The header of a verified page is
/// asked for when the window first shows it (`reads::shown_header`).
#[tauri::command]
pub async fn catalog_image(
    state: State<'_, Showcase>,
    blake3: String,
    size: u64,
) -> Result<Option<String>, String> {
    let state = state.inner().clone();
    blocking(move || Ok::<_, String>(image(&state, &blake3, size))).await
}

pub(super) fn image(state: &Showcase, blake3: &str, size: u64) -> Option<String> {
    let hash: Hash = hex::decode(blake3).ok()?.try_into().ok()?;
    let Some(bytes) = cached(state, &hash, size.min(dodged_package::MAX_IMAGE_BYTES)) else {
        shown_header(state, &hash);
        return None;
    };
    super::picture::data_url(&bytes)
}

/// The page of game `game_key` is opened: its release, the line about a
/// hidden text and its screenshots, which are asked from the seeders of the
/// release now — the showcase itself never asks for them. They come like
/// card images (`catalog_image`); one that does not come is not shown.
#[tauri::command]
pub async fn catalog_open_page(
    state: State<'_, Showcase>,
    game_key: GameKey,
) -> Result<PageView, String> {
    let state = state.inner().clone();
    blocking(move || {
        expire(&state);
        state.locked().opened_pages.insert(game_key);
        let current = page(&state, game_key);
        let bg = state.clone();
        std::thread::spawn(move || open_page(&bg, game_key));
        Ok::<_, String>(current)
    })
    .await
}
