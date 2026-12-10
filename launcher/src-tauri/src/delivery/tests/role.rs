//! Tests of the role side: what a new role process is told, saved limits and
//! the sharing choice, role events and errors in the status, server lookups.

use super::super::publisher::seeded_in;
use super::super::role::*;
use super::super::*;
use super::*;
use dodged_ipc::{DownloadSpec, Event, Limits, Mode, ObjectSize, Rates, Reachability, Request};
use dodged_net::{
    sealed_object_path, DirectBlobsProtocol, DirectPeer, ObjectId, PackBlobStore, PackStore,
    PackSwarmDownloader, ServeController, BLOBS_ALPN,
};
use dodged_roles::{RestartPolicy, RoleSpec, RoleSupervisor};
use iroh::protocol::Router;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

#[test]
fn opening_library_before_role_restore_includes_installed_packs() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, paths) = temp_state(root.path())?;
    state
        .with_library(|library| {
            library.start_release(test_game(5), [1; 32], 1)?;
            std::fs::write(library.pack_path(&[2; 32]), b"pack")?;
            mark_installed(library, test_game(5), vec![([2; 32], 4)])
        })
        .map_err(anyhow::Error::msg)?;
    drop(state);
    let restarted = Delivery::alone();
    restarted.apply_saved_sharing(Some(true));
    assert!(
        restarted.start_role().is_err(),
        "role cannot precede journal recovery"
    );
    restarted.open_library(&paths).map_err(anyhow::Error::msg)?;
    let requests = restarted.restore_requests();
    assert!(requests.contains(&Request::InstallCommitted { hash: [2; 32] }));
    assert!(requests.contains(&Request::SetMode(Mode::Public)));
    // Resume must reuse the opened journal, not replace active state.
    restarted.open_library(&paths).map_err(anyhow::Error::msg)?;
    assert_eq!(restarted.restore_requests(), requests);
    Ok(())
}

/// The role is started with every library: its arguments name each added
/// one, and a download of a game in an added library goes to that
/// library's store; its pack is installed from that store's cache into that
/// library's packs.
#[test]
fn the_role_gets_every_library_and_a_game_downloads_into_its_own() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let mut paths = Paths::for_test(root.path());
    paths.library = paths.app_data.join("library");
    let added = root.path().join("D").join("DODGEDLibrary");
    std::fs::create_dir_all(&added)?;
    paths.libraries = vec![added.clone()];
    let role = paths.prepare_network_role()?;
    let args = role_args(&role);
    let expected: Vec<std::ffi::OsString> = vec![
        "--dodged-net-root".into(),
        paths.app_data.clone().into(),
        "--dodged-net-library".into(),
        added.clone().into(),
    ];
    assert_eq!(args, expected);
    assert_eq!(role.packs, [paths.library_packs(), added.join("packs")]);

    let state = Delivery::alone();
    state.open_library(&paths).map_err(anyhow::Error::msg)?;
    *lock(&state.role_libraries) = role.libraries.clone();
    let game = test_game(5);
    let pack = b"pack of the added library".to_vec();
    let hash = *blake3::hash(&pack).as_bytes();
    state
        .with_library(|library| {
            library.bind_identity(game, crate::ton_reads::game_identity(game))?;
            library.assign_folder(game, &added, "Snow", 5)?;
            library.start_release(game, [1; 32], 1)?;
            library.set_packs(game, vec![(hash, pack.len() as u64)])
        })
        .map_err(anyhow::Error::msg)?;
    let requests = state.build_download_requests(&[(
        7,
        Some(game),
        hash,
        ObjectSize::Exact(pack.len() as u64),
        None,
    )]);
    let [Request::Download(spec)] = requests.as_slice() else {
        panic!("a download");
    };
    assert_eq!(spec.library, 1);
    assert_eq!(state.role_store(&paths.library), Some(0));
    assert_eq!(state.role_store(&root.path().join("E")), None);
    // The role sealed it in the cache of the added library.
    let store = PackStore::open_roots(vec![
        (role.caches[0].clone(), Some(role.packs[0].clone())),
        (role.caches[1].clone(), Some(role.packs[1].clone())),
    ])?
    .with_free_space_reserve(0);
    let id = ObjectId::from_bytes(hash);
    store.place(id, spec.library)?;
    store.create(id, pack.len() as u64)?;
    store.write_range(id, 0, &pack)?;
    state
        .with_library(|library| mark_installed(library, game, vec![(hash, pack.len() as u64)]))
        .map_err(anyhow::Error::msg)?;
    state
        .install_release(game, &role.caches[0])
        .map_err(anyhow::Error::msg)?;
    assert!(sealed_object_path(&added.join("packs"), id).is_file());
    assert!(!sealed_object_path(&paths.library_packs(), id).exists());
    Ok(())
}

/// §5: main re-hashes the sealed pack, moves it into the library and makes
/// it read-only; the role then serves it from there to another peer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_installed_readonly() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, paths) = temp_state(root.path())?;
    let pack = (0..300_000).map(|i| (i % 253) as u8).collect::<Vec<_>>();
    let hash = *blake3::hash(&pack).as_bytes();
    let id = ObjectId::from_bytes(hash);
    let cache = root.path().join("cache");
    let library = Some(paths.library_packs());
    let store = PackStore::open_with_library(&cache, library.clone())?.with_free_space_reserve(0);
    store.create(id, pack.len() as u64)?;
    store.write_range(id, 0, &pack)?;
    state
        .with_library(|library| {
            library.start_release(test_game(5), [1; 32], 1)?;
            mark_installed(library, test_game(5), vec![(hash, pack.len() as u64)])
        })
        .map_err(anyhow::Error::msg)?;
    state
        .install_release(test_game(5), &cache)
        .map_err(anyhow::Error::msg)?;
    state.prepare(test_game(5));
    assert!(store.commit_install(id)?, "role ack");

    let installed = paths.library_packs().join(format!("{}.pack", id.hex()));
    assert!(!sealed_object_path(&cache, id).exists(), "no cache copy");
    assert!(std::fs::metadata(&installed)?.permissions().readonly());
    assert_eq!(state.status().installed_games, vec![test_game(5)]);

    let provider = Router::builder(loopback_endpoint().await?)
        .accept(
            BLOBS_ALPN,
            DirectBlobsProtocol::with_controller(
                &PackBlobStore::new(store.clone()),
                ServeController::new(Default::default())?,
            ),
        )
        .spawn();
    let client = loopback_endpoint().await?;
    let peer_root = root.path().join("peer");
    let peer_store = PackStore::open(&peer_root)?.with_free_space_reserve(0);
    let peers = vec![DirectPeer::new(loopback(provider.endpoint()))];
    PackSwarmDownloader::new(client.clone(), peer_store, peers)?
        .download(id, pack.len() as u64)
        .await?;
    assert_eq!(std::fs::read(sealed_object_path(&peer_root, id))?, pack);
    provider.shutdown().await?;
    client.close().await;
    drop(store);

    // A restarted role finds the pack in the library by its hash.
    let reopened = PackStore::open_with_library(&cache, library)?;
    let first = reopened.read_range(id, dodged_net::ByteRange::new(0, 16)?)?;
    assert_eq!(first, pack[..16]);
    drop(reopened);
    state.uninstall(test_game(5)).map_err(anyhow::Error::msg)?;
    assert!(!installed.exists() && state.status().installed_games.is_empty());
    Ok(())
}

