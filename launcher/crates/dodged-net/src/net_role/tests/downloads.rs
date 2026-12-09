//! Tests of the role's downloads: local objects, stale tasks, lookups in
//! the DHT, mode switches during a download, stalled and silent peers.

use super::*;

#[test]
fn only_complete_local_objects_of_expected_size_skip_discovery() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let store = PackStore::open(root.path())?.with_free_space_reserve(0);
    let bytes = vec![7; 2 * crate::GROUP_SIZE as usize];
    let object = ObjectId::from(blake3::hash(&bytes));
    let mut spec = DownloadSpec {
        library: 0,
        request_id: 1,
        hash: object.0,
        size: dodged_ipc::ObjectSize::Exact(bytes.len() as u64),
        peers: Vec::new(),
        base: Vec::new(),
        roots: Vec::new(),
    };
    assert!(!local_download_complete(&store, &spec));
    store.create(object, bytes.len() as u64)?;
    assert!(!local_download_complete(&store, &spec));
    store.write_range(object, 0, &bytes)?;
    assert!(local_download_complete(&store, &spec));
    spec.size = dodged_ipc::ObjectSize::Exact(bytes.len() as u64 + 1);
    assert!(!local_download_complete(&store, &spec));
    spec.size = dodged_ipc::ObjectSize::Bounded(bytes.len() as u64 - 1);
    assert!(!local_download_complete(&store, &spec));
    spec.size = dodged_ipc::ObjectSize::Bounded(bytes.len() as u64);
    assert!(local_download_complete(&store, &spec));
    Ok(())
}

#[tokio::test]
async fn queued_progress_cannot_revive_ended_or_replaced_task() -> anyhow::Result<()> {
    let first = tokio::spawn(std::future::pending::<()>());
    let progress = PackSwarmProgress {
        request_id: 7,
        task_id: Some(first.id()),
        object: ObjectId([1; 32]),
        size: 32,
        piece_count: 1,
        verified_bytes: 16,
        downloaded_bytes: 16,
        providers_used: 1,
    };
    let round = |task| {
        let spec = DownloadSpec {
            library: 0,
            request_id: 7,
            hash: [1; 32],
            size: dodged_ipc::ObjectSize::Exact(32),
            peers: Vec::new(),
            base: Vec::new(),
            roots: Vec::new(),
        };
        Round::new(spec, Default::default(), Vec::new(), task)
    };
    let (mut downloads, _inbox) = Downloads::new(NO_PROGRESS_AFTER);
    downloads.rounds.insert(7, round(first));
    let mut meter = RateMeter::default();
    let mut output = BufWriter::new(Vec::new());
    downloads.progress(&mut output, &mut meter, progress.clone())?;
    output.flush()?;
    assert!(!output.get_ref().is_empty(), "current task emits progress");
    output.get_mut().clear();
    downloads.cancel(&mut output, &mut meter, 7)?;
    output.flush()?;
    output.get_mut().clear();
    downloads.progress(&mut output, &mut meter, progress.clone())?;
    assert!(meter.verified.is_empty());
    assert!(output.get_ref().is_empty());
    let replacement = tokio::spawn(std::future::pending::<()>());
    downloads.rounds.insert(7, round(replacement));
    downloads.progress(&mut output, &mut meter, progress)?;
    assert!(
        meter.verified.is_empty(),
        "an old generation cannot touch the new task"
    );
    assert!(output.get_ref().is_empty());
    downloads.abort_all(&mut output, "the end of the test")?;
    Ok(())
}

