//! Tests of the session: the node key, the invisible and the public
//! endpoints, the mode switch, DHT announcements, lookups and contacts.

use super::*;

#[test]
fn node_key_is_stable_and_never_zero() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let first = load_or_create_node_key(root.path())?;
    let second = load_or_create_node_key(root.path())?;
    assert_eq!(first.public(), second.public());
    assert!(first.to_bytes().iter().any(|byte| *byte != 0));
    assert_eq!(std::fs::read(root.path().join("node.key"))?.len(), 32);
    let names: Vec<_> = std::fs::read_dir(root.path())?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<_, _>>()?;
    assert_eq!(names, ["node.key"], "no temporary file is left");
    Ok(())
}

/// A crash after the temporary key was written but before the rename
/// leaves no `node.key`: the next start writes a full one.
#[test]
fn interrupted_key_write_is_replaced() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    std::fs::write(root.path().join("node.key.tmp"), [7u8; 5])?;
    load_or_create_node_key(root.path())?;
    assert_eq!(std::fs::read(root.path().join("node.key"))?.len(), 32);
    Ok(())
}

/// A link left as `node.key` is refused before the key is read or written,
/// and the link and what it points to stay. A junction needs no right to
/// make links, so it is checked everywhere; a symbolic link to a key file
/// (which the read would follow) only where the account may make one.
#[test]
fn node_key_is_not_read_or_written_through_a_link() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let at = root.path().join("node.key");
    let target = root.path().join("target");
    std::fs::create_dir(&target)?;
    #[cfg(windows)]
    {
        let native = |path: &std::path::Path| path.display().to_string().replace('/', "\\");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([native(&at), native(&target)])
            .output()?;
        assert!(made.status.success(), "mklink /J: {made:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &at)?;
    let refused = load_or_create_node_key(root.path()).unwrap_err();
    assert!(
        format!("{refused:#}").contains("must not be"),
        "{refused:#}"
    );
    assert!(target.is_dir() && std::fs::read_dir(&target)?.next().is_none());
    #[cfg(windows)]
    std::fs::remove_dir(&at)?; // the junction only
    #[cfg(unix)]
    std::fs::remove_file(&at)?;

    let key = root.path().join("other.key");
    std::fs::write(&key, [7u8; 32])?;
    #[cfg(windows)]
    if let Err(error) = std::os::windows::fs::symlink_file(&key, &at) {
        // 1314: this account has no right to make symbolic links.
        assert_eq!(error.raw_os_error(), Some(1314), "symlink fixture: {error}");
        eprintln!("пропуск: ссылку на файл сделать нельзя — {error}");
        return Ok(());
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&key, &at)?;
    let refused = load_or_create_node_key(root.path()).unwrap_err();
    assert!(
        format!("{refused:#}").contains("must not be"),
        "{refused:#}"
    );
    assert!(std::fs::symlink_metadata(&at)?.file_type().is_symlink());
    assert_eq!(std::fs::read(&key)?, [7u8; 32]);
    Ok(())
}

#[test]
fn malformed_node_key_is_rejected() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    std::fs::write(root.path().join("node.key"), [0u8; 3])?;
    assert!(load_or_create_node_key(root.path()).is_err());
    Ok(())
}

/// `FindServers`: the invisible lookup node returns the socket a dedicated
/// server announced under `serverKey(GameKey)`, nothing for another game.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn find_servers_returns_the_announced_server_socket() -> anyhow::Result<()> {
    use futures_lite::StreamExt;
    let root = tempfile::tempdir()?;
    let game = GameKey([7; 32]);
    let nodes =
        crate::discovery::tests::mainline::network(Ipv4Addr::LOCALHOST.into(), server_key(&game))
            .await;
    let entry = nodes[0].listen_addr();
    // A plain node stands in for a game server's announcer (implied port).
    let server = librqbit_dht::DhtBuilder::with_config(librqbit_dht::DhtConfig {
        listen_addr: Some((Ipv4Addr::LOCALHOST, 0).into()),
        bootstrap_addrs: Some(vec![entry.to_string()]),
        ..Default::default()
    })
    .await?;
    let server_socket = server.listen_addr();
    let mut announce = server.get_peers(
        librqbit_dht::Id20::new(server_key(&game)),
        Some(server_socket.port()),
    );
    let _announce = tokio::spawn(async move { while announce.next().await.is_some() {} });
    let controller = ServeController::new(Default::default())?;
    let searcher = dht_session(root.path(), controller, vec![entry.to_string()]).await?;
    let mut found = Vec::new();
    for _ in 0..20 {
        found = searcher.find_servers(game).expect("DHT is on").await;
        if found.contains(&server_socket) {
            break;
        }
    }
    assert_eq!(found, vec![server_socket]);
    assert!(searcher
        .find_servers(GameKey([8; 32]))
        .expect("DHT is on")
        .await
        .is_empty());
    Ok(())
}