#[test]
fn saved_network_limits_survive_restart_and_reach_role_start() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    dodged_core::PreferencesService::new(root.path())?.set_network_limits(5 << 20, 10 << 20)?;
    let saved = dodged_core::PreferencesService::new(root.path())?.status()?;
    let state = Delivery::alone();
    state
        .set_limits(
            saved.download_bytes_per_second,
            saved.upload_bytes_per_second,
        )
        .map_err(anyhow::Error::msg)?;
    assert_eq!(
        state.limits(),
        Limits {
            upload_bytes_per_second: 10 << 20,
            download_bytes_per_second: 5 << 20,
            slots: 16,
        }
    );
    // Any positive upload below the floor is raised to 10 MiB/s; 0 stays unlimited.
    state.set_limits(0, 2 << 20).map_err(anyhow::Error::msg)?;
    assert_eq!(
        state.limits().upload_bytes_per_second,
        dodged_core::MIN_UPLOAD_BYTES_PER_SECOND
    );
    state.set_limits(0, 0).map_err(anyhow::Error::msg)?;
    assert_eq!(state.limits().upload_bytes_per_second, 0);
    Ok(())
}

/// R7: the sharing choice survives a launcher restart. On, the new role
/// is switched to Public at once; off, it stays invisible. A saved choice
/// is never `None` again.
#[test]
fn saved_sharing_choice_reaches_the_next_start() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    for choice in [true, false] {
        dodged_core::PreferencesService::new(root.path())?.set_sharing(choice)?;
        let saved = dodged_core::PreferencesService::new(root.path())?
            .status()?
            .sharing;
        assert_eq!(saved, Some(choice));
        let state = Delivery::alone();
        assert_eq!(state.apply_saved_sharing(saved), choice);
        assert_eq!(state.status().requested, choice);
        let mode = if choice {
            Mode::Public
        } else {
            Mode::Invisible
        };
        assert!(state.restore_requests().contains(&Request::SetMode(mode)));
    }
    Ok(())
}

/// Sharing is off by default: only a saved «on» raises the role in Public mode.
#[test]
fn unanswered_sharing_is_off_by_default() {
    for (saved, on) in [(None, false), (Some(false), false), (Some(true), true)] {
        let state = Delivery::alone();
        assert_eq!(state.apply_saved_sharing(saved), on, "{saved:?}");
        assert_eq!(state.status().requested, on);
        assert_eq!(state.sharing_requested(), on);
        let mode = if on { Mode::Public } else { Mode::Invisible };
        assert!(state.restore_requests().contains(&Request::SetMode(mode)));
    }
}

/// A running game with mandatory seeding does not pause sharing in the role,
/// and turning sharing off stops it with `stopped_by_seeding` set.
#[test]
fn mandatory_seeding_keeps_sharing_unpaused_and_stops_when_disabled() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    let game = test_game(9);
    let (token, cancel, stopped) = state
        .begin_operation_with_seeding(game, [3; 32], Phase::Running, true)
        .map_err(anyhow::Error::msg)?;
    assert!(state.native_game_running());
    assert!(!state.should_pause_sharing(), "mandatory seeding stays active");
    assert!(!cancel.load(Ordering::Acquire));
    state.enforce_seeding_disabled();
    assert!(cancel.load(Ordering::Acquire));
    assert!(stopped.load(Ordering::Acquire));
    state.finish_operation(game, token, Err(SEEDING_STOPPED_GAME.to_owned()));

    let (normal_token, normal_cancel, normal_stopped) = state
        .begin_operation_with_seeding(game, [4; 32], Phase::Running, false)
        .map_err(anyhow::Error::msg)?;
    assert!(state.should_pause_sharing(), "normal game pauses sharing");
    state.enforce_seeding_disabled();
    assert!(!normal_cancel.load(Ordering::Acquire));
    assert!(!normal_stopped.load(Ordering::Acquire));
    state.finish_operation(game, normal_token, Ok(()));
    Ok(())
}

/// Seeding gate allows auto-enable on explicit click (`auto_enable = true`)
/// and refuses background resume (`auto_enable = false`) when sharing is off.
#[test]
fn seeding_gate_auto_enables_on_click_and_blocks_background_resume() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    attach_sink_role(&state)?;
    assert!(!state.sharing_requested());
    assert!(state.check_seeding_gate(false).is_err());
    assert!(!state.sharing_requested());
    state.check_seeding_gate(true).map_err(anyhow::Error::msg)?;
    assert!(state.sharing_requested());
    state.stop_role().map_err(anyhow::Error::msg)?;
    Ok(())
}

#[test]
fn consent_never_claims_a_live_network_or_rewards() {
    let state = Delivery::alone();
    assert!(!state.status().requested);
    state.requested.store(true, Ordering::Release);
    let status = state.status();
    assert!(status.requested);
    assert!(!status.active && !status.backend_ready);
    assert!(!Delivery::alone().status().requested);
}

#[test]
fn backend_status_is_taken_from_role_events() {
    let state = Delivery::alone();
    let event = Event::Status {
        mode: Mode::Public,
        public_node_id: Some([4; 32]),
        reachability: Reachability::Open,
        peers: 3,
        rates: Rates {
            download_bytes_per_second: 10,
            upload_bytes_per_second: 20,
        },
        dht_unreachable: false,
    };
    state.apply_event(event);
    let status = state.status();
    assert!(status.active && status.backend_ready);
    assert_eq!(status.mode, "public");
    assert_eq!(status.reachability, "open");
    assert_eq!(status.peers, 3);
    assert!(!status.dht_unreachable);
}