/// Protocol §5.2–§5.3 end to end on a loopback DHT: the public role
/// announces a release root (here the object is its own root), an
/// invisible role finds it with no peers in the request, confirms it by
/// `DGWHO1` and downloads it. The lookup survives a mode switch of the
/// searcher.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invisible_role_downloads_from_dht_without_request_peers() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = (0..256 * 1024)
        .map(|index| (index % 249) as u8)
        .collect::<Vec<_>>();
    let object = ObjectId(*blake3::hash(&bytes).as_bytes());
    let size = bytes.len() as u64;
    let nodes = crate::discovery::tests::mainline::network(
        Ipv4Addr::LOCALHOST.into(),
        content_key(&object.0),
    )
    .await;
    let bootstrap = vec![nodes[0].listen_addr().to_string()];
    let controller = ServeController::new(Default::default())?;

    let mut provider = dht_session(
        &root.path().join("provider"),
        controller.clone(),
        bootstrap.clone(),
    )
    .await?;
    provider.store.create(object, size)?;
    provider.store.write_range(object, 0, &bytes)?;
    provider.set_mode(Mode::Public).await?;
    provider.announce(object.0)?;
    let provider_id = provider.public.as_ref().expect("public").endpoint().id();

    let mut searcher = dht_session(&root.path().join("searcher"), controller, bootstrap).await?;
    let mut found = Vec::new();
    for _ in 0..6 {
        // The announce reaches nodes near the key after the first rounds.
        let lookup = searcher
            .find_providers(object.0, DHT_WANTED_PEERS)
            .expect("DHT is on");
        searcher.set_mode(Mode::Public).await?;
        searcher.set_mode(Mode::Invisible).await?;
        found = lookup.await;
        if !found.is_empty() {
            break;
        }
    }
    assert_eq!(
        found.iter().map(Provider::endpoint_id).collect::<Vec<_>>(),
        vec![Some(provider_id)]
    );
    let peers = found
        .iter()
        .map(|provider| DirectPeer::new(provider.responder_addr(&[]).expect("address")))
        .collect();
    let report = PackSwarmDownloader::new(
        searcher.invisible.endpoint().clone(),
        searcher.store.clone(),
        peers,
    )?
    .download(object, size)
    .await?;
    assert_eq!(report.bytes, size);
    assert_eq!(
        searcher
            .store
            .read_range(object, crate::ByteRange::new(0, size)?)?,
        bytes
    );
    provider.shutdown().await?;
    searcher.shutdown().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn toggle_10x_during_download() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = (0..2 * 1024 * 1024)
        .map(|index| (index % 251) as u8)
        .collect::<Vec<_>>();
    let object = ObjectId(*blake3::hash(&bytes).as_bytes());
    let provider_store = PackStore::open(root.path().join("provider"))?.with_free_space_reserve(0);
    provider_store.create(object, bytes.len() as u64)?;
    provider_store.write_range(object, 0, &bytes)?;
    // 256 KiB/s with a drained bucket keeps the 2 MiB download running
    // for about eight seconds while the mode is switched.
    let throttle = ServeController::new(crate::ServeConfig {
        max_slots: 4,
        max_slots_per_peer: 4,
        upload_kib_per_second: 256,
    })?;
    let drain = throttle
        .acquire(
            SecretKey::generate().public(),
            Some(std::net::Ipv4Addr::LOCALHOST.into()),
        )
        .await?;
    drain.throttle(256 * 1024).await;
    drain.finish(0).await;
    let provider = Router::builder(client().await?)
        .accept(
            crate::BLOBS_ALPN,
            DirectBlobsProtocol::with_controller(&PackBlobStore::new(provider_store), throttle),
        )
        .spawn();

    let mut session = session(
        &root.path().join("role"),
        ServeController::new(Default::default())?,
    )
    .await?;
    let (progress_tx, mut progress_rx) = tokio::sync::mpsc::channel(64);
    let downloader = PackSwarmDownloader::new(
        session.invisible.endpoint().clone(),
        session.store.clone(),
        vec![DirectPeer::new(loopback(provider.endpoint()))],
    )?
    .with_piece_size(64 * 1024)?
    .with_max_parallel(1)?
    .with_progress_sender(progress_tx);
    let size = bytes.len() as u64;
    let download = tokio::spawn(async move { downloader.download(object, size).await });
    // First verified piece: the connection is up before the switches.
    progress_rx.recv().await.expect("download progress");

    let mut public_ids = BTreeSet::new();
    for _ in 0..10 {
        session.set_mode(Mode::Public).await?;
        let public = session.public.as_ref().expect("public endpoint");
        public_ids.insert(*public.endpoint().id().as_bytes());
        session.set_mode(Mode::Invisible).await?;
        assert!(session.public.is_none());
    }
    assert!(!download.is_finished(), "toggles must overlap the download");
    assert!(session.peers() >= 1, "download connection is counted");
    assert_eq!(public_ids.len(), 1, "public key is persistent");

    let report = download.await??;
    assert_eq!(report.bytes, size);
    assert_eq!(
        session
            .store
            .read_range(object, crate::ByteRange::new(0, size)?)?,
        bytes
    );
    provider.shutdown().await?;
    session.shutdown().await
}