/// A step of a release, not a check of the code (policy §5): an invisible,
/// read-only node enters the real Mainline DHT through the four names, stays
/// until its routing table has settled and saves its contacts into the
/// folder `DODGED_DHT_CONTACTS` (`state/dht-contacts.json`, as a launcher
/// does). `tools/dht_snapshot.py` makes the snapshot of the build from such
/// files; every run is a new node and so another part of the network.
/// `DODGED_DHT_CONTACTS=<folder> cargo test -p dodged-net real_mainline_contacts -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real Mainline DHT: an invisible node saves its contacts into DODGED_DHT_CONTACTS"]
async fn real_mainline_contacts_are_saved() -> anyhow::Result<()> {
    use std::time::{Duration, Instant};
    let folder = std::env::var_os("DODGED_DHT_CONTACTS")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("set DODGED_DHT_CONTACTS to a folder"))?;
    let network = NetworkOptions {
        mainline: true,
        ..Default::default()
    };
    let controller = ServeController::new(Default::default())?;
    let session = network_session(&folder, controller, network).await?;
    let search = session.search.as_ref().expect("a bootstrap name resolved");
    let started = Instant::now();
    loop {
        let stats = search.stats();
        let known = stats.routing_table_size + stats.routing_table_size_v6;
        let waited = started.elapsed();
        println!("{:>3} s: {known} nodes in the table", waited.as_secs());
        // Two and a half minutes with nodes, or four minutes whatever came.
        if waited >= Duration::from_secs(150) && known > 0 || waited >= Duration::from_secs(240) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(15)).await;
    }
    session.save_contacts();
    let saved = std::fs::read(folder.join("state").join("dht-contacts.json"))?;
    let saved: Vec<std::net::SocketAddr> = serde_json::from_slice(&saved)?;
    println!("saved {} contacts", saved.len());
    anyhow::ensure!(!saved.is_empty(), "no node of the real DHT answered");
    session.shutdown().await
}

