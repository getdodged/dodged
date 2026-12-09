//! The DHT bootstrap list of a session (policy §5): the one place that
//! orders and bounds it, the snapshot of node addresses of the build and the
//! choice among the nodes of the Board.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::net::SocketAddr;

use crate::is_global_unicast;
use dodged_ipc::MAX_DHT_BOOTSTRAP_NODES;

/// Addresses the snapshot of the build holds at most.
pub(super) const MAX_SNAPSHOT_NODES: usize = 128;

/// `config/dht-snapshot.json`: an array of `"ip:port"` strings. It is filled
/// by `store/tools/dht_snapshot.py` from the contacts of a launcher that has
/// been online, and is empty until then.
const SNAPSHOT: &str = include_str!("../../config/dht-snapshot.json");

/// The snapshot of the build.
pub(super) fn snapshot() -> Vec<SocketAddr> {
    parse_snapshot(SNAPSHOT)
}

/// The snapshot of the build shuffled per session so every start samples across
/// all 128 `/24` networks instead of retrying the same leading prefix when an
/// ISP blocks part of the list.
pub(super) fn shuffled_snapshot() -> Vec<SocketAddr> {
    let mut nodes = snapshot();
    let session = RandomState::new();
    nodes.sort_by_key(|node| session.hash_one(node));
    nodes
}

/// The usable addresses of a snapshot file, each once, at most
/// [`MAX_SNAPSHOT_NODES`]: global unicast with a port. Any other entry is
/// dropped; a file that is not a JSON array gives nothing.
pub(super) fn parse_snapshot(file: &str) -> Vec<SocketAddr> {
    let entries: Vec<serde_json::Value> = serde_json::from_str(file).unwrap_or_default();
    let mut nodes = Vec::new();
    for entry in &entries {
        let node = entry.as_str().and_then(|entry| entry.parse().ok());
        let Some(node) = node.filter(|node: &SocketAddr| {
            node.port() != 0 && is_global_unicast(node.ip()) && !nodes.contains(node)
        }) else {
            continue;
        };
        nodes.push(node);
        if nodes.len() == MAX_SNAPSHOT_NODES {
            break;
        }
    }
    nodes
}

/// Nodes of the Board a bootstrap list holds at most. The holder of a place
/// writes any address there, and all the places can be bought, so its nodes
/// never take the room of the snapshot whole: a Board full of dead
/// addresses costs a clean install these places and no more.
pub(super) const BOARD_NODES_PER_SESSION: usize = 16;

/// The nodes of the Board (`Start.network.board_nodes`) a session asks: the
/// usable ones — global unicast with a port, each once — and of them at
/// most [`BOARD_NODES_PER_SESSION`] of all the live places, chosen anew in
/// every session. The order on the Board is the order of records, which
/// their takers choose: the first ones are not taken.
pub(super) fn board_nodes(board: &[SocketAddr]) -> Vec<SocketAddr> {
    let session = RandomState::new();
    choose_board_nodes(board, |node| session.hash_one(node))
}

/// [`board_nodes`] with the choice given: the usable nodes with the least
/// `order`.
pub(super) fn choose_board_nodes(
    board: &[SocketAddr],
    order: impl Fn(&SocketAddr) -> u64,
) -> Vec<SocketAddr> {
    let mut nodes = Vec::new();
    for node in board {
        if node.port() != 0 && is_global_unicast(node.ip()) && !nodes.contains(node) {
            nodes.push(*node);
        }
    }
    nodes.sort_by_key(|node| order(node));
    nodes.truncate(BOARD_NODES_PER_SESSION);
    nodes
}

/// The bootstrap list: the contacts a previous session saved, the user's own
/// nodes, the nodes of the Board, the snapshot of the build, the public
/// names — each address once, at most [`MAX_DHT_BOOTSTRAP_NODES`]. The user's
/// nodes and the names always get their places: the contacts, the nodes of
/// the Board and the snapshot share what is left, in this order.
pub(super) fn bootstrap_list(
    contacts: &[SocketAddr],
    own: &[SocketAddr],
    board: &[SocketAddr],
    snapshot: &[SocketAddr],
    names: &[SocketAddr],
) -> Vec<SocketAddr> {
    let mut kept = Vec::new();
    for node in own.iter().chain(names) {
        if !kept.contains(node) {
            kept.push(*node);
        }
    }
    let mut room = MAX_DHT_BOOTSTRAP_NODES.saturating_sub(kept.len());
    let mut list = Vec::new();
    for (nodes, always) in [
        (contacts, false),
        (own, true),
        (board, false),
        (snapshot, false),
        (names, true),
    ] {
        for node in nodes {
            if list.contains(node) || !always && (room == 0 || kept.contains(node)) {
                continue;
            }
            room -= usize::from(!always);
            list.push(*node);
        }
    }
    // More own nodes and names than the whole list: the last ones are cut.
    list.truncate(MAX_DHT_BOOTSTRAP_NODES);
    list
}