/// Policy §5 through the role loop on a loopback DHT. Provider A announces
/// release root `ra` and has objects `a1`, `a2`, `c`; B announces `rb` and
/// has `b`. Downloads name their roots, not their objects: `a1` and `a2`
/// share the lookup of `ra`; `b` of another release looks up `rb` (K1-05:
/// before step 0 a session that knew A never asked the DHT again); `c` of
/// an update names the new root `rx`, which nobody announces, and the
/// previous root `ra`. Every completion is followed by `Delivered`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn downloads_look_up_the_roots_of_their_release() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let [ra, a1, a2, c, b] = [1, 2, 3, 4, 6].map(object_bytes);
    let id = |bytes: &[u8]| ObjectId(*blake3::hash(bytes).as_bytes());
    let key = |bytes: &[u8]| content_key(&id(bytes).0);
    // One loopback network with nodes near both roots. Its entry node is
    // far from a key by the first bit, so the second root is one whose key
    // starts with the bit of the first.
    let mut later = (16..=u8::MAX).map(object_bytes);
    let rb = later.find(|rb| key(rb)[0] >> 7 == key(&ra)[0] >> 7);
    let rb = rb.expect("a root in the half of the first");
    let (ra_id, rb_id) = (id(&ra), id(&rb));
    let host = Ipv4Addr::LOCALHOST.into();
    let keys = [key(&ra), key(&rb)];
    let nodes = crate::discovery::tests::mainline::network_of(host, &keys).await;
    let bootstrap = vec![nodes[0].listen_addr().to_string()];
    let a_objects = [ra.as_slice(), &a1, &a2, &c];
    let a = dht_provider(&root.path().join("a"), &bootstrap, &a_objects, &[ra_id]).await?;
    let b_objects = [rb.as_slice(), &b];
    let b_provider = dht_provider(&root.path().join("b"), &bootstrap, &b_objects, &[rb_id]).await?;
    let controller = ServeController::new(Default::default())?;
    let searcher = dht_session(&root.path().join("s"), controller, bootstrap.clone()).await?;
    findable(&searcher, ra_id, &a).await;
    findable(&searcher, rb_id, &b_provider).await;
    let a_id = a.public.as_ref().expect("public").endpoint().id();
    let b_id = b_provider.public.as_ref().expect("public").endpoint().id();

    let mut role = PipedRole::start(&root.path().join("role"), bootstrap, NO_PROGRESS_AFTER)?;
    let within = Duration::from_secs(60);
    let size = a1.len() as u64;
    let rx = [0x77; 32];
    let downloads = [
        (1, id(&a1), vec![ra_id.0], a_id),
        (2, id(&a2), vec![ra_id.0], a_id),
        (3, id(&b), vec![rb_id.0], b_id),
        (4, id(&c), vec![rx, ra_id.0], a_id),
    ];
    for (request_id, object, roots, provider) in downloads {
        let done = role.download_from(request_id, object.0, size, Vec::new(), roots, within)?;
        assert!(
            matches!(done, Event::DownloadComplete { .. }),
            "{request_id}: {done:?}"
        );
        let providers = delivered(&role, request_id)?;
        assert_eq!(providers.len(), 1, "{request_id}");
        assert_eq!(providers[0].endpoint_id, *provider.as_bytes());
        assert_eq!(providers[0].bytes, size);
    }
    role.shutdown()?;
    let store = PackStore::open(root.path().join("role/cache/downloads/packs"))?;
    assert_eq!(store.status(id(&c))?.state, crate::ObjectState::Complete);
    // The providers that sent verified bytes are kept for later sessions.
    let cache = std::fs::read(root.path().join("role/state/net/providers.json"))?;
    let cache: serde_json::Value = serde_json::from_slice(&cache)?;
    assert!(cache.as_array().expect("entries").iter().any(|entry| {
        entry[0] == serde_json::json!(ra_id.0)
            && entry[1][0]["endpoint_id"] == serde_json::json!(a_id.as_bytes())
    }));
    for session in [a, b_provider, searcher] {
        session.shutdown().await?;
    }
    Ok(())
}

