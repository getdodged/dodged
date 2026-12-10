//! Тесты цикла загрузки: кандидаты и Observe, отчёт и прогресс, лимит
//! приёма, докачка и обновление, окно запросов, загрузка через relay.

use super::*;

/// Policy §5: a provider counts after a non-empty Observe. Nine without
/// the object come first; the tenth, beyond the first eight candidates,
/// takes the place of one of them and the download completes at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn candidates_without_data_give_their_place() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(256 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let size = bytes.len() as u64;
    let mut empty = Vec::new();
    for _ in 0..=ACTIVE_CANDIDATES {
        empty.push(empty_observe(size).await?);
    }
    let good = seeder(pack_store(&root, "seed")?, &bytes, None).await?;
    let mut peers = empty.iter().map(peer).collect::<Vec<_>>();
    peers.push(peer(&good));
    let client = endpoint().await?;
    let receiver = pack_store(&root, "receiver")?;
    let downloader = PackSwarmDownloader::new(client.clone(), receiver.clone(), peers)?
        .with_no_progress_after(Duration::from_secs(20));
    let report = timeout(Duration::from_secs(15), downloader.download(object, size)).await??;
    assert_eq!(report.providers_used, 1);
    assert_eq!(
        receiver.read_range(object, ByteRange::new(0, size)?)?,
        bytes
    );
    client.close().await;
    good.shutdown().await?;
    for router in empty {
        router.shutdown().await?;
    }
    Ok(())
}

/// K1-04: a provider with a live empty Observe used to hold a download
/// forever. Without verified bytes for the no-progress time the download
/// stops with `NoProgress` naming that provider.
#[tokio::test]
async fn live_empty_observe_ends_with_no_progress() -> Result<()> {
    let root = tempfile::tempdir()?;
    let object = ObjectId::from(blake3::hash(&payload(GROUP_SIZE)));
    let silent = empty_observe(GROUP_SIZE).await?;
    let client = endpoint().await?;
    let downloader = PackSwarmDownloader::new(
        client.clone(),
        pack_store(&root, "receiver")?,
        vec![peer(&silent)],
    )?
    .with_no_progress_after(Duration::from_secs(1));
    let started = Instant::now();
    let error = timeout(
        Duration::from_secs(20),
        downloader.download(object, GROUP_SIZE),
    )
    .await?
    .expect_err("no data, no completion");
    let stall = error
        .downcast_ref::<NoProgress>()
        .expect("a NoProgress end");
    assert_eq!(stall.silent, vec![silent.endpoint().id()]);
    assert!(!stall.progressed);
    assert!(started.elapsed() >= Duration::from_secs(1));
    assert_eq!(NO_PROGRESS_AFTER, Duration::from_secs(5 * 60));
    silent.shutdown().await?;
    client.close().await;
    Ok(())
}

#[tokio::test]
async fn ended_observe_does_not_wait_for_live_connection() -> Result<()> {
    let root = tempfile::tempdir()?;
    let gets = Arc::new(AtomicUsize::new(0));
    let router = Router::builder(endpoint().await?)
        .accept(
            crate::BLOBS_ALPN,
            FakeProvider {
                size: GROUP_SIZE,
                corrupt: false,
                end_observe: true,
                gets: gets.clone(),
            },
        )
        .spawn();
    let client = endpoint().await?;
    let receiver = pack_store(&root, "receiver")?;
    let object = ObjectId::from(blake3::hash(&payload(GROUP_SIZE)));
    // Verify the exact prerequisite: first empty bitfield is accepted,
    // the stream ends, and the QUIC connection itself stays open.
    let blobs = PackBlobStore::new(receiver.clone());
    let Ok((connection, first, mut observe)) = open_peer(
        &client,
        router.endpoint().addr(),
        &blobs,
        Hash::from(object.0),
    )
    .await
    else {
        panic!("the first empty bitfield is accepted");
    };
    assert_eq!(first.total_bytes(), 0);
    // Remote Observe reports stream EOF as an error item; both EOF and
    // a clean end terminate the subscription without closing QUIC.
    assert!(!matches!(
        timeout(Duration::from_secs(2), observe.next()).await?,
        Some(Ok(_))
    ));
    assert!(connection.conn.close_reason().is_none());
    drop(connection);
    // Such a provider has nothing of the object: it is not asked again and
    // not penalised, and the download ends by the no-progress time.
    let health = Arc::new(PeerHealth::default());
    let downloader = PackSwarmDownloader::new(client.clone(), receiver, vec![peer(&router)])?
        .with_peer_health(health.clone())
        .with_no_progress_after(Duration::from_secs(1));
    let error = timeout(
        Duration::from_secs(10),
        downloader.download(object, GROUP_SIZE),
    )
    .await?
    .expect_err("an ended empty subscription gives no data");
    let stall = error
        .downcast_ref::<NoProgress>()
        .expect("a NoProgress end");
    assert_eq!(stall.silent, vec![router.endpoint().id()]);
    assert!(health.lock().is_eligible(router.endpoint().id()));
    assert_eq!(gets.load(Ordering::SeqCst), 0);
    router.shutdown().await?;
    client.close().await;
    Ok(())
}

#[tokio::test]
async fn complete_local_object_needs_no_peers() -> Result<()> {
    let root = tempfile::tempdir()?;
    let data = payload(2 * GROUP_SIZE + 17);
    let object = ObjectId::from(blake3::hash(&data));
    let store = pack_store(&root, "receiver")?;
    store.create(object, data.len() as u64)?;
    store.write_range(object, 0, &data)?;
    let client = endpoint().await?;
    let downloader = PackSwarmDownloader::new(client.clone(), store, Vec::new())?;
    let report = downloader.download(object, data.len() as u64).await?;
    assert_eq!(report.downloaded_bytes, 0);
    assert_eq!(report.providers_used, 0);
    assert_eq!(report.bytes, data.len() as u64);
    assert!(downloader
        .download(object, data.len() as u64 + 1)
        .await
        .is_err());
    let missing = ObjectId::from(blake3::hash(b"not in local cache"));
    let error = downloader.download(missing, GROUP_SIZE).await.unwrap_err();
    assert!(format!("{error:#}").contains("at least one direct peer"));
    client.close().await;
    Ok(())
}