/// A step of a release, not a check of the code (policy §5): the snapshot of
/// the build alone leads an invisible, read-only node into the real Mainline
/// DHT — the list a session makes on a clean install where none of the four
/// names resolved (they are blocked) and no contacts are saved yet. Says how
/// many addresses of the snapshot the list holds, when the first node was
/// known and how the routing table grew; the interface reports an
/// unreachable DHT after 30 s, so the first node has to come sooner.
/// `cargo test -p dodged-net real_mainline_is_entered_by_the_snapshot -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real Mainline DHT: an invisible node enters it through the snapshot of the build alone"]
async fn real_mainline_is_entered_by_the_snapshot_alone() -> anyhow::Result<()> {
    use super::super::bootstrap::{bootstrap_list, snapshot};
    use crate::discovery::MainlineBackend;
    use std::net::Ipv6Addr;
    use std::time::{Duration, Instant};
    let list = bootstrap_list(&[], &[], &[], &snapshot(), &[]);
    println!("{} addresses of the snapshot, no names", list.len());
    anyhow::ensure!(!list.is_empty(), "the snapshot of the build is empty");
    let listen = SocketAddr::new(Ipv6Addr::UNSPECIFIED.into(), 0);
    let search = MainlineBackend::bind(listen, &list, None).await?;
    let started = Instant::now();
    let mut first = None;
    let known = loop {
        let stats = search.stats();
        let known = stats.routing_table_size + stats.routing_table_size_v6;
        let waited = started.elapsed();
        if known > 0 && first.is_none() {
            first = Some(waited);
            println!(
                "the first node is known after {:.1} s",
                waited.as_secs_f64()
            );
        }
        if waited.as_secs() % 5 == 0 {
            println!("{:>3} s: {known} nodes in the table", waited.as_secs());
        }
        if waited >= Duration::from_secs(45) {
            break known;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    anyhow::ensure!(known > 0, "no node of the snapshot led into the DHT");
    anyhow::ensure!(
        first.is_some_and(|first| first < Duration::from_secs(30)),
        "the first node came after the 30 s the interface waits"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invisible_endpoint_refuses_incoming_before_alpn() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let session = session(root.path(), ServeController::new(Default::default())?).await?;
    let client = client().await?;
    for alpn in [crate::BLOBS_ALPN, crate::OUTBOARD_ALPN] {
        let error = client
            .connect(loopback(session.invisible.endpoint()), alpn)
            .await
            .expect_err("invisible endpoint accepted a connection");
        // CONNECTION_REFUSED comes from the incoming filter before the
        // TLS handshake, i.e. before any ALPN is negotiated.
        let message = format!("{error:#}").to_lowercase();
        assert!(message.contains("refused"), "{message}");
    }
    assert_eq!(session.peers(), 0);
    client.close().await;
    session.shutdown().await
}

/// R3.1, protocol §5.1: the public endpoint accepts only its own ALPNs;
/// the removed `delivery-ctl`, `swarm-ctl` and the iroh-blobs ALPN itself
/// are refused like any unknown one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn public_endpoint_does_not_accept_delivery_ctl() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let mut session = session(root.path(), ServeController::new(Default::default())?).await?;
    session.set_mode(Mode::Public).await?;
    let public = loopback(session.public.as_ref().expect("public").endpoint());
    let client = client().await?;
    for refused in [
        b"dodged/delivery-ctl/1".as_slice(),
        b"dodged/swarm-ctl/1",
        iroh_blobs::ALPN,
    ] {
        assert!(client.connect(public.clone(), refused).await.is_err());
    }
    client.connect(public.clone(), crate::BLOBS_ALPN).await?;
    client.connect(public, crate::OUTBOARD_ALPN).await?;
    client.close().await;
    session.shutdown().await
}

/// A public side that cannot be built (DHT port taken) leaves the session
/// invisible with nothing half-open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_public_switch_leaves_session_invisible() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let taken = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    let dead = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 1).to_string();
    let controller = ServeController::new(Default::default())?;
    let mut session = dht_session(root.path(), controller, vec![dead]).await?;
    session.ports.dht = taken.local_addr()?.port();
    assert!(session.set_mode(Mode::Public).await.is_err());
    assert_eq!(session.mode(), Mode::Invisible);
    assert!(session.public_dht.is_none());
    session.ports.dht = 0;
    session.set_mode(Mode::Public).await?;
    assert_eq!(session.mode(), Mode::Public);
    assert!(session.public_dht.is_some());
    session.shutdown().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invisible_key_changes_per_session_and_public_key_is_stable() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let controller = ServeController::new(Default::default())?;
    let mut ids = Vec::new();
    for _ in 0..2 {
        let mut session = session(root.path(), controller.clone()).await?;
        session.set_mode(Mode::Public).await?;
        let public = session.public.as_ref().expect("public endpoint").endpoint();
        ids.push((session.invisible.endpoint().id(), public.id()));
        session.shutdown().await?;
    }
    let stored = load_or_create_node_key(&root.path().join("state"))?.public();
    assert_ne!(ids[0].0, ids[1].0, "invisible key must be one-time");
    assert_eq!(ids[0].1, stored);
    assert_eq!(ids[1].1, stored);
    assert!(ids.iter().all(|(invisible, _)| *invisible != stored));
    Ok(())
}

/// Policy §5: the role announces at most 200 release roots; one more is
/// refused, an announced one again or one after an `Unannounce` is not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn at_most_200_roots_are_announced() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let mut role = PipedRole::start(root.path(), Vec::new(), NO_PROGRESS_AFTER)?;
    let key = |index: u32| {
        let mut root = [0; 32];
        root[..4].copy_from_slice(&index.to_le_bytes());
        root
    };
    // A `GameRunning` answers with `Status`: no error came before it.
    let quiet = |role: &mut PipedRole| -> anyhow::Result<Event> {
        role.send(Request::GameRunning(false))?;
        role.next(
            |event| matches!(event, Event::Status { .. } | Event::Error { .. }),
            Duration::from_secs(10),
        )
    };
    for index in 0..MAX_ROOT_ANNOUNCEMENTS as u32 {
        role.send(Request::Announce { root: key(index) })?;
    }
    role.send(Request::Announce { root: key(0) })?;
    assert!(matches!(quiet(&mut role)?, Event::Status { .. }));
    role.send(Request::Announce { root: key(1000) })?;
    assert!(matches!(
        quiet(&mut role)?,
        Event::Error(Fault::TooManyAnnounces)
    ));
    role.send(Request::Unannounce { root: key(0) })?;
    role.send(Request::Announce { root: key(1000) })?;
    assert!(matches!(quiet(&mut role)?, Event::Status { .. }));
    role.shutdown()
}