/// K1-04 through the role loop, without a DHT and so deterministic: the
/// request names a provider with a live empty Observe. Its round stops
/// after the no-progress time; the next round leaves it out and falls back
/// to the provider that sent verified bytes of this release in an earlier
/// session (`state/net/providers.json`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stalled_download_retries_without_the_silent_peer() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let wanted = object_bytes(4);
    let wanted_id = ObjectId(*blake3::hash(&wanted).as_bytes());
    let size = wanted.len() as u64;
    let provider = dht_provider(&root.path().join("provider"), &[], &[&wanted], &[]).await?;
    let public = provider.public.as_ref().expect("public").endpoint();
    let cached = serde_json::json!([[
        wanted_id.0,
        [{ "endpoint_id": public.id().as_bytes(), "addrs": [loopback(public).ip_addrs().next()] }],
    ]]);
    let state = root.path().join("role/state/net");
    std::fs::create_dir_all(&state)?;
    std::fs::write(state.join("providers.json"), cached.to_string())?;
    let silent = crate::pack_swarm::tests::empty_observe(size).await?;

    let stall = Duration::from_secs(2);
    let mut role = PipedRole::start(&root.path().join("role"), Vec::new(), stall)?;
    let started = Instant::now();
    let peers = vec![download_peer(silent.endpoint())];
    let roots = vec![wanted_id.0];
    let done = role.download_from(1, wanted_id.0, size, peers, roots, Duration::from_secs(30))?;
    assert!(
        matches!(
            done,
            Event::DownloadComplete {
                providers_used: 1,
                ..
            }
        ),
        "{done:?}"
    );
    assert!(started.elapsed() >= stall, "the silent round ran first");
    let providers = delivered(&role, 1)?;
    assert_eq!(providers[0].endpoint_id, *public.id().as_bytes());
    assert_eq!(providers[0].tip_wallet, None, "not found by a lookup");
    role.shutdown()?;
    silent.shutdown().await?;
    provider.shutdown().await
}

/// A provider with a live empty Observe and nobody else: the download
/// fails after its stalled round instead of waiting forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn empty_observe_peer_cannot_hang_a_download() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = object_bytes(5);
    let object = ObjectId(*blake3::hash(&bytes).as_bytes());
    let size = bytes.len() as u64;
    let silent = crate::pack_swarm::tests::empty_observe(size).await?;
    let stall = Duration::from_secs(1);
    let mut role = PipedRole::start(root.path(), Vec::new(), stall)?;
    let peers = vec![download_peer(silent.endpoint())];
    let done = role.download(1, object.0, size, peers, Duration::from_secs(30))?;
    let Event::DownloadFailed { reason, .. } = done else {
        panic!("expected a failure, got {done:?}");
    };
    assert!(reason.contains("no other provider found"), "{reason}");
    role.shutdown()?;
    silent.shutdown().await?;
    Ok(())
}

/// A provider of `bytes` behind `controller`, outside any DHT.
pub(super) async fn controlled_provider(
    root: &Path,
    bytes: &[u8],
    controller: ServeController,
) -> anyhow::Result<Router> {
    let store = PackStore::open(root)?.with_free_space_reserve(0);
    let object = ObjectId(*blake3::hash(bytes).as_bytes());
    store.create(object, bytes.len() as u64)?;
    store.write_range(object, 0, bytes)?;
    let blobs = DirectBlobsProtocol::with_controller(&PackBlobStore::new(store), controller);
    Ok(Router::builder(client().await?)
        .accept(crate::BLOBS_ALPN, blobs)
        .spawn())
}