/// Five partial providers, each with a different stripe of pieces and
/// only bao-imported data: every piece is fetched from a peer that has
/// it, and the object is assembled from all five.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn swarm_sim_5_peers() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(10 * 64 * KIB + 17);
    let hash = Hash::new(&bytes);
    let object = ObjectId::from_bytes(*hash.as_bytes());
    let source = MemStore::new();
    source.add_slice(&bytes).await?;
    let mut routers = Vec::new();
    for index in 0..5u64 {
        let store = pack_store(&root, &format!("provider-{index}"))?;
        store.create(object, bytes.len() as u64)?;
        let mut ranges = ChunkRanges::empty();
        for piece in (index..11).step_by(5) {
            let end = ((piece + 1) * 64 * KIB).min(bytes.len() as u64);
            ranges |= ChunkRanges::bytes(piece * 64 * KIB..end);
        }
        let bao = source.export_bao(hash, ranges.clone()).bao_to_vec().await?;
        PackBlobStore::new(store.clone())
            .import_bao_bytes(hash, ranges, bao)
            .await?;
        routers.push(serve(store, None).await?);
    }
    let receiver = pack_store(&root, "receiver")?;
    let client = endpoint().await?;
    let report = PackSwarmDownloader::new(
        client.clone(),
        receiver.clone(),
        routers.iter().map(peer).collect(),
    )?
    .with_piece_size(64 * KIB)?
    .download(object, bytes.len() as u64)
    .await?;
    assert_eq!(report.providers_used, 5);
    assert_eq!(report.downloaded_bytes, bytes.len() as u64);
    assert_eq!(
        receiver.read_range(object, ByteRange::new(0, bytes.len() as u64)?)?,
        bytes
    );
    client.close().await;
    for router in routers {
        router.shutdown().await?;
    }
    Ok(())
}

/// Two providers, each with every other piece: the report credits each
/// with exactly the bytes it served.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn report_credits_each_provider_with_its_bytes() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(10 * 64 * KIB + 17);
    let size = bytes.len() as u64;
    let hash = Hash::new(&bytes);
    let object = ObjectId::from_bytes(*hash.as_bytes());
    let source = MemStore::new();
    source.add_slice(&bytes).await?;
    let (mut routers, mut expected) = (Vec::new(), std::collections::BTreeMap::new());
    for index in 0..2u64 {
        let store = pack_store(&root, &format!("provider-{index}"))?;
        store.create(object, size)?;
        let (mut ranges, mut served) = (ChunkRanges::empty(), 0);
        for piece in (index..11).step_by(2) {
            let (start, end) = (piece * 64 * KIB, ((piece + 1) * 64 * KIB).min(size));
            ranges |= ChunkRanges::bytes(start..end);
            served += end - start;
        }
        let bao = source.export_bao(hash, ranges.clone()).bao_to_vec().await?;
        let blobs = PackBlobStore::new(store.clone());
        blobs.import_bao_bytes(hash, ranges, bao).await?;
        let blobs = DirectBlobsProtocol::new(BlobsProtocol::new(&blobs, None));
        let router = Router::builder(endpoint().await?)
            .accept(crate::BLOBS_ALPN, blobs)
            .spawn();
        expected.insert(router.endpoint().id(), served);
        routers.push(router);
    }
    let client = endpoint().await?;
    let peers = routers.iter().map(peer).collect::<Vec<_>>();
    let report = PackSwarmDownloader::new(client.clone(), pack_store(&root, "r")?, peers.clone())?
        .with_piece_size(64 * KIB)?
        .download(object, size)
        .await?;
    let mut by_peer = std::collections::BTreeMap::new();
    for piece in &report.pieces {
        *by_peer.entry(piece.peer_id).or_insert(0) += piece.end - piece.start;
    }
    assert_eq!(by_peer, expected);
    assert_eq!(expected.values().sum::<u64>(), size);
    client.close().await;
    for router in routers {
        router.shutdown().await?;
    }
    Ok(())
}

/// Download limit N: the mean receive rate over loopback is N ± 20 %.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn receive_limit_accuracy() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(3 * 1024 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let router = seeder(pack_store(&root, "provider")?, &bytes, None).await?;
    let client = endpoint().await?;
    let limit = 1024 * KIB;
    let started = std::time::Instant::now();
    let report = PackSwarmDownloader::new(
        client.clone(),
        pack_store(&root, "receiver")?,
        vec![peer(&router)],
    )?
    .with_piece_size(256 * KIB)?
    .with_receive_limit(throttled(limit / KIB).await?)
    .download(object, bytes.len() as u64)
    .await?;
    let rate = report.downloaded_bytes as f64 / started.elapsed().as_secs_f64();
    assert_eq!(report.downloaded_bytes, bytes.len() as u64);
    assert!(
        (0.8..=1.2).contains(&(rate / limit as f64)),
        "{rate:.0} B/s for a {limit} B/s limit"
    );
    client.close().await;
    router.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn downloads_from_two_providers_with_progress() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(1024 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let router_a = seeder(pack_store(&root, "a")?, &bytes, None).await?;
    let router_b = seeder(pack_store(&root, "b")?, &bytes, None).await?;
    let receiver = pack_store(&root, "receiver")?;
    let client = endpoint().await?;
    let (progress_tx, mut progress_rx) = tokio::sync::mpsc::channel(16);
    let report = PackSwarmDownloader::new(
        client.clone(),
        receiver.clone(),
        vec![peer(&router_a), peer(&router_b)],
    )?
    .with_piece_size(64 * KIB)?
    // One request per peer: the first ready peer does not take it all.
    .with_peer_window(1)?
    .with_progress_sender(progress_tx)
    .with_progress_request_id(41)
    .download(object, bytes.len() as u64)
    .await?;
    assert_eq!(report.downloaded_bytes, bytes.len() as u64);
    assert_eq!(report.providers_used, 2);
    assert_eq!(
        receiver.read_range(object, ByteRange::new(0, bytes.len() as u64)?)?,
        bytes
    );
    let mut last = None;
    while let Ok(snapshot) = progress_rx.try_recv() {
        assert_eq!((snapshot.request_id, snapshot.object), (41, object));
        last = Some(snapshot.verified_bytes);
    }
    assert_eq!(last, Some(bytes.len() as u64));
    client.close().await;
    router_a.shutdown().await?;
    router_b.shutdown().await?;
    Ok(())
}