/// The status says that the role could not enter the DHT, and stops saying
/// it with the next status of the role.
#[test]
fn an_unreachable_dht_is_shown_until_the_role_enters_it() {
    let state = Delivery::alone();
    for unreachable in [true, false] {
        state.apply_event(Event::Status {
            mode: Mode::Invisible,
            public_node_id: None,
            reachability: Reachability::Closed,
            peers: 0,
            rates: Rates::default(),
            dht_unreachable: unreachable,
        });
        assert_eq!(state.status().dht_unreachable, unreachable);
    }
}

/// `Start` carries the user's own DHT nodes only; the public names are the
/// role's (`mainline`).
#[test]
fn start_carries_only_the_users_dht_nodes() {
    let state = Delivery::alone();
    assert!(state.dht_bootstrap().is_empty());
    let own = vec!["router.example:6881".to_owned(), "192.0.2.7:1".to_owned()];
    state.set_dht_nodes(own.clone(), false).unwrap();
    let list = state.dht_bootstrap();
    assert_eq!(list, own);
    let network = dodged_ipc::NetworkOptions {
        dht_bootstrap: list,
        mainline: true,
        ..Default::default()
    };
    network.validate().unwrap();
}

/// `Start` names the user's own relays before the relays of the build; an
/// empty field leaves the list of the build.
#[test]
fn the_users_relays_precede_the_relays_of_the_build() {
    let state = Delivery::alone();
    let build = dodged_net::DEFAULT_RELAYS.map(String::from);
    assert_eq!(state.relays().unwrap(), build);
    let own = vec![
        "https://relay.example".to_owned(),
        build[1].clone(),
        "https://192.0.2.7:8443".to_owned(),
    ];
    state.set_relays(own.clone(), false).unwrap();
    let list = state.relays().unwrap();
    assert_eq!(list[..3], own[..]);
    assert_eq!(list.len(), 2 + build.len(), "each relay once");
    let network = dodged_ipc::NetworkOptions {
        relays: list,
        ..Default::default()
    };
    network.validate().unwrap();
    state.set_relays(Vec::new(), false).unwrap();
    assert_eq!(state.relays().unwrap(), build);
}

/// What the publisher wizard asks: only a public node that reports no
/// reachable address is closed from outside.
#[test]
fn only_a_public_node_without_an_address_is_closed_from_outside() {
    let state = Delivery::alone();
    assert!(!state.closed_from_outside(), "no status yet");
    for (mode, reachability, closed) in [
        (Mode::Public, Reachability::Closed, true),
        (Mode::Public, Reachability::Unknown, false),
        (Mode::Invisible, Reachability::Closed, false),
    ] {
        state.apply_event(Event::Status {
            mode,
            public_node_id: None,
            reachability,
            peers: 0,
            rates: Rates::default(),
            dht_unreachable: false,
        });
        assert_eq!(state.closed_from_outside(), closed);
    }
}

/// After any (re)start the role gets the user's sharing choice in both
/// directions and the downloads left unfinished, under the same ids.
#[test]
fn role_restart_restores_mode_and_unfinished_downloads() {
    let state = Delivery::alone();
    let size = ObjectSize::Exact(9);
    let (active, done) = {
        let mut network = state.network.lock().unwrap();
        let active = network.reserve(Some(test_game(5)), [7; 32], size);
        let done = network.reserve(Some(test_game(5)), [8; 32], size);
        network.downloads.get_mut(&done).unwrap().state = DownloadState::Completed;
        (active, done)
    };
    let download = |request_id, hash| {
        Request::Download(DownloadSpec {
            library: 0,
            request_id,
            hash,
            size,
            peers: Vec::new(),
            base: Vec::new(),
            roots: Vec::new(),
        })
    };
    for (public, mode) in [(true, Mode::Public), (false, Mode::Invisible)] {
        state.requested.store(public, Ordering::Release);
        let requests = state.restore_requests();
        assert_eq!(
            requests,
            vec![Request::SetMode(mode), download(active, [7; 32])]
        );
        assert!(!requests.contains(&download(done, [8; 32])));
    }
}

/// The own offers of a game go to the role with the topic of the game, and
/// a new role process is told them again; none left — the topic goes.
#[test]
fn own_offers_reach_the_role_and_its_next_process() {
    let state = Delivery::alone();
    let game = test_game(5);
    let topic = dodged_sdk_proto::change::changes_root(&game.0);
    let offers = |own: Vec<Vec<u8>>| Request::Offers {
        game_key: game.0,
        own,
        others: Vec::new(),
    };
    let many = vec![vec![1; 8]; dodged_sdk_proto::change::MAX_OFFERS + 3];
    state.give_offers(game, many);
    let full = offers(vec![vec![1; 8]; dodged_sdk_proto::change::MAX_OFFERS]);
    let sent = state.sent.lock().unwrap().clone();
    assert_eq!(sent, [full.clone(), Request::Announce { root: topic }]);
    let restored = state.restore_requests();
    assert!(restored.contains(&full) && restored.contains(&Request::Announce { root: topic }));

    state.sent.lock().unwrap().clear();
    state.give_offers(game, Vec::new());
    let sent = state.sent.lock().unwrap().clone();
    let none = offers(Vec::new());
    assert_eq!(sent, [none, Request::Unannounce { root: topic }]);
    let restored = state.restore_requests();
    let named = |request: &Request| match request {
        Request::Offers { .. } => true,
        Request::Announce { root } => *root == topic,
        _ => false,
    };
    assert!(!restored.iter().any(named));
}