/// N1: the only provider is busy, its single slot taken by someone else, for
/// several no-progress times. It answers `ERR_LIMIT`, so it is not silent:
/// the rounds go on with it and the download completes once the slot is free.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn busy_only_provider_is_waited_for() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = object_bytes(6);
    let object = ObjectId(*blake3::hash(&bytes).as_bytes());
    let controller = ServeController::new(crate::ServeConfig {
        max_slots: 1,
        max_slots_per_peer: 1,
        upload_kib_per_second: 0,
    })?;
    let taken = controller
        .acquire(
            SecretKey::generate().public(),
            Some(Ipv4Addr::new(192, 0, 2, 1).into()),
        )
        .await?;
    let provider = controlled_provider(&root.path().join("seed"), &bytes, controller).await?;
    let stall = Duration::from_secs(1);
    let mut role = PipedRole::start(&root.path().join("role"), Vec::new(), stall)?;
    let busy_for = 4 * stall;
    let release = tokio::spawn(async move {
        tokio::time::sleep(busy_for).await;
        taken.finish(0).await;
    });
    let started = Instant::now();
    let peers = vec![download_peer(provider.endpoint())];
    let done = role.download(
        1,
        object.0,
        bytes.len() as u64,
        peers,
        Duration::from_secs(40),
    )?;
    assert!(matches!(done, Event::DownloadComplete { .. }), "{done:?}");
    assert!(started.elapsed() >= busy_for, "the slot was waited for");
    release.await?;
    role.shutdown()?;
    provider.shutdown().await?;
    Ok(())
}

/// Seeding pay, the credit of an unfinished round: a download from provider
/// A is cancelled in the middle and finished later from provider B. Both
/// ends send `Delivered`: A is credited with the pieces it completed before
/// the cancel, B with what was fetched after the restart, and no byte twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn interrupted_download_credits_each_provider_once() -> anyhow::Result<()> {
    const MIB: u64 = 1024 * 1024;
    let root = tempfile::tempdir()?;
    let bytes = (0..3 * MIB)
        .map(|index| (index % 249) as u8)
        .collect::<Vec<_>>();
    let object = ObjectId(*blake3::hash(&bytes).as_bytes());
    let size = bytes.len() as u64;
    // A: one request at a time at 512 KiB/s, a 1 MiB piece every two seconds.
    let slow = ServeController::new(crate::ServeConfig {
        max_slots: 1,
        max_slots_per_peer: 1,
        upload_kib_per_second: 512,
    })?;
    let a = controlled_provider(&root.path().join("a"), &bytes, slow).await?;
    let fast = ServeController::new(Default::default())?;
    let b = controlled_provider(&root.path().join("b"), &bytes, fast).await?;
    let mut role = PipedRole::start(&root.path().join("role"), Vec::new(), NO_PROGRESS_AFTER)?;
    let download = |request_id, endpoint: &Endpoint| {
        Request::Download(DownloadSpec {
            library: 0,
            request_id,
            hash: object.0,
            size: dodged_ipc::ObjectSize::Exact(size),
            peers: vec![download_peer(endpoint)],
            base: Vec::new(),
            roots: vec![object.0],
        })
    };

    role.send(download(1, a.endpoint()))?;
    role.next(
        |event| matches!(event, Event::DownloadProgress { request_id: 1, verified_bytes, .. } if *verified_bytes >= MIB),
        Duration::from_secs(30),
    )?;
    role.send(Request::CancelDownload { request_id: 1 })?;
    role.next(
        |event| matches!(event, Event::DownloadFailed { request_id: 1, .. }),
        Duration::from_secs(10),
    )?;
    let from_a = delivered(&role, 1)?;
    assert_eq!(from_a.len(), 1, "{from_a:?}");
    assert_eq!(from_a[0].endpoint_id, *a.endpoint().id().as_bytes());
    assert!(
        from_a[0].bytes >= MIB && from_a[0].bytes < size,
        "{from_a:?}"
    );
    assert_eq!(from_a[0].bytes % MIB, 0, "whole pieces only");

    role.send(download(2, b.endpoint()))?;
    let done = role.next(
        |event| matches!(event, Event::DownloadComplete { request_id: 2, .. }),
        Duration::from_secs(30),
    )?;
    let Event::DownloadComplete {
        downloaded_bytes, ..
    } = done
    else {
        unreachable!()
    };
    let from_b = delivered(&role, 2)?;
    assert_eq!(from_b.len(), 1, "{from_b:?}");
    assert_eq!(from_b[0].endpoint_id, *b.endpoint().id().as_bytes());
    // B is credited with exactly what the second round fetched.
    assert_eq!(from_b[0].bytes, downloaded_bytes);
    // Nothing twice: the groups A left of its unfinished piece have no credit.
    let credited = from_a[0].bytes + from_b[0].bytes;
    assert!(
        credited <= size && credited > size - MIB,
        "{credited} of {size}"
    );
    role.shutdown()?;
    a.shutdown().await?;
    b.shutdown().await?;
    Ok(())
}

