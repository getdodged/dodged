//! Tests of the bootstrap list and of the snapshot of the build.

use super::super::bootstrap::{
    board_nodes, bootstrap_list, choose_board_nodes, parse_snapshot, snapshot,
    BOARD_NODES_PER_SESSION, MAX_SNAPSHOT_NODES,
};
use dodged_ipc::MAX_DHT_BOOTSTRAP_NODES;
use std::net::SocketAddr;

/// `count` different global addresses of network `net`.
fn nodes(net: u8, count: usize) -> Vec<SocketAddr> {
    (0..count)
        .map(|index| {
            SocketAddr::from(([8, net, (index / 250) as u8, (index % 250) as u8 + 1], 6881))
        })
        .collect()
}

/// Policy §5: contacts, the user's nodes, the nodes of the Board, the
/// snapshot, the names — in this order, each address once.
#[test]
fn the_list_is_ordered_and_names_every_address_once() {
    let (contacts, own, snapshot, names) = (nodes(1, 3), nodes(2, 2), nodes(3, 3), nodes(4, 2));
    let board = nodes(6, 3);
    let list = bootstrap_list(&contacts, &own, &board, &snapshot, &names);
    let all = [&contacts[..], &own, &board, &snapshot, &names].concat();
    assert_eq!(list, all);
    let list = bootstrap_list(&contacts, &own, &[], &snapshot, &names);
    let all = [&contacts[..], &own, &snapshot, &names].concat();
    assert_eq!(list, all);

    // A node of the Board that another source names stands once: where it
    // came first, or at the user's nodes or the names.
    let again = [
        board[0],
        contacts[1],
        own[0],
        snapshot[1],
        names[1],
        board[0],
    ];
    let list = bootstrap_list(&contacts, &own, &again, &snapshot, &names);
    let first = [board[0], snapshot[1], snapshot[0], snapshot[2]];
    let expected = [&contacts[..], &own, &first, &names].concat();
    assert_eq!(list, expected);

    // An address of two sources stands once: at the user's nodes or the
    // names when it is one of them, otherwise where it came first.
    let contacts = [contacts[0], own[1], names[0], snapshot[2]];
    let snapshot = [snapshot[0], own[0], snapshot[2], snapshot[0], names[1]];
    let list = bootstrap_list(&contacts, &own, &[], &snapshot, &names);
    let expected = [
        contacts[0],
        contacts[3],
        own[0],
        own[1],
        snapshot[0],
        names[0],
        names[1],
    ];
    assert_eq!(list, expected);
    assert!(bootstrap_list(&[], &[], &[], &[], &[]).is_empty());
}

/// The whole list keeps within the limit; the contacts and then the
/// snapshot are cut, the user's nodes and the names never.
#[test]
fn the_users_nodes_and_the_names_are_never_cut() {
    let (contacts, own, snapshot, names) = (nodes(1, 48), nodes(2, 32), nodes(3, 128), nodes(4, 8));
    let list = bootstrap_list(&contacts, &own, &[], &snapshot, &names);
    assert_eq!(list.len(), MAX_DHT_BOOTSTRAP_NODES);
    let room = MAX_DHT_BOOTSTRAP_NODES - own.len() - names.len();
    let expected = [&contacts[..room], &own, &names].concat();
    assert_eq!(
        list, expected,
        "the contacts took the room, the snapshot none"
    );

    // Few contacts: the snapshot fills what is left.
    let list = bootstrap_list(&contacts[..4], &own, &[], &snapshot, &names);
    let expected = [&contacts[..4], &own, &snapshot[..room - 4], &names].concat();
    assert_eq!(list, expected);

    // A clean install: the snapshot and the names.
    let list = bootstrap_list(&[], &[], &[], &snapshot, &names);
    let room = MAX_DHT_BOOTSTRAP_NODES - names.len();
    assert_eq!(list, [&snapshot[..room], &names].concat());

    // More own nodes than the list holds (the settings allow 16 entries):
    // the limit still holds.
    let list = bootstrap_list(&contacts, &nodes(5, 100), &[], &snapshot, &names);
    assert_eq!(list, nodes(5, MAX_DHT_BOOTSTRAP_NODES));
}

/// The nodes of the Board share the room with the contacts before them and
/// the snapshot after them; they are cut before the user's nodes and the
/// names, and a full Board leaves the snapshot most of a clean install.
#[test]
fn the_board_nodes_stand_between_the_contacts_and_the_snapshot() {
    let (contacts, own, snapshot, names) = (nodes(1, 48), nodes(2, 16), nodes(3, 128), nodes(4, 4));
    let board = board_nodes(&nodes(6, dodged_ipc::MAX_BOARD_NODES));
    assert_eq!(board.len(), BOARD_NODES_PER_SESSION);

    // A clean install: the Board, then the snapshot, then the names.
    let list = bootstrap_list(&[], &[], &board, &snapshot, &names);
    let room = MAX_DHT_BOOTSTRAP_NODES - names.len() - board.len();
    assert_eq!(list, [&board[..], &snapshot[..room], &names].concat());
    assert!(
        room > MAX_DHT_BOOTSTRAP_NODES / 2,
        "the snapshot keeps its room"
    );

    // Saved contacts come first and take their room; the Board gets what
    // they left, the snapshot nothing.
    let list = bootstrap_list(&contacts, &[], &board, &snapshot, &names);
    let room = MAX_DHT_BOOTSTRAP_NODES - names.len() - contacts.len();
    assert_eq!(list, [&contacts[..], &board[..room], &names].concat());

    // With the user's nodes there is no room after the contacts: no node of
    // the Board is asked, the user's nodes and the names all are.
    let list = bootstrap_list(&contacts, &own, &board, &snapshot, &names);
    let room = MAX_DHT_BOOTSTRAP_NODES - own.len() - names.len();
    assert_eq!(list, [&contacts[..room], &own, &names].concat());
}