/// A showcase object is looked up under a release root this node does not
/// share: its verified bytes announce nothing, at once or after a role
/// restart, and its lookup root stays. A game's download announces its root.
#[test]
fn only_a_game_download_announces_its_root() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    attach_sink_role(&state)?;
    state
        .with_library(|library| library.start_release(test_game(5), [1; 32], 1).map(drop))
        .map_err(anyhow::Error::msg)?;
    let size = ObjectSize::Exact(9);
    let shown = state
        .fetch_object([7; 32], size, [3; 32])
        .map_err(anyhow::Error::msg)?;
    state
        .queue_downloads(test_game(5), vec![([8; 32], size)])
        .map_err(anyhow::Error::msg)?;
    for (request_id, hash) in [(shown, [7; 32]), (shown + 1, [8; 32])] {
        state.apply_event(Event::DownloadProgress {
            request_id,
            hash,
            verified_bytes: 4,
            total_bytes: 9,
            peers: 1,
        });
    }
    let announced = |requests: &[Request]| -> Vec<ObjectHash> {
        let roots = requests.iter().filter_map(|request| match request {
            Request::Announce { root } => Some(*root),
            _ => None,
        });
        roots.collect()
    };
    assert_eq!(announced(&state.sent.lock().unwrap()), vec![[1; 32]]);
    let restored = state.restore_requests();
    assert_eq!(announced(&restored), vec![[1; 32]]);
    assert!(restored.iter().any(|request| matches!(request,
        Request::Download(spec) if spec.request_id == shown && spec.roots == [[3; 32]])));
    state.stop_role().map_err(anyhow::Error::msg)
}

/// `OffersFound` reaches the waiting search by request id, once.
#[test]
fn offers_found_reaches_its_waiting_search() {
    let state = Delivery::alone();
    let (tx, rx) = std::sync::mpsc::channel();
    state.offer_lookups.lock().unwrap().waiting.insert(5, tx);
    let found = dodged_ipc::FoundOffer {
        offer: vec![1; 8],
        node: [2; 32],
        net: "relay".into(),
    };
    for request_id in [4, 5, 5] {
        state.apply_event(Event::OffersFound {
            request_id,
            found: vec![found.clone()],
        });
    }
    assert_eq!(rx.try_recv().unwrap(), vec![found]);
    assert!(rx.try_recv().is_err());
    assert!(state.offer_lookups.lock().unwrap().waiting.is_empty());
}

/// `BoardNodes` reaches the waiting keeper by request id, once.
#[test]
fn board_nodes_reach_their_waiting_keeper() {
    let state = Delivery::alone();
    let (tx, rx) = std::sync::mpsc::channel();
    state.board_lookups.lock().unwrap().waiting.insert(7, tx);
    let node: SocketAddr = "[2a00:1450::1]:6881".parse().unwrap();
    for request_id in [6, 7, 7] {
        state.apply_event(Event::BoardNodes {
            request_id,
            candidates: vec![node],
            silent: 1,
        });
    }
    assert_eq!(rx.try_recv().unwrap(), (vec![node], 1));
    assert!(rx.try_recv().is_err());
    assert!(state.board_lookups.lock().unwrap().waiting.is_empty());
}

/// `ServersFound` reaches the waiting lookup by request id; a role startup
/// failure is reported rather than disguised as an empty server list.
#[test]
fn servers_found_reaches_its_waiting_lookup() {
    let state = Delivery::alone();
    let (tx, rx) = std::sync::mpsc::channel();
    state.server_lookups.lock().unwrap().waiting.insert(5, tx);
    let server: SocketAddr = "127.0.0.1:6881".parse().unwrap();
    state.apply_event(Event::ServersFound {
        request_id: 4,
        servers: vec![],
    });
    state.apply_event(Event::ServersFound {
        request_id: 5,
        servers: vec![server],
    });
    assert_eq!(rx.try_recv().unwrap(), vec![server]);
    assert!(state.server_lookups.lock().unwrap().waiting.is_empty());
    let started = std::time::Instant::now();
    assert!(state
        .find_servers(test_game(7), Duration::from_secs(5))
        .unwrap_err()
        .contains("библиотеки"));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(state.sent.lock().unwrap().is_empty());
}

#[test]
fn server_lookup_keeps_sharing_off_and_cleans_up_reply_and_timeout_waiters() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    let identity = crate::ton_reads::game_identity(test_game(7));
    let expected_key = identity.game_key()?;
    state
        .with_library(|library| library.bind_identity(test_game(7), identity))
        .map_err(anyhow::Error::msg)?;
    assert!(state
        .find_servers(test_game(8), Duration::from_secs(1))
        .unwrap_err()
        .contains("не найдена"));
    attach_sink_role(&state)?;
    let reader = state.clone();
    let lookup =
        std::thread::spawn(move || reader.find_servers(test_game(7), Duration::from_secs(3)));
    let started = std::time::Instant::now();
    let request_id = loop {
        let request = state
            .sent
            .lock()
            .unwrap()
            .iter()
            .find_map(|request| match request {
                Request::FindServers {
                    request_id,
                    game_key,
                } if *game_key == expected_key => Some(*request_id),
                _ => None,
            });
        if let Some(request_id) = request {
            break request_id;
        }
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "lookup was not requested"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let server: SocketAddr = "152.53.136.56:27018".parse()?;
    state.apply_event(Event::ServersFound {
        request_id,
        servers: vec![server],
    });
    assert_eq!(lookup.join().unwrap().unwrap(), vec![server]);
    assert!(
        !state.requested.load(Ordering::Acquire),
        "browsing must not enable sharing"
    );
    assert!(state.server_lookups.lock().unwrap().waiting.is_empty());
    assert!(state
        .find_servers(test_game(7), Duration::from_millis(20))
        .unwrap_err()
        .contains("не ответила"));
    assert!(state.server_lookups.lock().unwrap().waiting.is_empty());
    // A late reply to the expired lookup cannot reach a later request.
    state.apply_event(Event::ServersFound {
        request_id: request_id + 1,
        servers: vec![server],
    });
    assert!(state.server_lookups.lock().unwrap().waiting.is_empty());
    state.stop_role().map_err(anyhow::Error::msg)?;
    Ok(())
}