/// BitTorrent parity #7: a third peer downloads from a second one while
/// the second is still downloading from the seeder.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn partial_peer_serves_while_downloading() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(1024 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let size = bytes.len() as u64;
    let seed = seeder(
        pack_store(&root, "seed")?,
        &bytes,
        Some(throttled(512).await?),
    )
    .await?;
    let middle_store = pack_store(&root, "middle")?;
    let middle = serve(middle_store.clone(), None).await?;
    let middle_client = endpoint().await?;
    let (progress_tx, mut progress_rx) = tokio::sync::mpsc::channel(64);
    let middle_download = PackSwarmDownloader::new(
        middle_client.clone(),
        middle_store.clone(),
        vec![peer(&seed)],
    )?
    .with_piece_size(64 * KIB)?
    .with_progress_sender(progress_tx);
    let middle_task = tokio::spawn(async move { middle_download.download(object, size).await });
    progress_rx.recv().await.context("middle got a piece")?;

    let last = pack_store(&root, "last")?;
    let last_client = endpoint().await?;
    let last_download =
        PackSwarmDownloader::new(last_client.clone(), last.clone(), vec![peer(&middle)])?
            .with_piece_size(64 * KIB)?;
    let last_task = tokio::spawn(async move { last_download.download(object, size).await });
    // The last peer gets its first pieces before the middle one is done.
    tokio::time::timeout(Duration::from_secs(30), async {
        while last
            .status(object)
            .map_or(0, |status| status.verified_bytes)
            == 0
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    assert!(
        !middle_task.is_finished(),
        "middle must still be downloading"
    );
    middle_task.await??;
    let report = last_task.await??;
    assert_eq!(report.providers_used, 1);
    assert_eq!(last.read_range(object, ByteRange::new(0, size)?)?, bytes);
    middle_client.close().await;
    last_client.close().await;
    seed.shutdown().await?;
    middle.shutdown().await?;
    Ok(())
}

/// Resume after an interrupted download: only the missing pieces are
/// fetched again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resumes_only_missing_pieces_after_interruption() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(1024 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let size = bytes.len() as u64;
    let seed = seeder(
        pack_store(&root, "seed")?,
        &bytes,
        Some(throttled(512).await?),
    )
    .await?;
    let receiver = pack_store(&root, "receiver")?;
    let client = endpoint().await?;
    let (progress_tx, mut progress_rx) = tokio::sync::mpsc::channel(64);
    let first = PackSwarmDownloader::new(client.clone(), receiver.clone(), vec![peer(&seed)])?
        .with_piece_size(64 * KIB)?
        .with_progress_sender(progress_tx);
    let interrupted = tokio::spawn(async move { first.download(object, size).await });
    progress_rx.recv().await.context("first piece")?;
    interrupted.abort();
    let _ = interrupted.await;
    let resumed_from = receiver.status(object)?.verified_bytes;
    assert!(resumed_from > 0 && resumed_from < size);

    let report = PackSwarmDownloader::new(client.clone(), receiver.clone(), vec![peer(&seed)])?
        .with_piece_size(64 * KIB)?
        .download(object, size)
        .await?;
    assert!(report.downloaded_bytes <= size - resumed_from + 64 * KIB);
    assert!(report.downloaded_bytes < size);
    assert_eq!(
        receiver.read_range(object, ByteRange::new(0, size)?)?,
        bytes
    );
    client.close().await;
    seed.shutdown().await?;
    Ok(())
}

/// §5 update: release 2 differs from release 1 in one 16 KiB group. The
/// bao tree comes over `OUTBOARD_ALPN`, the old pack in the library gives
/// every other group, and the swarm fetches only the changed group.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn update_fetches_only_changed_groups() -> Result<()> {
    let root = tempfile::tempdir()?;
    let old = payload(1024 * KIB + 100);
    let mut new = old.clone();
    new[300 * KIB as usize] ^= 0xff;
    let base = ObjectId::from(blake3::hash(&old));
    let object = ObjectId::from(blake3::hash(&new));
    let size = new.len() as u64;
    let seed_store = pack_store(&root, "seed")?;
    seed_store.create(object, size)?;
    seed_store.write_range(object, 0, &new)?;
    let controller = ServeController::new(Default::default())?;
    let blobs = PackBlobStore::new(seed_store.clone());
    let seed = Router::builder(endpoint().await?)
        .accept(
            crate::BLOBS_ALPN,
            DirectBlobsProtocol::with_controller(&blobs, controller.clone()),
        )
        .accept(
            crate::OUTBOARD_ALPN,
            crate::OutboardProtocol::new(seed_store, ServeController::new(Default::default())?),
        )
        .spawn();
    let library = root.path().join("library");
    std::fs::create_dir_all(&library)?;
    std::fs::write(crate::sealed_object_path(&library, base), &old)?;
    let receiver = PackStore::open_with_library(root.path().join("receiver"), Some(library))?
        .with_free_space_reserve(0);
    let client = endpoint().await?;
    let peers = vec![peer(&seed)];

    let base = [dodged_ipc::BasePiece::head(base.0, old.len() as u64)];
    let tree = crate::import_from_base(&client, &receiver, &peers, object, size, &base).await?;
    let tree_size = bao_tree::BaoTree::new(size, iroh_blobs::store::IROH_BLOCK_SIZE);
    assert_eq!(tree, tree_size.outboard_size());
    assert_eq!(
        receiver.status(object)?.verified_bytes,
        size - crate::GROUP_SIZE
    );
    let report = PackSwarmDownloader::new(client.clone(), receiver.clone(), peers)?
        .download(object, size)
        .await?;
    assert_eq!(report.downloaded_bytes, crate::GROUP_SIZE);
    assert_eq!(receiver.read_range(object, ByteRange::new(0, size)?)?, new);
    let sent = controller.stats().await.bytes_sent;
    eprintln!(
        "update of {size} B: tree {tree} B, groups {} B, provider sent {sent} B",
        report.downloaded_bytes
    );
    assert!(sent < 2 * crate::GROUP_SIZE, "provider sent {sent} bytes");
    client.close().await;
    seed.shutdown().await?;
    Ok(())
}