/// `Offers` fills what the node gives away by `changes/1` (§5.5); offers
/// above their bounds are refused and change nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offers_are_taken_within_their_bounds() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let mut role = PipedRole::start(root.path(), Vec::new(), NO_PROGRESS_AFTER)?;
    let quiet = |role: &mut PipedRole| -> anyhow::Result<Event> {
        role.send(Request::GameRunning(false))?;
        role.next(
            |event| matches!(event, Event::Status { .. } | Event::Error { .. }),
            Duration::from_secs(10),
        )
    };
    let offers = |own: usize| Request::Offers {
        game_key: [7; 32],
        own: vec![vec![1; dodged_sdk_proto::change::MAX_OFFER_BYTES]; own],
        others: Vec::new(),
    };
    role.send(offers(dodged_sdk_proto::change::MAX_OFFERS))?;
    assert!(matches!(quiet(&mut role)?, Event::Status { .. }));
    role.send(offers(dodged_sdk_proto::change::MAX_OFFERS + 1))?;
    assert!(matches!(quiet(&mut role)?, Event::Error(Fault::BadRequest)));
    role.send(offers(0))?;
    assert!(matches!(quiet(&mut role)?, Event::Status { .. }));
    role.shutdown()
}

/// `FindOffers` is answered by `OffersFound` under its id; more known nodes
/// than one search asks are refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn find_offers_is_answered_under_its_id() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let mut role = PipedRole::start(root.path(), Vec::new(), NO_PROGRESS_AFTER)?;
    let find = |request_id, known: usize| Request::FindOffers {
        request_id,
        game_key: [7; 32],
        known: vec![[1; 32]; known],
    };
    role.send(find(9, dodged_ipc::MAX_ASKED_NODES + 1))?;
    let refused = role.next(|e| matches!(e, Event::Error(_)), Duration::from_secs(10))?;
    assert_eq!(refused, Event::Error(Fault::BadRequest));
    role.send(find(10, dodged_ipc::MAX_ASKED_NODES))?;
    let answer = |e: &Event| matches!(e, Event::OffersFound { .. } | Event::Error(_));
    let found = role.next(answer, Duration::from_secs(10))?;
    let expected = Event::OffersFound {
        request_id: 10,
        found: Vec::new(),
    };
    assert_eq!(found, expected, "nobody is known, no DHT");
    role.shutdown()
}