/// A node of the Board is an address anyone wrote there: only global
/// unicast addresses with a port are asked, each once, and at most 16 of
/// them — not the first of the Board, a choice of the session.
#[test]
fn the_board_nodes_are_usable_addresses_chosen_by_the_session() {
    // 3fff::/20 is a documentation prefix (RFC 9637): global by form,
    // routed nowhere.
    let usable = ["[3fff::1]:6881", "[3fff::2]:1", "8.1.0.1:6881"];
    let usable = usable.map(|node| node.parse::<SocketAddr>().unwrap());
    let written = [
        "[3fff::1]:6881",
        "192.168.1.1:6881",
        "10.0.0.1:6881",
        "172.16.0.1:6881",
        "127.0.0.1:6881",
        "100.64.0.1:6881",
        "169.254.1.1:6881",
        "192.0.2.1:6881",
        "198.51.100.1:6881",
        "203.0.113.1:6881",
        "224.0.0.1:6881",
        "255.255.255.255:6881",
        "0.0.0.0:6881",
        "[::]:6881",
        "[::1]:6881",
        "[fe80::1]:6881",
        "[fd00::1]:6881",
        "[ff02::1]:6881",
        "[2001:db8::1]:6881",
        "[::ffff:8.1.0.1]:6881",
        "[3fff::2]:1",
        "[3fff::3]:0",
        "8.1.0.1:6881",
        "[3fff::1]:6881",
    ];
    let written = written.map(|node| node.parse::<SocketAddr>().unwrap());
    let order = |node: &SocketAddr| usable.iter().position(|kept| kept == node).unwrap() as u64;
    assert_eq!(choose_board_nodes(&written, order), usable);
    let mut chosen = board_nodes(&written);
    chosen.sort_by_key(order);
    assert_eq!(chosen, usable);
    assert!(board_nodes(&[]).is_empty());

    // A full Board, 4 nodes of each of its 10 places: 16 nodes, those the
    // session's order puts first — the last ones written as well as the
    // first.
    let board = nodes(6, dodged_ipc::MAX_BOARD_NODES);
    let last = |node: &SocketAddr| u64::MAX - board.iter().position(|n| n == node).unwrap() as u64;
    let chosen = choose_board_nodes(&board, last);
    let expected = board.iter().rev().take(BOARD_NODES_PER_SESSION);
    assert_eq!(chosen, expected.copied().collect::<Vec<_>>());
    // Two sessions do not ask the same 16 of 40.
    let sessions = (0..8).map(|_| board_nodes(&board)).collect::<Vec<_>>();
    assert!(sessions
        .iter()
        .all(|chosen| chosen.len() == BOARD_NODES_PER_SESSION));
    assert!(sessions.iter().any(|chosen| *chosen != sessions[0]));
    assert!(sessions
        .iter()
        .any(|chosen| chosen[..] != board[..BOARD_NODES_PER_SESSION]));
}

/// The snapshot keeps global unicast addresses with a port, each once, at
/// most 128; anything else is dropped and never an error.
#[test]
fn the_snapshot_keeps_only_usable_addresses() {
    let file = r#"[
        "8.8.8.8:6881", "[2a00:1450::4]:6881", "8.8.8.8:6881", "9.9.9.9:1",
        "192.168.1.1:6881", "10.0.0.1:6881", "127.0.0.1:6881", "100.64.0.1:6881",
        "169.254.1.1:6881", "192.0.2.1:6881", "224.0.0.1:6881", "0.0.0.0:6881",
        "[::1]:6881", "[fe80::1]:6881", "[fd00::1]:6881", "[2001:db8::1]:6881",
        "[::ffff:8.8.8.8]:6881", "8.8.4.4:0", "8.8.4.4", "router.example:6881",
        "8.8.4.4:70000", "", 7, null, ["8.8.4.4:6881"], {"node": "8.8.4.4:6881"}
    ]"#;
    let kept = ["8.8.8.8:6881", "[2a00:1450::4]:6881", "9.9.9.9:1"];
    let kept = kept.map(|node| node.parse::<SocketAddr>().unwrap());
    assert_eq!(parse_snapshot(file), kept);

    let many = serde_json::to_string(&nodes(1, MAX_SNAPSHOT_NODES + 40)).unwrap();
    assert_eq!(parse_snapshot(&many), nodes(1, MAX_SNAPSHOT_NODES));

    for file in [
        "",
        "[]",
        "{}",
        "null",
        "[\"8.8.8.8:6881\"",
        "not json",
        "\"8.8.8.8:6881\"",
    ] {
        assert!(parse_snapshot(file).is_empty(), "{file:?}");
    }
}

/// The file of the build is what its loader keeps: every entry of it is a
/// usable address, written once.
#[test]
fn the_snapshot_of_the_build_is_valid() {
    let file = include_str!("../../../config/dht-snapshot.json");
    let entries: Vec<String> = serde_json::from_str(file).expect("an array of strings");
    assert!(entries.len() <= MAX_SNAPSHOT_NODES);
    let kept = snapshot()
        .iter()
        .map(SocketAddr::to_string)
        .collect::<Vec<_>>();
    assert_eq!(kept, entries);
}