/// R2: a spent restart budget stops the role with one error instead of
/// one every tick; the monitor ends and the next user action starts a
/// new role.
#[test]
fn spent_restart_budget_stops_the_role_once() -> anyhow::Result<()> {
    let comspec = std::env::var_os("ComSpec").expect("ComSpec");
    // A short-lived process that ignores the IPC; it never speaks frames.
    let spec = RoleSpec {
        executable: comspec.into(),
        args: ["/c", "ping -n 2 127.0.0.1 >nul"].map(Into::into).to_vec(),
        start: Request::Shutdown,
        isolation: dodged_roles::RoleIsolation::JobObject,
        stderr_log: None,
    };
    let policy = RestartPolicy {
        max_attempts: 1,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(1),
    };
    let state = Delivery::alone();
    let stop = Arc::new(AtomicBool::new(false));
    let supervisor = RoleSupervisor::spawn(spec, policy)?;
    *state.role.lock().unwrap() = Some(RoleHandle {
        supervisor,
        stop: stop.clone(),
    });
    let monitor = {
        let (role, stop, state) = (state.role.clone(), stop.clone(), state.clone());
        thread::spawn(move || monitor_role(role, stop, state, Vec::new()))
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !monitor.is_finished() && std::time::Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    assert!(monitor.is_finished(), "{:?}", state.status().error);
    let error = state.status().error.unwrap_or_default();
    assert!(error.contains("остановлена"), "{error}");
    assert!(!state.role_running().map_err(anyhow::Error::msg)?);
    monitor.join().unwrap();
    state.stop_role().map_err(anyhow::Error::msg)
}

#[test]
fn role_errors_are_kept_for_ui_and_cleared_by_next_status() {
    let state = Delivery::alone();
    // A failure main saw itself is shown as main worded it.
    state.role_failed("Сетевая роль завершилась".into());
    let failed = state.status();
    assert!(!failed.backend_ready);
    assert_eq!(failed.error.as_deref(), Some("Сетевая роль завершилась"));
    // The role names its failures by a type; the text a person reads is
    // main's, in Russian, for every one of them.
    use dodged_ipc::Fault;
    for fault in [
        Fault::BadFrame,
        Fault::StartFailed,
        Fault::NotStarted,
        Fault::ModeNotSwitched,
        Fault::BadRequest,
        Fault::DownloadIdActive,
        Fault::InstallMismatch,
        Fault::UnknownObject,
        Fault::ObjectDamaged,
        Fault::TooManyAnnounces,
    ] {
        state.apply_event(Event::Error(fault));
        let shown = state.status().error.unwrap_or_default();
        let russian = shown.chars().filter(|c| ('а'..='я').contains(c)).count();
        assert!(
            russian > 10 && !state.status().backend_ready,
            "{fault:?}: {shown}"
        );
    }

    state.apply_event(Event::Status {
        mode: Mode::Invisible,
        public_node_id: None,
        reachability: Reachability::Unknown,
        peers: 0,
        rates: Rates {
            download_bytes_per_second: 0,
            upload_bytes_per_second: 0,
        },
        dht_unreachable: false,
    });
    let status = state.status();
    assert!(status.error.is_none());
    assert_eq!(status.reachability, "unknown");
}

/// Staged roots of the publish journal are announced after a restart.
#[test]
fn journalled_staged_releases_are_seeded() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = dir.path().join("store");
    let packs = dodged_net::PackStore::open(&store)?.with_free_space_reserve(0);
    let staged = *blake3::hash(b"root").as_bytes();
    let id = dodged_net::ObjectId::from_bytes(staged);
    packs.create(id, 4)?;
    packs.write_range(id, 0, b"root")?;
    let mut book = Book::open(dir.path().join("releases.json"));
    book.journal_publish(GameKey([3; 32]), staged)?;
    book.journal_publish(GameKey([3; 32]), [9; 32])?;
    assert_eq!(seeded_in(&book, &[store.clone()]), vec![staged]);
    Ok(())
}