/// Seeders an open node names cost nothing and are all of the relay
/// network: 16 of them with 32 offers each, answering first, neither take
/// all the places of a search nor push out the offer of another network,
/// nor of a known relay node that answers after 7 of them.
#[test]
fn relay_only_nodes_do_not_push_out_other_networks() {
    use crate::net_role::session::{take_offers, Asked};
    let node = |seed: u8, addrs: Vec<SocketAddr>| Provider {
        record: dodged_sdk_proto::whoami::Record {
            endpoint_id: [seed; 32],
            nonce: [0; 16],
            addrs,
            tip_wallet: None,
            relay_url: Some("https://relay.example./".into()),
        },
        responder: SocketAddr::from(([203, 0, 113, 7], 6881)),
    };
    let honest = node(200, vec![SocketAddr::from(([203, 0, 113, 7], 4000))]);
    let sybils = (0..16)
        .map(|seed| node(seed, Vec::new()))
        .collect::<Vec<_>>();

    let mut asked = Asked::new(None);
    let admitted = sybils.iter().filter(|sybil| asked.admit(sybil)).count();
    assert_eq!(admitted, 8, "relay-only nodes asked");
    assert!(asked.admit(&honest), "a node of another network still is");
    assert!(!asked.admit(&honest), "each node once");

    let known = node(100, Vec::new());
    let mut found = Vec::new();
    for sybil in &sybils[..7] {
        take_offers(
            &mut found,
            sybil,
            vec![vec![1]; dodged_sdk_proto::change::MAX_OFFERS],
        );
    }
    assert_eq!(found.len(), 7 * 4, "a relay node gives its share");
    take_offers(&mut found, &known, vec![vec![3]; 4]);
    assert_eq!(
        found.iter().filter(|found| found.offer == [3]).count(),
        4,
        "the known relay node answering last keeps its offers"
    );
    for sybil in &sybils[7..] {
        take_offers(
            &mut found,
            sybil,
            vec![vec![1]; dodged_sdk_proto::change::MAX_OFFERS],
        );
    }
    assert_eq!(found.len(), dodged_sdk_proto::change::MAX_OFFERS);
    take_offers(&mut found, &honest, vec![vec![2]]);
    assert_eq!(found.len(), dodged_sdk_proto::change::MAX_OFFERS + 1);
    let last = found.last().expect("the honest offer");
    assert_eq!(
        (last.offer.as_slice(), last.net.as_str()),
        (&[2u8][..], "203.0.113.0")
    );
}

/// `FindOffers` (design §9а.8): a public node gives its offers to a game and
/// announces `changesRoot`; an invisible session finds them through the DHT
/// with the node and its network. A session that met the node asks it as a
/// known one, also without the DHT; it asks nobody it does not know.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_offers_of_one_node_are_found_by_another() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let game = [7; 32];
    let topic = dodged_sdk_proto::change::changes_root(&game);
    let host = Ipv4Addr::LOCALHOST.into();
    let nodes = crate::discovery::tests::mainline::network(host, content_key(&topic)).await;
    let bootstrap = vec![nodes[0].listen_addr().to_string()];
    let controller = ServeController::new(Default::default())?;

    let mut giver = dht_session(
        &root.path().join("giver"),
        controller.clone(),
        bootstrap.clone(),
    )
    .await?;
    let offers = vec![
        vec![1; 300],
        vec![2; dodged_sdk_proto::change::MAX_OFFER_BYTES],
    ];
    giver.changes.set(game, offers.clone(), Vec::new());
    giver.set_mode(Mode::Public).await?;
    giver.announce(topic)?;
    let giver_id = *giver
        .public
        .as_ref()
        .expect("public")
        .endpoint()
        .id()
        .as_bytes();

    let searcher =
        dht_session(&root.path().join("searcher"), controller.clone(), bootstrap).await?;
    // The announce reaches nodes near the key after the first rounds.
    for _ in 0..6 {
        let lookup = searcher.find_providers(topic, 1).expect("DHT is on");
        if !lookup.await.is_empty() {
            break;
        }
    }
    let started = Instant::now();
    let found = searcher.find_offers(game, &[]).await;
    assert!(
        started.elapsed() < dodged_ipc::FIND_OFFERS_TIME,
        "ends when quiet"
    );
    let row = |offer: &Vec<u8>| dodged_ipc::FoundOffer {
        offer: offer.clone(),
        node: giver_id,
        net: "127.0.0.0".into(),
    };
    assert_eq!(found, offers.iter().map(row).collect::<Vec<_>>());

    let mut alone = session(&root.path().join("alone"), controller).await?;
    assert!(alone.search.is_none());
    alone.offer_nodes = searcher.offer_nodes.clone();
    let started = Instant::now();
    assert_eq!(alone.find_offers(game, &[giver_id]).await, found);
    assert!(alone.find_offers(game, &[]).await.is_empty());
    assert!(started.elapsed() < dodged_ipc::FIND_OFFERS_TIME, "no wait");
    Ok(())
}