/// A local connection takes the direct path: `direct_ip` names its IP and
/// the download uses the whole request window.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_connection_has_a_direct_ip() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(128 * KIB);
    let router = seeder(pack_store(&root, "seed")?, &bytes, None).await?;
    let client = endpoint().await?;
    let connection = connect(&client, router.endpoint().addr(), crate::BLOBS_ALPN).await?;
    assert!(direct_ip(&connection).is_some());
    connection.close(0u32.into(), b"checked");
    client.close().await;
    router.shutdown().await?;
    Ok(())
}

/// The provider is known only by its EndpointId and relay URL, and no direct
/// path can exist: neither side has an IP transport. The connection and the
/// data go through the local relay. The provider admits the requests
/// without an IP; the client keeps one request in flight, so a provider
/// with two slots per peer refuses none of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_through_a_relay_without_ip_addresses() -> Result<()> {
    let (relays, relay_url, _relay) = iroh::test_utils::run_relay_server().await?;
    let root = tempfile::tempdir()?;
    let bytes = payload(4 * 1024 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let size = bytes.len() as u64;
    let seed = pack_store(&root, "seed")?;
    seed.create(object, size)?;
    seed.write_range(object, 0, &bytes)?;
    let controller = ServeController::new(ServeConfig {
        max_slots: 4,
        max_slots_per_peer: 2,
        upload_kib_per_second: 0,
    })?;
    let provider =
        DirectBlobsProtocol::with_controller(&PackBlobStore::new(seed), controller.clone());
    let router = Router::builder(crate::wire::tests::relay_endpoint(&relays, false).await?)
        .accept(crate::BLOBS_ALPN, provider)
        .spawn();
    let client = crate::wire::tests::relay_endpoint(&relays, false).await?;
    let addr = EndpointAddr::new(router.endpoint().id()).with_relay_url(relay_url);
    assert_eq!(addr.ip_addrs().count(), 0);

    let connection = connect(&client, addr.clone(), crate::BLOBS_ALPN).await?;
    assert_eq!(direct_ip(&connection), None, "the path is the relay");
    connection.close(0u32.into(), b"checked");

    let receiver = pack_store(&root, "receiver")?;
    let downloader = PackSwarmDownloader::new(
        client.clone(),
        receiver.clone(),
        vec![DirectPeer::new(addr)],
    )?;
    let report = timeout(Duration::from_secs(60), downloader.download(object, size)).await??;
    assert_eq!(report.downloaded_bytes, size);
    assert_eq!(
        receiver.read_range(object, ByteRange::new(0, size)?)?,
        bytes
    );
    let stats = controller.stats().await;
    assert!(stats.bytes_sent >= size, "{stats:?}");
    // A window of four requests would have been refused twice at once.
    assert_eq!(stats.requests_rejected, 0, "{stats:?}");
    client.close().await;
    router.shutdown().await?;
    Ok(())
}

