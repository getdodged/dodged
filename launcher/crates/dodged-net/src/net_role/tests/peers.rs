//! Tests of the directory of seeders through sessions and the role: a
//! seeder that is not open registers at an open node, and a download finds
//! it there.

use super::*;
use crate::open_key;

/// Stage 2 of the relay design, end to end on loopback with a local relay.
/// - The seeder is public but not open: it has no address of its own, as
///   behind a NAT, and reaches the open node over a direct path of its own
///   connection. It has the release and announces nothing.
/// - The open node has no file of the release. It answers the seeder's
///   probe — one answer, which decides nothing: the seeder is not open
///   because it has no address of its own — takes its record and announces
///   the root itself.
/// - The downloader finds the open node in the DHT, learns the seeder from
///   `Find`, connects to it by its key and relay URL (the path may turn
///   direct), downloads, and `Delivered` names the wallet of the seeder's
///   signed record.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_seeder_that_is_not_open_is_found_through_an_open_node() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = object_bytes(9);
    let object = ObjectId(*blake3::hash(&bytes).as_bytes());
    let size = bytes.len() as u64;
    let (_relays, relay_url, _relay) = iroh::test_utils::run_relay_server().await?;
    // The loopback network is built around one key: a node stores an
    // announce only of a key that shares 20 bits with its id. This release
    // root is one whose key shares 24 bits with the key of open nodes.
    let mut release = [0x52; 32];
    release[..4].copy_from_slice(&2_101_134u32.to_le_bytes());
    assert_eq!(content_key(&release)[..3], open_key()[..3]);
    let host = Ipv4Addr::LOCALHOST.into();
    let nodes = crate::discovery::tests::mainline::network(host, open_key()).await;
    let network = NetworkOptions {
        dht_bootstrap: vec![nodes[0].listen_addr().to_string()],
        relays: vec![relay_url.to_string()],
        ..Default::default()
    };
    let public = |session: &Session| session.public.as_ref().expect("public").endpoint().clone();
    let online = |endpoint: Endpoint| async move {
        tokio::time::timeout(Duration::from_secs(20), endpoint.online()).await
    };
    let nothing = BTreeSet::new();
    let seeded = BTreeSet::from([release]);

    let controller = ServeController::new(Default::default())?;
    let mut open = network_session(&root.path().join("open"), controller, network.clone()).await?;
    open.set_mode(Mode::Public).await?;
    online(public(&open)).await?;
    // Nobody to probe with: the own address alone makes the first node open.
    assert!(open.is_open());
    open.upkeep(&nothing);
    let open_id = public(&open).id();

    let controller = ServeController::new(Default::default())?;
    let mut seeder =
        network_session(&root.path().join("seeder"), controller, network.clone()).await?;
    seeder.store.create(object, size)?;
    seeder.store.write_range(object, 0, &bytes)?;
    seeder.behind_nat = true;
    *seeder.tip_wallet.write().unwrap() = Some([0x5e; 32]);
    seeder.set_mode(Mode::Public).await?;
    online(public(&seeder)).await?;
    let seeder_id = public(&seeder).id();
    assert!(!seeder.is_open(), "no address of its own");

    // The seeder's rounds: find the open node, probe, register. The
    // announce of the open node reaches the DHT after its first rounds, so
    // a round that found nobody is repeated at once instead of in minutes.
    // By time, not by count: on a busy machine the announce takes longer.
    let patience = Instant::now() + Duration::from_secs(90);
    loop {
        seeder.upkeep(&seeded);
        seeder.round.take().expect("a round is due").await?;
        if seeder.reachability() == Reachability::Registered || Instant::now() >= patience {
            break;
        }
        *seeder.reach.lock().unwrap() = Default::default();
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert_eq!(seeder.reachability(), Reachability::Registered);
    assert!(!seeder.is_open(), "still no address of its own");
    // One open node is no pair: its answer is not kept.
    assert!(seeder
        .reach
        .lock()
        .unwrap()
        .probe_due(Instant::now() + Duration::from_secs(120)));
    let status = status_event(Some(&seeder), &seeder.controller, &mut RateMeter::default()).await;
    assert!(
        matches!(
            &status,
            Event::Status {
                reachability: Reachability::Registered,
                ..
            }
        ),
        "{status:?}"
    );
    let announced = |session: &Session| session.public_dht.as_ref().expect("DHT").announced();
    assert_eq!(
        announced(&seeder),
        0,
        "a node that is not open announces nothing"
    );
    seeder.upkeep(&seeded);
    assert!(seeder.announce(release).is_ok());
    assert_eq!(announced(&seeder), 0);
    assert!(seeder.round.is_none(), "registered: nothing is due");

    // The open node announces the key of open nodes and, now, the root.
    assert_eq!(announced(&open), 1);
    open.upkeep(&nothing);
    assert_eq!(announced(&open), 2);

    // A lookup names the open node by `DGWHO1` and the seeder by `Find`;
    // the announce of the root reaches the DHT after the first rounds.
    let lookup = |session: Session| async move {
        let patience = Instant::now() + Duration::from_secs(90);
        let found = loop {
            let found = (session.find_providers(release, 8).expect("DHT is on")).await;
            if !found.is_empty() || Instant::now() >= patience {
                break found;
            }
        };
        (session, found)
    };
    let controller = ServeController::new(Default::default())?;
    let searcher = network_session(&root.path().join("s"), controller, network.clone()).await?;
    let (searcher, found) = lookup(searcher).await;
    let ids = found.iter().map(Provider::endpoint_id).collect::<Vec<_>>();
    assert_eq!(
        ids,
        [Some(open_id), Some(seeder_id)],
        "only the open node is in the DHT"
    );
    assert!(found[1].record.addrs.is_empty(), "no IP of the seeder");
    // A client without this relay in its list does not take the seeder.
    let controller = ServeController::new(Default::default())?;
    let no_relay = NetworkOptions {
        relays: Vec::new(),
        ..network.clone()
    };
    let other = network_session(&root.path().join("o"), controller, no_relay).await?;
    let (other, found) = lookup(other).await;
    let ids = found.iter().map(Provider::endpoint_id).collect::<Vec<_>>();
    assert_eq!(ids, [Some(open_id)]);

    let mut role = PipedRole::start_on(&root.path().join("role"), network, NO_PROGRESS_AFTER)?;
    let within = Duration::from_secs(60);
    let done = role.download_from(1, object.0, size, Vec::new(), vec![release], within)?;
    assert!(matches!(done, Event::DownloadComplete { .. }), "{done:?}");
    let providers = delivered(&role, 1)?;
    assert_eq!(
        providers,
        vec![DeliveredBy {
            endpoint_id: *seeder_id.as_bytes(),
            bytes: size,
            tip_wallet: Some([0x5e; 32]),
        }]
    );
    role.shutdown()?;
    // A seeder without an address is not kept for later sessions.
    let cache = root.path().join("role/state/net/providers.json");
    assert!(!cache.exists(), "nothing to cache");
    for session in [open, seeder, searcher, other] {
        session.shutdown().await?;
    }
    Ok(())
}