/// Finding 12 of the review of 11.11 through the role on a loopback DHT:
/// one server near the key of a release names a hundred invented addresses
/// as its providers, and the release has one real provider. The search has
/// no time of its own: the candidates are asked eight at once, two seconds
/// each, until the provider answers, and the download gets it at once. With
/// the earlier five seconds for a whole lookup about twenty candidates were
/// asked and the download mostly failed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invented_addresses_do_not_hide_the_one_provider() -> anyhow::Result<()> {
    use crate::discovery::tests::mainline;
    let root = tempfile::tempdir()?;
    let bytes = object_bytes(11);
    let object = ObjectId(*blake3::hash(&bytes).as_bytes());
    let size = bytes.len() as u64;
    let key = content_key(&object.0);
    let host = Ipv4Addr::LOCALHOST;
    let nodes = mainline::network(host.into(), key).await;
    let entry = vec![nodes[0].listen_addr().to_string()];
    // The invented addresses: sockets of this host that never answer.
    let silent = (0..100)
        .map(|_| std::net::UdpSocket::bind((host, 0)))
        .collect::<Result<Vec<_>, _>>()?;
    let invented = silent
        .iter()
        .map(|socket| socket.local_addr())
        .collect::<Result<Vec<_>, _>>()?;
    let mut near = key;
    near[19] ^= 0x40;
    let poison = mainline::poisoning_node(near, &invented);

    let provider = root.path().join("provider");
    let provider = dht_provider(&provider, &entry, &[&bytes], &[object]).await?;
    let provider_id = provider.public.as_ref().expect("public").endpoint().id();
    let controller = ServeController::new(Default::default())?;
    let searcher = dht_session(&root.path().join("s"), controller, entry.clone()).await?;
    findable(&searcher, object, &provider).await;

    // The role enters the DHT through the honest entry node and the server.
    let bootstrap = vec![entry[0].clone(), poison.to_string()];
    let mut role = PipedRole::start(&root.path().join("role"), bootstrap, NO_PROGRESS_AFTER)?;
    let done = role.download(1, object.0, size, Vec::new(), Duration::from_secs(120))?;
    assert!(matches!(done, Event::DownloadComplete { .. }), "{done:?}");
    let providers = delivered(&role, 1)?;
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].endpoint_id, *provider_id.as_bytes());
    role.shutdown()?;
    // The invented addresses were candidates: they were asked "who are you".
    let asked = silent.iter().filter(|socket| {
        socket.set_nonblocking(true).expect("socket");
        let received = std::iter::from_fn(|| {
            let mut datagram = [0u8; 2048];
            let (length, _) = socket.recv_from(&mut datagram).ok()?;
            Some(datagram[..length].starts_with(b"DGWHO1"))
        });
        received.collect::<Vec<_>>().contains(&true)
    });
    let asked = asked.count();
    assert!(asked >= 7, "{asked} invented addresses were asked");
    provider.shutdown().await?;
    searcher.shutdown().await
}