/// A measurement on the real relays of the default list (`DEFAULT_RELAYS`,
/// the public servers of n0; policy §5), not a check of the code: two
/// endpoints of this host without IP transports, so the object can only go
/// through a relay, as between two nodes whose NATs let no direct path
/// through. Prints the rate: a seeder drops a request that sends less than
/// 64 KiB/s over its window, so a relay slower than that cannot carry a
/// download.
/// `cargo test -p dodged-net real_relays_carry -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real relays of DEFAULT_RELAYS (n0): 4 MiB through a public relay, prints the rate"]
async fn real_relays_carry_a_download() -> Result<()> {
    let relays = crate::DEFAULT_RELAYS.map(|url| url.parse::<iroh::RelayUrl>().unwrap());
    let relay_endpoint = || async {
        let endpoint = Endpoint::builder(iroh::endpoint::presets::Minimal)
            .relay_mode(iroh::RelayMode::custom(relays.iter().cloned()))
            .clear_address_lookup()
            .clear_ip_transports()
            .bind()
            .await?;
        timeout(Duration::from_secs(30), endpoint.online())
            .await
            .context("no relay of the default list was reached")?;
        anyhow::Ok(endpoint)
    };
    let root = tempfile::tempdir()?;
    let bytes = payload(4 * 1024 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let size = bytes.len() as u64;
    let seed = pack_store(&root, "seed")?;
    seed.create(object, size)?;
    seed.write_range(object, 0, &bytes)?;
    let controller = ServeController::new(Default::default())?;
    let provider =
        DirectBlobsProtocol::with_controller(&PackBlobStore::new(seed), controller.clone());
    let router = Router::builder(relay_endpoint().await?)
        .accept(crate::BLOBS_ALPN, provider)
        .spawn();
    let home = router.endpoint().addr().relay_urls().next().cloned();
    let home = home.context("the seeder has a home relay")?;
    println!("seeder's relay: {home}");
    let client = relay_endpoint().await?;
    let addr = EndpointAddr::new(router.endpoint().id()).with_relay_url(home);

    let receiver = pack_store(&root, "receiver")?;
    let downloader = PackSwarmDownloader::new(
        client.clone(),
        receiver.clone(),
        vec![DirectPeer::new(addr)],
    )?;
    let started = Instant::now();
    let report = timeout(Duration::from_secs(300), downloader.download(object, size)).await??;
    let seconds = started.elapsed().as_secs_f64();
    println!(
        "{size} bytes through the relay in {seconds:.1} s: {:.0} KiB/s; refused requests {}",
        size as f64 / 1024.0 / seconds,
        controller.stats().await.requests_rejected
    );
    assert_eq!(report.downloaded_bytes, size);
    assert_eq!(
        receiver.read_range(object, ByteRange::new(0, size)?)?,
        bytes
    );
    client.close().await;
    router.shutdown().await?;
    Ok(())
}

/// A download closes the connections it opened, however it ends: after two
/// objects in a row from one seeder, and after a download that fails, neither
/// side counts an open connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_leaves_no_open_connection() -> Result<()> {
    let root = tempfile::tempdir()?;
    let seed = pack_store(&root, "seed")?;
    let objects = [payload(256 * KIB), payload(320 * KIB)];
    for bytes in &objects {
        let object = ObjectId::from(blake3::hash(bytes));
        seed.create(object, bytes.len() as u64)?;
        seed.write_range(object, 0, bytes)?;
    }
    let router = serve(seed, None).await?;
    let client = endpoint().await?;
    let receiver = pack_store(&root, "receiver")?;
    // The counters `Session::peers` reads.
    let open = |endpoint: &Endpoint| {
        let socket = &endpoint.metrics().socket;
        let closed = socket.num_conns_closed.get();
        socket.num_conns_opened.get().saturating_sub(closed)
    };
    let all_closed = || async {
        let closed = async {
            while open(&client) + open(router.endpoint()) != 0 {
                sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(Duration::from_secs(5), closed)
            .await
            .context("a download left a connection open")
    };
    for bytes in &objects {
        let object = ObjectId::from(blake3::hash(bytes));
        PackSwarmDownloader::new(client.clone(), receiver.clone(), vec![peer(&router)])?
            .download(object, bytes.len() as u64)
            .await?;
        assert!(client.metrics().socket.num_conns_opened.get() > 0);
        all_closed().await?;
    }
    // A failed download: the seeder has no group of this object.
    let missing = ObjectId::from(blake3::hash(b"nobody has it"));
    PackSwarmDownloader::new(client.clone(), receiver, vec![peer(&router)])?
        .with_no_progress_after(Duration::from_millis(500))
        .download(missing, GROUP_SIZE)
        .await
        .expect_err("no provider has the object");
    all_closed().await?;
    client.close().await;
    router.shutdown().await?;
    Ok(())
}

/// A complete provider whose every Get is answered only after `rtt`,
/// standing in for the round trip of a WAN link.
async fn delayed_seeder(store: PackStore, bytes: &[u8], rtt: Duration) -> Result<Router> {
    use iroh_blobs::provider::events::{EventMask, EventSender, ProviderMessage, RequestMode};
    let object = ObjectId::from(blake3::hash(bytes));
    store.create(object, bytes.len() as u64)?;
    store.write_range(object, 0, bytes)?;
    let mask = EventMask {
        get: RequestMode::Intercept,
        ..EventMask::DEFAULT
    };
    let (sender, mut events) = EventSender::channel(64, mask);
    tokio::spawn(async move {
        while let Some(message) = events.recv().await {
            if let ProviderMessage::GetRequestReceived(message) = message {
                tokio::spawn(async move {
                    sleep(rtt).await;
                    let _ = message.tx.send(Ok(())).await;
                });
            }
        }
    });
    let blobs = PackBlobStore::new(store);
    let protocol = DirectBlobsProtocol::new(BlobsProtocol::new(&blobs, Some(sender)));
    Ok(Router::builder(endpoint().await?)
        .accept(crate::BLOBS_ALPN, protocol)
        .spawn())
}

/// A 50 ms round trip per request: the window of [`PEER_WINDOW`]
/// requests hides it, a single request pays it for every piece.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn peer_window_beats_single_request_under_latency() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(32 * 64 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let size = bytes.len() as u64;
    let router = delayed_seeder(
        pack_store(&root, "seed")?,
        &bytes,
        Duration::from_millis(50),
    )
    .await?;
    let mut elapsed = Vec::new();
    for window in [1, PEER_WINDOW] {
        let receiver = pack_store(&root, &format!("receiver-{window}"))?;
        let client = endpoint().await?;
        let started = Instant::now();
        PackSwarmDownloader::new(client.clone(), receiver, vec![peer(&router)])?
            .with_piece_size(64 * KIB)?
            .with_peer_window(window)?
            .download(object, size)
            .await?;
        let seconds = started.elapsed().as_secs_f64();
        println!(
            "window {window}: {size} bytes in {seconds:.2} s = {:.2} MiB/s",
            size as f64 / (1024.0 * 1024.0) / seconds
        );
        elapsed.push(seconds);
        client.close().await;
    }
    assert!(
        elapsed[1] * 2.0 < elapsed[0],
        "window {PEER_WINDOW} took {:.2} s, one request {:.2} s",
        elapsed[1],
        elapsed[0]
    );
    router.shutdown().await?;
    Ok(())
}

/// Synthetic 2 GiB object from two loopback sources, above the former
/// 512 MiB IPC limit of the group-hash list. Run with
/// `cargo test --release -p dodged-net --lib two_gib -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "writes 4 GiB to the temp directory; run explicitly"]
async fn two_gib_from_two_sources() -> Result<()> {
    const MIB: u64 = 1024 * 1024;
    const SIZE: u64 = 2048 * MIB;
    let root = tempfile::tempdir()?;
    let chunk = |index: u64| {
        (0..MIB)
            .map(|offset| ((index * MIB + offset) as u32).wrapping_mul(2_654_435_761) as u8)
            .collect::<Vec<_>>()
    };
    let mut hasher = blake3::Hasher::new();
    for index in 0..SIZE / MIB {
        hasher.update(&chunk(index));
    }
    let object = ObjectId::from(hasher.finalize());
    // Both sources serve one provider store from two endpoints.
    let provider = pack_store(&root, "provider")?;
    provider.create(object, SIZE)?;
    for index in 0..SIZE / MIB {
        provider.write_range(object, index * MIB, &chunk(index))?;
    }
    let source_a = serve(provider.clone(), None).await?;
    let source_b = serve(provider, None).await?;
    let receiver = pack_store(&root, "receiver")?;
    let client = endpoint().await?;
    let started = Instant::now();
    let report = PackSwarmDownloader::new(
        client.clone(),
        receiver.clone(),
        vec![peer(&source_a), peer(&source_b)],
    )?
    .download(object, SIZE)
    .await?;
    let elapsed = started.elapsed();
    assert_eq!(report.providers_used, 2);
    assert_eq!(receiver.status(object)?.state, crate::ObjectState::Complete);
    println!(
        "two_gib_from_two_sources: {SIZE} bytes in {:.2} s = {:.1} MiB/s",
        elapsed.as_secs_f64(),
        SIZE as f64 / MIB as f64 / elapsed.as_secs_f64()
    );
    client.close().await;
    source_a.shutdown().await?;
    source_b.shutdown().await?;
    Ok(())
}

/// N2: sixteen providers that claim the whole object and refuse every
/// request for their limits take all the places of a download. Each loses
/// its place after the time it had to give verified bytes, so the honest
/// seventeenth gets one and the download completes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn providers_that_give_nothing_lose_their_place() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(256 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let size = bytes.len() as u64;
    let mut routers = Vec::new();
    for _ in 0..MAX_OPEN_CANDIDATES {
        let router = Router::builder(endpoint().await?)
            .accept(crate::BLOBS_ALPN, AlwaysBusy)
            .spawn();
        routers.push(router);
    }
    routers.push(seeder(pack_store(&root, "seed")?, &bytes, None).await?);
    let good = routers.last().expect("seeder").endpoint().id();
    let client = endpoint().await?;
    let receiver = pack_store(&root, "receiver")?;
    let downloader = PackSwarmDownloader::new(
        client.clone(),
        receiver.clone(),
        routers.iter().map(peer).collect(),
    )?
    .with_idle_after(Duration::from_secs(1))
    .with_no_progress_after(Duration::from_secs(60));
    let report = timeout(Duration::from_secs(30), downloader.download(object, size)).await??;
    assert!(report.pieces.iter().all(|piece| piece.peer_id == good));
    assert_eq!(
        receiver.read_range(object, ByteRange::new(0, size)?)?,
        bytes
    );
    client.close().await;
    for router in routers {
        router.shutdown().await?;
    }
    Ok(())
}