/// Going invisible ends the public side of the directory: the round stops,
/// the records and the answer of the probe are dropped, and `peers/1` is
/// not served by the invisible endpoint.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invisible_node_serves_no_directory() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let dead = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 1).to_string();
    let controller = ServeController::new(Default::default())?;
    let mut session = dht_session(root.path(), controller, vec![dead]).await?;
    let roots = BTreeSet::from([[1; 32]]);
    session.upkeep(&roots);
    assert!(session.round.is_none(), "an invisible node does nothing");
    assert_eq!(session.reachability(), Reachability::Closed);
    let client = client().await?;
    let invisible = loopback(session.invisible.endpoint());
    assert!(client.connect(invisible, crate::PEERS_ALPN).await.is_err());

    session.set_mode(Mode::Public).await?;
    let public = loopback(session.public.as_ref().expect("public").endpoint());
    client.connect(public, crate::PEERS_ALPN).await?;
    // Open by its own address: it announces the key of open nodes and its
    // root, and a round probes.
    session.upkeep(&roots);
    assert_eq!(session.public_dht.as_ref().expect("DHT").announced(), 2);
    assert!(session.round.is_some());
    assert_eq!(session.reachability(), Reachability::Unknown);
    session.set_mode(Mode::Invisible).await?;
    assert!(session.round.is_none() && session.public_dht.is_none());
    assert_eq!(session.reachability(), Reachability::Closed);
    client.close().await;
    session.shutdown().await
}