/// A measurement on a real AppContainer and the real relays of the default
/// list, not a check of the code (policy §5): the network role runs as the
/// launcher starts it — a copy of its program in an AppContainer, the library
/// read-only, the cache, the state and the temp folder writable, the relays
/// of `DEFAULT_RELAYS`, public mode — and serves an object of its cache to a
/// downloader of this host that has no IP transports. Every byte goes through
/// a relay, as to a node whose NAT lets no direct path through. No DHT: the
/// downloader is given the node id of the role and the relays of the list.
/// First `cargo build -p dodged-net --bin dodged_net_role`, then
/// `cargo test -p dodged real_relays_carry_a_download_from_the_sandboxed_role -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real AppContainer and real relays of DEFAULT_RELAYS (n0): 2 MiB from the sandboxed role"]
async fn real_relays_carry_a_download_from_the_sandboxed_role() -> anyhow::Result<()> {
    use anyhow::Context;
    use dodged_roles::{PollResult, RoleSandbox};
    use std::time::Instant;

    /// The profile of the stand goes with it, however it ends.
    struct Profile(String);
    impl Drop for Profile {
        fn drop(&mut self) {
            let _ = dodged_roles::sandbox::delete_profile(&self.0);
        }
    }
    fn next(supervisor: &mut RoleSupervisor) -> anyhow::Result<Event> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match supervisor.poll() {
                PollResult::Event(event) => return Ok(event),
                PollResult::Exited(status) => anyhow::bail!("the role exited: {status}"),
                PollResult::Failed(error) => anyhow::bail!("the role failed: {error}"),
                PollResult::Running => {}
            }
            anyhow::ensure!(Instant::now() < deadline, "no event of the role in 20 s");
            thread::sleep(Duration::from_millis(10));
        }
    }

    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let built = manifest.join("../target/debug/dodged_net_role.exe");
    anyhow::ensure!(
        built.is_file(),
        "first cargo build -p dodged-net --bin dodged_net_role"
    );
    // Own roots next to the other AppContainer fixtures.
    let output = manifest.join("../../.work");
    std::fs::create_dir_all(&output)?;
    let workspace = tempfile::tempdir_in(std::fs::canonicalize(output)?)?;
    let root = workspace.path();
    for directory in [
        "cache/downloads/packs",
        "library/packs",
        "state/net",
        "temp/net",
    ] {
        std::fs::create_dir_all(root.join(directory))?;
    }
    // The object the role serves lies in its cache before it starts.
    let bytes: Vec<u8> = (0..2 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
    let object = ObjectId::from_bytes(*blake3::hash(&bytes).as_bytes());
    let size = bytes.len() as u64;
    {
        let cache = PackStore::open(root.join("cache/downloads/packs"))?;
        let cache = cache.with_free_space_reserve(0);
        cache.create(object, size)?;
        cache.write_range(object, 0, &bytes)?;
    }
    // Cargo hard-links its bin artifact, and the sandbox refuses hard-linked
    // code: the role runs from a copy, as from an installed folder.
    let executable = root.join("net-role.exe");
    std::fs::copy(&built, &executable)?;
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let profile = Profile(format!(
        "DODGED.NetRelay.{}.{}",
        std::process::id(),
        nanos.subsec_nanos()
    ));
    let spec = RoleSpec {
        executable,
        args: vec!["--dodged-net-root".into(), root.as_os_str().to_owned()],
        start: Request::Start {
            mode: Mode::Invisible,
            limits: Limits {
                upload_bytes_per_second: 8 * 1024 * 1024,
                download_bytes_per_second: 0,
                slots: 4,
            },
            network: dodged_ipc::NetworkOptions {
                relays: dodged_net::DEFAULT_RELAYS.map(String::from).to_vec(),
                ..Default::default()
            },
        },
        isolation: dodged_roles::RoleIsolation::AppContainer(RoleSandbox {
            profile_name: profile.0.clone(),
            read_only: vec![root.join("library/packs")],
            writable: vec![
                root.join("cache/downloads/packs"),
                root.join("state/net"),
                root.join("temp/net"),
            ],
            working_directory: root.join("state/net"),
            temp_directory: root.join("temp/net"),
        }),
        stderr_log: Some(root.join("stderr.log")),
    };
    let mut role = RoleSupervisor::spawn(spec, RestartPolicy::default())?;
    let log = || std::fs::read_to_string(root.join("stderr.log")).unwrap_or_default();
    let started = next(&mut role).with_context(log)?;
    anyhow::ensure!(
        matches!(
            started,
            Event::Status {
                mode: Mode::Invisible,
                ..
            }
        ),
        "{started:?}"
    );
    role.send(&Request::SetMode(Mode::Public))?;
    let node = loop {
        match next(&mut role).with_context(log)? {
            Event::Status {
                mode: Mode::Public,
                public_node_id: Some(node),
                ..
            } => break node,
            Event::Status { .. } => {}
            other => anyhow::bail!("{other:?}"),
        }
    };
    let node = iroh::EndpointId::from_bytes(&node)?;
    println!("the role in its AppContainer is public: node {node}");

    // The downloader: only relays, and every relay of the list as the way
    // to the role — its home relay is one of them.
    let relays = dodged_net::DEFAULT_RELAYS.map(|url| url.parse::<iroh::RelayUrl>().unwrap());
    let client = Endpoint::builder(presets::Minimal)
        .relay_mode(iroh::RelayMode::custom(relays.iter().cloned()))
        .clear_address_lookup()
        .clear_ip_transports()
        .bind()
        .await?;
    tokio::time::timeout(Duration::from_secs(30), client.online())
        .await
        .context("no relay of the default list was reached")?;
    let mut addr = EndpointAddr::new(node);
    for relay in relays {
        addr = addr.with_relay_url(relay);
    }
    let received = root.join("received");
    let receiver = PackStore::open(&received)?.with_free_space_reserve(0);
    let mut report = None;
    let begun = Instant::now();
    // The role reaches its relay a moment after it says it is public.
    for attempt in 1..=4 {
        let downloader = PackSwarmDownloader::new(
            client.clone(),
            receiver.clone(),
            vec![DirectPeer::new(addr.clone())],
        )?;
        let download = downloader.download(object, size);
        match tokio::time::timeout(Duration::from_secs(40), download).await {
            Ok(Ok(done)) => {
                report = Some(done);
                break;
            }
            Ok(Err(error)) => println!("attempt {attempt}: {error:#}"),
            Err(_) => println!("attempt {attempt}: nothing in 40 s"),
        }
    }
    let seconds = begun.elapsed().as_secs_f64();
    let report = report
        .with_context(log)
        .context("the role served nothing through a relay")?;
    println!(
        "{size} bytes from the sandboxed role through a relay in {seconds:.1} s ({:.0} KiB/s with the waiting)",
        size as f64 / 1024.0 / seconds
    );
    assert_eq!(report.downloaded_bytes, size);
    assert_eq!(std::fs::read(sealed_object_path(&received, object))?, bytes);
    client.close().await;
    role.shutdown()?;
    Ok(())
}

/// What the tests of the modules above feed delivery: an event of the role,
/// as the monitor takes it from the role's process.
impl Delivery {
    pub(crate) fn hear(&self, event: Event) {
        self.role_event(event);
    }
}

/// A listener hears an event of the role after delivery applied it: the
/// download the event names has ended in the state the listener reads, and
/// no listener applies the event itself.
#[test]
fn listeners_hear_a_role_event_after_it_is_applied() {
    let state = Delivery::alone();
    let hash = [0x41; 32];
    state.downloading(None, hash);
    let request_id = state.network.lock().unwrap().last_request_id;
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (reads, heard) = (state.clone(), seen.clone());
    state.listen(move |notice| {
        if let Notice::Role(Event::DownloadFailed { request_id, .. }) = notice {
            let download = reads.network.lock().unwrap().downloads[request_id].state;
            heard.lock().unwrap().push(download);
        }
    });
    state.hear(Event::DownloadFailed {
        request_id,
        hash,
        reason: "нет раздающих".into(),
    });
    assert_eq!(*seen.lock().unwrap(), [DownloadState::Failed]);
}

/// A wait for an object (`fetch_and_wait`, the updater and the sources of
/// a game) ends with the role's event or the player's cancel; one route of
/// events, in delivery.
#[test]
fn a_wait_for_an_object_ends_with_its_event() {
    let state = Delivery::alone();
    let wait = |request: u64| {
        let (tx, rx) = std::sync::mpsc::channel();
        state.awaited.lock().unwrap().insert(request, tx);
        rx
    };
    let (failed, completed, cancelled) = (wait(7), wait(8), wait(9));
    state.hear(Event::DownloadFailed {
        request_id: 7,
        hash: [0; 32],
        reason: "нет раздающих".into(),
    });
    state.hear(Event::DownloadComplete {
        request_id: 8,
        hash: [0; 32],
        total_bytes: 1,
        downloaded_bytes: 1,
        providers_used: 1,
    });
    state.notify(Notice::Cancelled(9));
    assert_eq!(failed.try_recv(), Ok(Err("нет раздающих".to_owned())));
    assert_eq!(completed.try_recv(), Ok(Ok(())));
    assert_eq!(
        cancelled.try_recv(),
        Ok(Err("загрузка отменена".to_owned()))
    );
    assert!(state.awaited.lock().unwrap().is_empty());
}

/// The role's side of `Accept` without its process: every `Accept` main
/// sends is answered as the role answers it — `PackStore::adopt` on the
/// store, opened once as a running role holds it — until the stand-in is
/// dropped.
struct AcceptingRole {
    stop: Arc<AtomicBool>,
    role: Option<thread::JoinHandle<()>>,
}