/// N8: a provider that gives less than the minimum rate loses its place and
/// its piece is requested from another. With one source at a time and one
/// request per provider no endgame copy helps: without the rule the slow
/// provider (4 KiB/s) would hold the download for minutes. The fast one,
/// passed over while the slow one sends, keeps its place and takes the piece
/// at once: the download ends within a few windows whoever was asked first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slow_provider_loses_its_piece_to_another() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(1024 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let size = bytes.len() as u64;
    let slow = seeder(
        pack_store(&root, "slow")?,
        &bytes,
        Some(throttled(4).await?),
    )
    .await?;
    let fast = seeder(pack_store(&root, "fast")?, &bytes, None).await?;
    let client = endpoint().await?;
    let receiver = pack_store(&root, "receiver")?;
    let downloader = PackSwarmDownloader::new(
        client.clone(),
        receiver.clone(),
        vec![peer(&slow), peer(&fast)],
    )?
    .with_max_parallel(1)?
    .with_peer_window(1)?
    .with_idle_after(Duration::from_secs(4))
    .with_no_progress_after(Duration::from_secs(120));
    let report = timeout(Duration::from_secs(20), downloader.download(object, size)).await??;
    let from_fast = report
        .pieces
        .iter()
        .filter(|piece| piece.peer_id == fast.endpoint().id());
    assert!(from_fast.map(|piece| piece.end - piece.start).sum::<u64>() > 0);
    assert_eq!(
        receiver.read_range(object, ByteRange::new(0, size)?)?,
        bytes
    );
    client.close().await;
    slow.shutdown().await?;
    fast.shutdown().await?;
    Ok(())
}

/// N7: providers that have nothing of the object end the round at once, not
/// after the no-progress time, and are named silent for the next lookup.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn round_ends_at_once_when_nobody_has_the_object() -> Result<()> {
    let root = tempfile::tempdir()?;
    let other = payload(64 * KIB);
    let routers = [
        seeder(pack_store(&root, "a")?, &other, None).await?,
        seeder(pack_store(&root, "b")?, &other, None).await?,
    ];
    let missing = ObjectId::from(blake3::hash(b"nobody has it"));
    let client = endpoint().await?;
    let downloader = PackSwarmDownloader::new(
        client.clone(),
        pack_store(&root, "receiver")?,
        routers.iter().map(peer).collect(),
    )?;
    // The default no-progress time: five minutes.
    let error = timeout(
        Duration::from_secs(20),
        downloader.download(missing, GROUP_SIZE),
    )
    .await?
    .expect_err("nobody has the object");
    let stall = error
        .downcast_ref::<NoProgress>()
        .expect("a NoProgress end");
    assert_eq!(stall.silent.len(), 2);
    assert!(!stall.busy && !stall.progressed);
    client.close().await;
    for router in routers {
        router.shutdown().await?;
    }
    Ok(())
}