/// The provider that sent verified bytes of a release in an earlier session
/// is asked first, by `DGWHO1` at its saved DHT socket: here nothing else
/// can find it, as it announces nothing. Its fresh record names the wallet.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_cached_provider_of_a_release_is_asked_first() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = object_bytes(12);
    let object = ObjectId(*blake3::hash(&bytes).as_bytes());
    let size = bytes.len() as u64;
    let host = Ipv4Addr::LOCALHOST.into();
    let nodes = crate::discovery::tests::mainline::network(host, content_key(&object.0)).await;
    let bootstrap = vec![nodes[0].listen_addr().to_string()];
    let provider = dht_provider(&root.path().join("provider"), &bootstrap, &[&bytes], &[]).await?;
    *provider.tip_wallet.write().unwrap() = Some([0x7a; 32]);
    let public = provider.public.as_ref().expect("public").endpoint();
    let dht = provider.public_dht.as_ref().expect("DHT").listen_addr();
    assert_eq!(provider.public_dht.as_ref().expect("DHT").announced(), 0);
    // The saved addresses are of another session: only the socket serves.
    let cached = serde_json::json!([[
        object.0,
        [{ "endpoint_id": public.id().as_bytes(), "addrs": [], "responder": dht }],
    ]]);
    let state = root.path().join("role/state/net");
    std::fs::create_dir_all(&state)?;
    std::fs::write(state.join("providers.json"), cached.to_string())?;

    let mut role = PipedRole::start(&root.path().join("role"), bootstrap, NO_PROGRESS_AFTER)?;
    let done = role.download(1, object.0, size, Vec::new(), Duration::from_secs(60))?;
    assert!(matches!(done, Event::DownloadComplete { .. }), "{done:?}");
    let providers = delivered(&role, 1)?;
    assert_eq!(
        providers,
        vec![DeliveredBy {
            endpoint_id: *public.id().as_bytes(),
            bytes: size,
            tip_wallet: Some([0x7a; 32]),
        }]
    );
    role.shutdown()?;
    // The cache now holds the addresses of this session and the socket.
    let cache = std::fs::read(state.join("providers.json"))?;
    let cache: serde_json::Value = serde_json::from_slice(&cache)?;
    assert_eq!(cache[0][1][0]["responder"], serde_json::json!(dht));
    assert!(!cache[0][1][0]["addrs"]
        .as_array()
        .expect("addrs")
        .is_empty());
    provider.shutdown().await
}

/// A round whose every source lacks the object ends at once, and the
/// download does not: it goes on without them, here with the provider of an
/// earlier session. Without anybody else and without a DHT it fails with
/// the reason of the sources, not of the round.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_round_of_sources_without_the_object_is_followed_by_another() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let wanted = object_bytes(13);
    let wanted_id = ObjectId(*blake3::hash(&wanted).as_bytes());
    let size = wanted.len() as u64;
    let controller = ServeController::new(Default::default())?;
    let other =
        controlled_provider(&root.path().join("other"), &object_bytes(14), controller).await?;
    let peers = vec![download_peer(other.endpoint())];

    let mut alone = PipedRole::start(&root.path().join("alone"), Vec::new(), NO_PROGRESS_AFTER)?;
    let within = Duration::from_secs(30);
    let done = alone.download(1, wanted_id.0, size, peers.clone(), within)?;
    let Event::DownloadFailed { reason, .. } = done else {
        panic!("expected a failure, got {done:?}");
    };
    assert!(reason.contains("no other provider found"), "{reason}");
    alone.shutdown()?;

    let provider = dht_provider(&root.path().join("provider"), &[], &[&wanted], &[]).await?;
    let public = provider.public.as_ref().expect("public").endpoint();
    let cached = serde_json::json!([[
        wanted_id.0,
        [{ "endpoint_id": public.id().as_bytes(), "addrs": [loopback(public).ip_addrs().next()] }],
    ]]);
    let state = root.path().join("role/state/net");
    std::fs::create_dir_all(&state)?;
    std::fs::write(state.join("providers.json"), cached.to_string())?;
    let mut role = PipedRole::start(&root.path().join("role"), Vec::new(), NO_PROGRESS_AFTER)?;
    let done = role.download(1, wanted_id.0, size, peers, within)?;
    assert!(matches!(done, Event::DownloadComplete { .. }), "{done:?}");
    let providers = delivered(&role, 1)?;
    assert_eq!(providers[0].endpoint_id, *public.id().as_bytes());
    role.shutdown()?;
    other.shutdown().await?;
    provider.shutdown().await
}