/// Protocol §5.3: the public node answers `DGWHO1` on its DHT socket with
/// a record that carries the tip wallet of `SetTipWallet`, and nothing
/// else carries it; an invisible node has no DHT socket that answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_tip_wallet_is_only_in_the_public_record() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let dead = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 1).to_string();
    let controller = ServeController::new(Default::default())?;
    let mut session = dht_session(root.path(), controller, vec![dead]).await?;
    assert!(session.public_dht.is_none());
    session.set_mode(Mode::Public).await?;
    let dht = session
        .public_dht
        .as_ref()
        .expect("public DHT")
        .listen_addr();
    let id = session.public.as_ref().expect("public").endpoint().id();
    let found = crate::query_whoami(dht, Duration::from_secs(2)).await?;
    assert_eq!(
        (found.endpoint_id(), found.record.tip_wallet),
        (Some(id), None)
    );
    *session.tip_wallet.write().unwrap() = Some([9; 32]);
    let found = crate::query_whoami(dht, Duration::from_secs(2)).await?;
    assert_eq!(found.record.tip_wallet, Some([9; 32]));
    assert!(
        found.responder_addr(&[]).is_some(),
        "a QUIC address at the responder's IP"
    );
    session.set_mode(Mode::Invisible).await?;
    assert!(crate::query_whoami(dht, Duration::from_millis(300))
        .await
        .is_err());
    session.shutdown().await
}

/// Both endpoints of a session get the relays of `Start.network`; without
/// them relay is off. The invisible endpoint refuses incoming connections
/// with relays too. Nothing listens at the relay address of the test.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_endpoints_get_the_relays_of_the_session() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let controller = ServeController::new(Default::default())?;
    let relay = "http://127.0.0.1:1";
    let url: iroh::RelayUrl = relay.parse()?;
    for relays in [vec![relay.to_owned()], Vec::new()] {
        let configured = !relays.is_empty();
        let network = NetworkOptions {
            relays,
            ..Default::default()
        };
        let mut session = network_session(root.path(), controller.clone(), network).await?;
        session.set_mode(Mode::Public).await?;
        let public = session.public.as_ref().expect("public").endpoint().clone();
        let client = client().await?;
        let refused = client
            .connect(loopback(session.invisible.endpoint()), crate::BLOBS_ALPN)
            .await;
        assert!(refused.is_err(), "the invisible endpoint accepted");
        client.connect(loopback(&public), crate::BLOBS_ALPN).await?;
        // `remove_relay` returns the configuration the endpoint had.
        for endpoint in [session.invisible.endpoint(), &public] {
            assert_eq!(endpoint.remove_relay(&url).await.is_some(), configured);
        }
        client.close().await;
        session.shutdown().await?;
    }
    let network = NetworkOptions {
        relays: vec!["relay".into()],
        ..Default::default()
    };
    let unparsed = network_session(root.path(), controller, network).await;
    assert!(unparsed.is_err(), "a relay that is not a URL");
    Ok(())
}

/// Protocol §5.3: the record of a public node names its home relay, and a
/// client adds it to the node's address only when the relay is in the
/// client's own list. The endpoint stands in for the public one: it is on
/// the local test relay.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_home_relay_is_in_the_record_and_used_from_the_clients_list() -> anyhow::Result<()> {
    use dodged_sdk_proto::whoami;
    let (relays, relay_url, _relay) = iroh::test_utils::run_relay_server().await?;
    let endpoint = crate::wire::tests::relay_endpoint(&relays, true).await?;
    let nonce = [7; 16];
    let addrs = record_addrs(&endpoint, true);
    let (record, signature) = whoami_answer(&endpoint, addrs, None, &nonce).expect("an answer");
    let response = whoami::response(&record, &signature, whoami::REQUEST_BYTES).expect("fits");
    let responder = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 6881);
    let record = whoami::accept(&response, &nonce, responder).expect("accepted");
    assert_eq!(record.relay_url, Some(relay_url.to_string()));
    let found = Provider { record, responder };
    let with = |relays: &[iroh::RelayUrl]| {
        let addr = found.responder_addr(relays).expect("an address");
        assert!(addr.ip_addrs().next().is_some());
        addr.relay_urls().cloned().collect::<Vec<_>>()
    };
    let ours = [relay_url];
    assert_eq!(with(&ours), ours);
    assert!(with(&["https://other.example.".parse()?]).is_empty());
    assert!(with(&[]).is_empty());

    // Without a relay the record has no key 5.
    let plain = client().await?;
    let addrs = record_addrs(&plain, true);
    let (record, _) = whoami_answer(&plain, addrs, None, &nonce).expect("an answer");
    assert_eq!(
        whoami::Record::decode(&record).expect("a record").relay_url,
        None
    );
    plain.close().await;
    endpoint.close().await;
    Ok(())
}