/// A provider that refuses an Observe subscription for its limits is busy,
/// not absent: the download comes back to it. Filling the provider's per-IP
/// Observe limit makes the next subscription fail with `ERR_LIMIT`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn observe_refused_for_the_limit_is_busy_not_absent() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(64 * KIB);
    let hash = Hash::new(&bytes);
    let controller = ServeController::new(Default::default())?;
    let router = seeder(pack_store(&root, "seed")?, &bytes, Some(controller)).await?;
    let blobs = PackBlobStore::new(pack_store(&root, "receiver")?);
    let other = endpoint().await?;
    let mut held = Vec::new();
    let per_conn = crate::serve::MAX_OBSERVERS_PER_CONNECTION;
    let conns = crate::serve::MAX_OBSERVERS_PER_IP.div_ceil(per_conn);
    for _ in 0..conns {
        let connection = connect(&other, router.endpoint().addr(), crate::BLOBS_ALPN).await?;
        for _ in 0..per_conn {
            if held.len() >= crate::serve::MAX_OBSERVERS_PER_IP as usize {
                break;
            }
            let request = iroh_blobs::protocol::ObserveRequest::new(hash);
            let mut observe = Box::pin(blobs.remote().observe(connection.clone(), request));
            observe.next().await.context("a first bitfield")??;
            held.push(observe);
        }
    }
    let client = endpoint().await?;
    let refused = open_peer(&client, router.endpoint().addr(), &blobs, hash).await;
    assert!(matches!(refused, Err(PeerEvent::Busy)));
    drop(held);
    other.close().await;
    client.close().await;
    router.shutdown().await?;
    Ok(())
}

/// A size nobody verified does not block the object. A request with a wrong
/// declared size fails — without providers, and with a provider of the real
/// object — and leaves an object of that size without a verified group; the
/// download with the right size then succeeds. The complete object keeps
/// its size: the wrong one is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrong_declared_size_does_not_block_the_object() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(128 * KIB + 17);
    let object = ObjectId::from(blake3::hash(&bytes));
    let (size, wrong) = (bytes.len() as u64, 512 * KIB);
    let provider = seeder(pack_store(&root, "seed")?, &bytes, None).await?;
    let client = endpoint().await?;
    let receiver = pack_store(&root, "receiver")?;
    let downloader = |peers| {
        PackSwarmDownloader::new(client.clone(), receiver.clone(), peers)
            .map(|downloader| downloader.with_no_progress_after(Duration::from_secs(2)))
    };

    let alone = downloader(Vec::new())?;
    assert!(alone.download(object, wrong).await.is_err());
    assert_eq!(receiver.status(object)?.size, wrong);
    let misled = downloader(vec![peer(&provider)])?;
    let failed = timeout(Duration::from_secs(60), misled.download(object, wrong)).await?;
    assert!(failed.is_err(), "no group passes under a wrong size");
    let left = receiver.status(object)?;
    assert_eq!((left.size, left.verified_bytes), (wrong, 0));

    let right = downloader(vec![peer(&provider)])?;
    let report = timeout(Duration::from_secs(30), right.download(object, size)).await??;
    assert_eq!(report.downloaded_bytes, size);
    assert_eq!(
        receiver.read_range(object, ByteRange::new(0, size)?)?,
        bytes
    );
    let refused = alone.download(object, wrong).await.unwrap_err();
    assert!(format!("{refused:#}").contains("different shape"));
    client.close().await;
    provider.shutdown().await?;
    Ok(())
}

/// Two requests for one object with different sizes at once. While the
/// running download has no verified group, the later request registers the
/// object anew and completes; the earlier one ends with "local object was
/// removed". Once a download has a verified group its size is proven: a
/// request with another size fails at once and the download goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_later_size_wins_only_before_the_first_verified_group() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(512 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let (size, wrong) = (bytes.len() as u64, 96 * KIB);
    let client = endpoint().await?;
    let receiver = pack_store(&root, "receiver")?;
    let until = |done: fn(&crate::ObjectStatus) -> bool| {
        let receiver = receiver.clone();
        timeout(Duration::from_secs(20), async move {
            while !receiver.status(object).is_ok_and(|status| done(&status)) {
                sleep(Duration::from_millis(10)).await;
            }
        })
    };

    // A wrong size in flight: its provider never has a group to give.
    let silent = empty_observe(wrong).await?;
    let misled = PackSwarmDownloader::new(client.clone(), receiver.clone(), vec![peer(&silent)])?
        .with_no_progress_after(Duration::from_secs(60));
    let misled = tokio::spawn(async move { misled.download(object, wrong).await });
    until(|status| status.verified_bytes == 0).await?;
    // The right size arrives: a slow provider, so the download is in flight.
    let slow = seeder(
        pack_store(&root, "seed")?,
        &bytes,
        Some(throttled(128).await?),
    )
    .await?;
    let right = PackSwarmDownloader::new(client.clone(), receiver.clone(), vec![peer(&slow)])?
        .with_piece_size(64 * KIB)?;
    let right = tokio::spawn(async move { right.download(object, size).await });
    let ended = timeout(Duration::from_secs(20), misled)
        .await??
        .unwrap_err();
    assert!(format!("{ended:#}").contains("local object was removed"));

    until(|status| status.verified_bytes > 0).await?;
    let late = PackSwarmDownloader::new(client.clone(), receiver.clone(), vec![peer(&silent)])?;
    let refused = late.download(object, wrong).await.unwrap_err();
    assert!(format!("{refused:#}").contains("different shape"));
    let report = timeout(Duration::from_secs(60), right).await???;
    assert_eq!(report.bytes, size);
    assert_eq!(
        receiver.read_range(object, ByteRange::new(0, size)?)?,
        bytes
    );
    client.close().await;
    silent.shutdown().await?;
    slow.shutdown().await?;
    Ok(())
}