impl AcceptingRole {
    fn start(state: &Delivery, store: &std::path::Path) -> anyhow::Result<Self> {
        let packs = PackStore::open(store)?.with_free_space_reserve(0);
        let stop = Arc::new(AtomicBool::new(false));
        let (state, stopped) = (state.clone(), stop.clone());
        let role = thread::spawn(move || {
            let mut answered = 0;
            while !stopped.load(Ordering::Acquire) {
                let sent = state.sent_requests();
                for request in &sent[answered..] {
                    let Request::Accept {
                        request_id,
                        objects,
                        library,
                    } = request
                    else {
                        continue;
                    };
                    for object in objects {
                        let (request_id, hash) = (*request_id, object.hash);
                        let adopted = packs.adopt_in(*library, ObjectId::from_bytes(hash), object.size);
                        state.hear(match adopted {
                            Ok(()) => Event::Accepted { request_id, hash },
                            Err(reason) => Event::Refused {
                                request_id,
                                hash,
                                reason,
                            },
                        });
                    }
                }
                answered = sent.len();
                thread::sleep(Duration::from_millis(5));
            }
        });
        Ok(Self {
            stop,
            role: Some(role),
        })
    }
}

impl Drop for AcceptingRole {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(role) = self.role.take() {
            let _ = role.join();
        }
    }
}

/// The `Accept` requests main sent, each as the hashes it names.
fn accepts(state: &Delivery) -> Vec<Vec<ObjectHash>> {
    let sent = state.sent_requests();
    let accepts = sent.iter().filter_map(|request| match request {
        Request::Accept { objects, .. } => Some(objects.iter().map(|o| o.hash).collect()),
        _ => None,
    });
    accepts.collect()
}

/// The process of the role as delivery holds it: the same one as long as
/// nothing stopped or started the role.
fn role_process(state: &Delivery) -> Arc<AtomicBool> {
    let role = state.role.lock().unwrap();
    role.as_ref().expect("a role").stop.clone()
}

/// A release is laid out for seeding with no lock of delivery held — a
/// download can begin and a game can be removed meanwhile — in the folder
/// `staging` inside the role's store, and the running role is asked to
/// accept it: the role is not stopped. An object the store holds sealed
/// stays as it is, a partial one gives way to the laid out one, and the
/// folder is gone afterwards. A file that is not what its name says is
/// refused by the role, and the publisher is told.
#[test]
fn a_release_is_laid_out_outside_the_lock_and_accepted_by_the_running_role() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = dir.path().join("store");
    let put = |folder: &std::path::Path, bytes: &[u8], whole: bool| -> anyhow::Result<ObjectId> {
        let packs = PackStore::open(folder)?.with_free_space_reserve(0);
        let id = ObjectId::from_bytes(*blake3::hash(bytes).as_bytes());
        packs.create(id, bytes.len() as u64)?;
        if whole {
            packs.write_range(id, 0, bytes)?;
        }
        Ok(id)
    };
    let kept = put(&store, b"held sealed already", true)?;
    let before = std::fs::metadata(sealed_object_path(&store, kept))?.modified()?;
    let partial = put(&store, b"a download that did not end", false)?;
    assert!(!sealed_object_path(&store, partial).is_file());

    let (state, _) = temp_state(&dir.path().join("data"))?;
    attach_sink_role(&state)?;
    let process = role_process(&state);
    let role = AcceptingRole::start(&state, &store)?;
    let (free, during) = (state.clone(), store.clone());
    let staged = state.seed_into(&store, move |staging| {
        assert_eq!(staging.parent(), Some(during.as_path()), "inside the store");
        // The lock of the short transitions is free while the release is
        // laid out: another thread takes it at once.
        let (taken, wait) = std::sync::mpsc::channel();
        thread::spawn(move || taken.send(free.serial().is_ok()));
        let free = wait.recv_timeout(Duration::from_secs(3));
        assert_eq!(free, Ok(true), "the lock is held across the layout");
        for bytes in [
            &b"held sealed already"[..],
            b"a download that did not end",
            b"new",
        ] {
            put(staging, bytes, true).map_err(|error| format!("{error:#}"))?;
        }
        Ok(7)
    }, |_| {});
    assert_eq!(staged, Ok(7));
    let new = ObjectId::from_bytes(*blake3::hash(b"new").as_bytes());
    for (id, bytes) in [
        (partial, &b"a download that did not end"[..]),
        (new, b"new"),
    ] {
        assert_eq!(std::fs::read(sealed_object_path(&store, id))?, bytes);
    }
    let after = std::fs::metadata(sealed_object_path(&store, kept))?.modified()?;
    assert_eq!(before, after, "a sealed object is not replaced");
    assert!(!store.join("staging").exists());
    let mut asked = accepts(&state);
    assert_eq!(asked.len(), 1, "one request for the release");
    asked[0].sort();
    let mut all = [kept, partial, new].map(|id| *id.as_bytes());
    all.sort();
    assert_eq!(asked[0], all);

    // A layout that fails asks the role for nothing and leaves no folder.
    let failed = state.seed_into(&store, |staging| {
        put(staging, b"never seeded", true).map_err(|error| format!("{error:#}"))?;
        Err::<(), _>("релиз не разложен".to_owned())
    }, |_| {});
    assert_eq!(failed.unwrap_err(), "релиз не разложен");
    let never = ObjectId::from_bytes(*blake3::hash(b"never seeded").as_bytes());
    assert!(!sealed_object_path(&store, never).exists() && !store.join("staging").exists());
    assert_eq!(accepts(&state).len(), 1);

    // A file under the name of another object: the role reads it and
    // refuses, the store does not get it, the publisher reads why. What the
    // role did not take is given back before the folder goes.
    let named = ObjectId::from_bytes(*blake3::hash(b"what the name says").as_bytes());
    let given_back = store.with_file_name("given-back");
    std::fs::create_dir_all(&given_back)?;
    let refused = state.seed_into(
        &store,
        |staging| {
            std::fs::write(
                sealed_object_path(staging, named),
                b"other bytes, same size",
            )
            .map_err(|error| error.to_string())
        },
        |staging| {
            let name = sealed_object_path(staging, named);
            std::fs::rename(&name, given_back.join(name.file_name().unwrap())).unwrap();
        },
    );
    assert!(refused.unwrap_err().contains("не приняла"));
    assert!(!sealed_object_path(&store, named).exists() && !store.join("staging").exists());
    assert!(sealed_object_path(&given_back, named).is_file());

    // The same process of the role all along.
    assert!(Arc::ptr_eq(&process, &role_process(&state)));
    assert!(!process.load(Ordering::Acquire) && state.role_running() == Ok(true));
    drop(role);
    state.stop_role().map_err(anyhow::Error::msg)?;
    // The store opens as the role opens it, with every object whole.
    let packs = PackStore::open(&store)?;
    for id in [kept, partial, new] {
        assert_eq!(packs.status(id)?.state, dodged_net::ObjectState::Complete);
    }
    Ok(())
}