/// Only an address of this host's own interfaces goes into the record: the
/// address a NAT shows to the outside, which iroh learns through a relay,
/// is not one.
#[test]
fn only_addresses_of_own_interfaces_are_own() {
    assert!(is_own_address(Ipv4Addr::LOCALHOST.into()));
    for foreign in ["8.8.8.8", "93.184.216.34", "2001:4860:4860::8888"] {
        assert!(!is_own_address(foreign.parse().unwrap()), "{foreign}");
    }
    // The address of the interface with the default route, when the host
    // has one; `connect` on a UDP socket sends nothing.
    let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    if socket.connect(("192.0.2.1", 9)).is_ok() {
        let local = socket.local_addr().unwrap().ip();
        assert!(is_own_address(local), "{local}");
    }
}

/// A flood of `DGWHO1` requests does not bind a socket per address and
/// request: the record addresses are worked out once per period.
#[test]
fn record_addresses_are_worked_out_once_per_period() {
    use crate::net_role::session::Refreshed;
    let addrs = Refreshed::new(Duration::from_secs(1));
    let (start, mut worked) = (Instant::now(), 0);
    for ms in [0, 1, 500, 999, 1000, 1001] {
        let now = start + Duration::from_millis(ms);
        let got = addrs.get(now, || {
            worked += 1;
            worked
        });
        assert_eq!(got, worked, "{ms}");
    }
    assert_eq!(worked, 2, "at 0 and at 1000 ms");
}

/// A start without DNS: no bootstrap name resolves, and the lookup node
/// still runs from the contacts a previous session saved. With nothing saved
/// either there is no DHT.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_contacts_start_the_dht_when_no_name_resolves() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let controller = ServeController::new(Default::default())?;
    let unresolved = vec!["nonexistent.invalid:6881".to_owned()];
    let session = dht_session(root.path(), controller.clone(), unresolved.clone()).await?;
    assert!(session.dht_bootstrap.is_empty() && session.search.is_none());
    assert!(
        session.dht_unreachable(Duration::ZERO),
        "a DHT that could not start is not entered"
    );
    session.shutdown().await?;
    // Saved contacts are global unicast only. This one is in the
    // documentation prefix 3fff::/20 (RFC 9637): nothing is routed there.
    let contact: SocketAddr = "[3fff::1]:6881".parse()?;
    std::fs::create_dir_all(root.path().join("state"))?;
    std::fs::write(
        root.path().join("state/dht-contacts.json"),
        serde_json::to_vec(&[contact])?,
    )?;
    let session = dht_session(root.path(), controller, unresolved).await?;
    assert_eq!(session.dht_bootstrap, vec![contact]);
    assert!(session.search.is_some(), "the saved contacts start the DHT");
    session.shutdown().await
}

/// Policy §5: a new session starts from the DHT contacts the previous one
/// saved in `state/net`, before the bootstrap names; nothing else of the
/// DHT node is kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dht_contacts_are_saved_and_start_the_next_session() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let nodes =
        crate::discovery::tests::mainline::network(Ipv4Addr::LOCALHOST.into(), [3; 20]).await;
    let entry = nodes[0].listen_addr().to_string();
    let controller = ServeController::new(Default::default())?;
    let session = dht_session(root.path(), controller.clone(), vec![entry.clone()]).await?;
    let filled = async {
        while session.search.as_ref().expect("DHT").contacts().len() < 2 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), filled).await?;
    // Contacts seen a moment ago on loopback are no nodes for the Board, and
    // a written node the book does not know is silent.
    let (candidates, silent) = session.board_nodes(&["8.8.8.8:6881".parse()?]);
    assert!(candidates.is_empty());
    assert_eq!(silent, 1);
    session.shutdown().await?;
    let saved: Vec<SocketAddr> =
        serde_json::from_slice(&std::fs::read(root.path().join("state/dht-contacts.json"))?)?;
    assert!(saved.len() >= 2 && saved.len() <= MAX_CONTACTS);
    // The uptime book next to them knows every contact, first seen now.
    let book = super::super::uptime::load(&root.path().join("state"));
    assert!(saved.iter().all(|contact| book.contacts.contains_key(contact)), "{book:?}");
    let next = dht_session(root.path(), controller, vec![entry.clone()]).await?;
    assert_eq!(next.dht_bootstrap[..saved.len()], saved[..]);
    let entry: SocketAddr = entry.parse()?;
    assert!(
        next.dht_bootstrap.contains(&entry),
        "the bootstrap names follow"
    );
    next.shutdown().await
}

