//! A link `dodged://` to a curator (policy §9): the window asks whether the
//! record the link names is a curator list and shows it as the Board shows
//! its places, with «Подписаться». The link itself subscribes to nothing.

use super::reads::read_board;
use super::view::BoardView;
use super::Showcase;
use crate::work::blocking;
use dodged_sdk_proto::ids::GameKey;
use tauri::State;

/// The record `game_key` a link opened, read as a curator without a
/// subscription, as a record of the Board is ([`read_board`]): its line once
/// its list is here; none while it is being read and for a record that is
/// no curator list. Nothing is subscribed or saved.
#[tauri::command]
pub async fn catalog_linked(
    state: State<'_, Showcase>,
    game_key: GameKey,
) -> Result<Option<BoardView>, String> {
    let state = state.inner().clone();
    blocking(move || Ok::<_, String>(linked(&state, game_key))).await
}

/// [`catalog_linked`]: the time of its place on the Board, if it stands
/// there, else 0.
pub(super) fn linked(state: &Showcase, key: GameKey) -> Option<BoardView> {
    read_board(state, &[key]);
    let catalog = state.locked();
    let place = catalog.board_places().into_iter().find(|(k, _)| *k == key);
    catalog.board_view(key, place.map_or(0, |(_, until)| until))
}