/// Defect 4 of the review of 11.11: every published collection and every
/// vote on a launcher version restarted the role and broke all downloads.
/// Both are a curator list — `list.json` and its root, a kilobyte each. Here
/// a collection and then a vote are laid out as the wizard lays them out and
/// handed to the role: it stays the same process, never stopped; it is asked
/// to accept exactly the two objects of each list and holds them; the root
/// of a journalled list is announced at once. A list published again copies
/// nothing and asks the role for nothing.
#[test]
fn publishing_a_collection_and_a_vote_does_not_restart_the_role() -> anyhow::Result<()> {
    use dodged_net::package::{author_list, stage_list, ListPage};
    use dodged_package::{CuratorList, Label};
    let dir = tempfile::tempdir()?;
    let store = dir.path().join("store");
    let (state, _) = temp_state(&dir.path().join("data"))?;
    *state.releases.lock().unwrap() = Book::open(dir.path().join("releases.json"));
    attach_sink_role(&state)?;
    let process = role_process(&state);
    let role = AcceptingRole::start(&state, &store)?;

    let curator = test_game(9);
    let publish = |version: &str, list: &CuratorList| -> anyhow::Result<ObjectHash> {
        let page = ListPage {
            title: "Куратор",
            summary: "",
        };
        let (manifest, bytes) = author_list(&curator.to_hex(), version, page, list, &[])?;
        // Write-ahead, as the wizard journals a `Publish` it signs.
        let root = *blake3::hash(&manifest).as_bytes();
        state
            .journal_publish(curator, root)
            .map_err(anyhow::Error::msg)?;
        let staged = state.seed_into(&store, |staging| {
            let layout = PackStore::open(staging).map_err(|error| format!("{error:#}"))?;
            let staged = stage_list(&layout.with_free_space_reserve(0), &manifest, &bytes, &[]);
            let (hash, _) = staged.map_err(|error| format!("{error:#}"))?;
            Ok(*hash.as_bytes())
        }, |_| {});
        assert_eq!(staged, Ok(root));
        Ok(root)
    };
    let collection = CuratorList {
        picks: Vec::new(),
        labels: Vec::new(),
    };
    let vote = CuratorList {
        picks: Vec::new(),
        labels: vec![Label {
            target: [7; 32],
            rel: Some([8; 32]),
            release: Some(3),
            val: "approve".to_owned(),
            built: None,
            at: Vec::new(),
        }],
    };
    let first = publish("1", &collection)?;
    let second = publish("2", &vote)?;
    assert_ne!(first, second);

    let asked = accepts(&state);
    assert_eq!(asked.len(), 2, "one request for each list");
    for (root, objects) in [first, second].iter().zip(&asked) {
        assert_eq!(objects.len(), 2, "list.json and the root");
        assert!(objects.contains(root));
        for hash in objects {
            assert!(sealed_object_path(&store, ObjectId::from_bytes(*hash)).is_file());
        }
    }
    let sent = state.sent_requests();
    for root in [first, second] {
        assert!(sent.contains(&Request::Announce { root }), "announced");
    }
    // Published again: the store holds both objects, nothing is copied and
    // the role is asked for nothing.
    assert_eq!(publish("2", &vote)?, second);
    assert_eq!(accepts(&state).len(), 2);

    assert!(Arc::ptr_eq(&process, &role_process(&state)));
    assert!(
        !process.load(Ordering::Acquire),
        "the role was never stopped"
    );
    assert_eq!(state.role_running(), Ok(true));
    drop(role);
    state.stop_role().map_err(anyhow::Error::msg)
}

/// What the launcher's updater shares is announced like a release root:
/// a root it no longer names stops being announced, and a new role
/// process is told the roots named last.
#[test]
fn launcher_roots_survive_role_restart() {
    let state = Delivery::alone();
    let set = |hashes: &[u8]| hashes.iter().map(|n| [*n; 32]).collect::<BTreeSet<_>>();
    state.share_launcher(set(&[1, 2]), set(&[1, 2, 3]));
    state.share_launcher(set(&[2, 4]), set(&[2, 4, 5]));
    let sent = state.sent.lock().unwrap().clone();
    let announce = |n: u8| Request::Announce { root: [n; 32] };
    let unannounce = Request::Unannounce { root: [1; 32] };
    assert_eq!(
        sent,
        vec![announce(1), announce(2), unannounce, announce(4)],
        "each root once, the stale one taken back"
    );
    let restored = state.restore_requests();
    let roots: Vec<_> = restored
        .iter()
        .filter(|r| matches!(r, Request::Announce { .. }))
        .cloned()
        .collect();
    assert_eq!(roots, vec![announce(2), announce(4)]);
    // Whether the role announces them is the sharing choice, as for games.
    assert!(restored.contains(&Request::SetMode(Mode::Invisible)));
}

/// A root the updater no longer names stays announced while a game
/// announces it too (here a game download of the same root).
#[test]
fn a_shared_launcher_root_is_not_taken_off() {
    let state = Delivery::alone();
    let mut download = DownloadSnapshot::new(7, Some(test_game(5)), [1; 32], ObjectSize::Exact(32));
    download.verified_bytes = 16;
    download.root = Some([1; 32]);
    state.network.lock().unwrap().downloads.insert(7, download);
    let set = |hashes: &[u8]| hashes.iter().map(|n| [*n; 32]).collect::<BTreeSet<_>>();
    state.share_launcher(set(&[1, 2]), set(&[1, 2]));
    state.share_launcher(set(&[]), set(&[]));
    let sent = state.sent.lock().unwrap().clone();
    assert!(
        !sent.contains(&Request::Unannounce { root: [1; 32] }),
        "{sent:?}"
    );
    assert!(sent.contains(&Request::Unannounce { root: [2; 32] }));
}