/// N4: the public node validates the address of an incoming connection (a
/// QUIC `Retry` the client answers by itself) and closes a connection that
/// asks nothing for a minute; one with an `Observe` subscription stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn public_node_closes_a_connection_without_requests() -> anyhow::Result<()> {
    use crate::serve::{CLOSE_NO_REQUEST, IDLE_CONNECTION};
    use futures_lite::StreamExt;
    use iroh::endpoint::ConnectionError;
    let root = tempfile::tempdir()?;
    let controller = ServeController::new(Default::default())?;
    let mut node = session(root.path(), controller.clone()).await?;
    let bytes = object_bytes(7);
    let object = ObjectId(*blake3::hash(&bytes).as_bytes());
    node.store.create(object, bytes.len() as u64)?;
    node.store.write_range(object, 0, &bytes)?;
    node.set_mode(Mode::Public).await?;
    let addr = loopback(node.public.as_ref().expect("public").endpoint());
    let client = client().await?;
    let silent = crate::connect(&client, addr.clone(), crate::BLOBS_ALPN).await?;
    let asking = crate::connect(&client, addr, crate::BLOBS_ALPN).await?;
    let request = iroh_blobs::protocol::ObserveRequest::new(iroh_blobs::Hash::from(object.0));
    let blobs = PackBlobStore::new(node.store.clone());
    let mut observe = Box::pin(blobs.remote().observe(asking.clone(), request));
    observe.next().await.expect("a first bitfield")?;
    // Both connections are known to the node by now.
    tokio::time::sleep(Duration::from_millis(300)).await;

    controller.sweep(Instant::now() + IDLE_CONNECTION / 2).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(silent.close_reason().is_none(), "half a minute is allowed");
    controller.sweep(Instant::now() + IDLE_CONNECTION).await;
    let closed = tokio::time::timeout(Duration::from_secs(5), silent.closed()).await?;
    assert!(
        matches!(&closed, ConnectionError::ApplicationClosed(close)
            if close.error_code == CLOSE_NO_REQUEST.into()),
        "{closed:?}"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        asking.close_reason().is_none(),
        "a subscription is a request"
    );
    drop(observe);
    client.close().await;
    node.shutdown().await
}

/// `Status.dht_unreachable`: false without a DHT, in a session younger than
/// the entry time and once a node of the network answered; true while the
/// only bootstrap node answers nothing, and false again when it answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dht_unreachable_says_whether_the_dht_was_entered() -> anyhow::Result<()> {
    use crate::discovery::tests::mainline;
    let root = tempfile::tempdir()?;
    let controller = ServeController::new(Default::default())?;
    let (never, soon) = (Duration::from_secs(3600), Duration::ZERO);
    let off = session(&root.path().join("off"), controller.clone()).await?;
    assert!(!off.dht_unreachable(soon), "no DHT is asked for");
    off.shutdown().await?;

    let nodes = mainline::network(Ipv4Addr::LOCALHOST.into(), [5; 20]).await;
    let entry = nodes[0].listen_addr().to_string();
    let joined = dht_session(&root.path().join("joined"), controller.clone(), vec![entry]).await?;
    let wait = async {
        while joined.dht_unreachable(soon) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), wait).await?;
    joined.shutdown().await?;

    // The socket is open and silent: neither an answer nor an ICMP error.
    let silent = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    let bootstrap = vec![silent.local_addr()?.to_string()];
    let alone = dht_session(&root.path().join("alone"), controller, bootstrap).await?;
    assert!(!alone.dht_unreachable(never), "too young to tell");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(alone.dht_unreachable(soon), "nobody answered");
    mainline::answering_node(silent, [6; 20]);
    let wait = async {
        while alone.dht_unreachable(soon) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait).await?;
    alone.shutdown().await
}