/// Four parallel downloads sharing one `PeerHealth` and one `ConnectionPool`
/// against a single 2-slot seeder must finish cleanly over one pooled QUIC
/// connection without `ERR_LIMIT` poisoning `PeerHealth` for sibling downloads.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn err_limit_and_connection_pool_keep_parallel_downloads_moving() -> Result<()> {
    let root = tempfile::tempdir()?;
    let seed_store = pack_store(&root, "seed")?;
    let mut objects = Vec::new();
    for index in 0u8..4 {
        let data: Vec<u8> = (0..(256 * KIB))
            .map(|i| ((i as u8).wrapping_mul(17)).wrapping_add(index))
            .collect();
        let id = ObjectId::from(blake3::hash(&data));
        seed_store.create(id, data.len() as u64)?;
        seed_store.write_range(id, 0, &data)?;
        objects.push((id, data.len() as u64, data));
    }
    let controller = ServeController::new(crate::ServeConfig {
        max_slots: 2,
        max_slots_per_peer: 2,
        upload_kib_per_second: 0,
    })?;
    let router = {
        let endpoint = endpoint().await?;
        let blobs =
            crate::DirectBlobsProtocol::with_controller(&PackBlobStore::new(seed_store), controller);
        iroh::protocol::Router::builder(endpoint)
            .accept(crate::BLOBS_ALPN, blobs)
            .spawn()
    };
    let receiver = pack_store(&root, "receiver")?;
    let client = endpoint().await?;
    let health = Arc::new(PeerHealth::default());
    let pool = Arc::new(ConnectionPool::default());
    let mut tasks = tokio::task::JoinSet::new();
    for (id, size, _) in &objects {
        let downloader = PackSwarmDownloader::new(
            client.clone(),
            receiver.clone(),
            vec![peer(&router)],
        )?
        .with_piece_size(64 * KIB)?
        .with_peer_health(health.clone())
        .with_connection_pool(pool.clone());
        let (id, size) = (*id, *size);
        tasks.spawn(async move { downloader.download(id, size).await });
    }
    while let Some(joined) = timeout(Duration::from_secs(20), tasks.join_next()).await? {
        let report = joined??;
        assert_eq!(report.bytes, 256 * KIB as u64);
    }
    assert!(
        health.lock().is_eligible(router.endpoint().id()),
        "ERR_LIMIT on sibling downloads must not defer the peer in shared PeerHealth"
    );
    for (id, size, data) in &objects {
        assert_eq!(
            receiver.read_range(*id, ByteRange::new(0, *size)?)?,
            *data
        );
    }
    pool.close_all();
    client.close().await;
    router.shutdown().await?;
    Ok(())
}

/// Four parallel downloads sharing one `PeerHealth`, `ConnectionPool`, and
/// `PeerBudget` must recover immediately (without 5-minute deferral or
/// `gave_up`) when their shared pooled QUIC connection drops mid-transfer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pooled_connection_drop_across_parallel_downloads_recovers_without_deferral() -> Result<()> {
    let root = tempfile::tempdir()?;
    let seed_store = pack_store(&root, "seed")?;
    let mut objects = Vec::new();
    for index in 0u8..4 {
        let data: Vec<u8> = (0..(512 * KIB))
            .map(|i| ((i as u8).wrapping_mul(29)).wrapping_add(index))
            .collect();
        let id = ObjectId::from(blake3::hash(&data));
        seed_store.create(id, data.len() as u64)?;
        seed_store.write_range(id, 0, &data)?;
        objects.push((id, data.len() as u64, data));
    }
    // Throttle slightly so all 4 downloads are actively streaming on the
    // single pooled QUIC connection when we force-close it once.
    let controller = ServeController::new(ServeConfig {
        max_slots: 8,
        max_slots_per_peer: 8,
        upload_kib_per_second: 1024,
    })?;
    let router = {
        let endpoint = endpoint().await?;
        let blobs =
            crate::DirectBlobsProtocol::with_controller(&PackBlobStore::new(seed_store), controller);
        iroh::protocol::Router::builder(endpoint)
            .accept(crate::BLOBS_ALPN, blobs)
            .spawn()
    };
    // Add a second unreachable-like peer so `self.peers.len() > 1` exercises
    // the full multi-peer `PeerHealth` path (not the `len() == 1` shortcut).
    let empty = empty_observe(512 * KIB).await?;
    let receiver = pack_store(&root, "receiver")?;
    let client = endpoint().await?;
    let health = Arc::new(PeerHealth::default());
    let pool = Arc::new(ConnectionPool::default());
    let budget = Arc::new(crate::PeerBudget::default());
    let seed_id = router.endpoint().id();
    let peers = vec![peer(&router), peer(&empty)];

    let mut tasks = tokio::task::JoinSet::new();
    for (id, size, _) in &objects {
        let downloader =
            PackSwarmDownloader::new(client.clone(), receiver.clone(), peers.clone())?
                .with_piece_size(64 * KIB)?
                .with_peer_health(health.clone())
                .with_connection_pool(pool.clone())
                .with_peer_budget(budget.clone());
        let (id, size) = (*id, *size);
        tasks.spawn(async move { downloader.download(id, size).await });
    }
    // Wait until the pooled connection is established and some bytes flow,
    // then forcibly drop that single pooled connection once.
    let dropped_conn = timeout(Duration::from_secs(10), async {
        loop {
            if let Some(conn) = pool.live(seed_id) {
                let any_bytes = objects
                    .iter()
                    .any(|(id, _, _)| receiver.status(*id).is_ok_and(|s| s.verified_bytes > 0));
                if any_bytes {
                    break conn;
                }
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    dropped_conn.close(1u32.into(), b"simulated network blip");

    // All 4 downloads must reconnect immediately and finish within seconds
    // (never deferred for 5 minutes).
    while let Some(joined) = timeout(Duration::from_secs(20), tasks.join_next()).await? {
        let report = joined??;
        assert_eq!(report.bytes, 512 * KIB as u64);
    }
    assert!(
        health.lock().is_eligible(seed_id),
        "single pooled connection drop must not defer the peer in shared PeerHealth"
    );
    for (id, size, data) in &objects {
        assert_eq!(
            receiver.read_range(*id, ByteRange::new(0, *size)?)?,
            *data
        );
    }
    pool.close_all();
    client.close().await;
    router.shutdown().await?;
    empty.shutdown().await?;
    Ok(())
}
