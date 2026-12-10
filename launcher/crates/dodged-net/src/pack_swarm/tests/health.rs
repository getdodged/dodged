//! Тесты здоровья пиров: штрафы и расписание по спецификации, уход пира,
//! бан за неверные данные, занятый раздающий, переподключение.

use super::*;

fn test_peer(byte: u8) -> EndpointId {
    SecretKey::from_bytes(&[byte; 32]).public()
}

#[test]
fn endgame_and_peer_penalty_policy_match_spec() {
    assert_eq!(endgame_extra_copies(0, 5), 0);
    assert_eq!(endgame_extra_copies(1, 5), 2);
    assert_eq!(endgame_extra_copies(7, 3), 1);
    assert_eq!(endgame_extra_copies(9, 5), 2);
    assert_eq!(endgame_extra_copies(10, 5), 0);
    assert_eq!(endgame_extra_copies(9, 2), 0);
    assert_eq!(endgame_extra_copies(8, 2), 1);
    assert_eq!(endgame_extra_copies(3, 4), 2);

    let peer = test_peer(9);
    let shared = PeerHealth::default();
    let mut health = shared.lock();
    assert_eq!(health.penalty(peer), PeerPenalty::Eligible);
    assert_eq!(health.note_failure(peer), PeerPenalty::Eligible);
    assert_eq!(health.note_failure(peer), PeerPenalty::Eligible);
    assert!(matches!(
        health.note_failure(peer),
        PeerPenalty::Deferred(_)
    ));
    assert!(!health.is_eligible(peer));
    assert!(matches!(
        health.note_corruption(peer),
        PeerPenalty::Banned(duration) if duration > Duration::from_secs(23 * 60 * 60)
    ));
    assert!(!health.is_eligible(peer));
    drop(health);
    assert!(shared.is_banned(peer));
    let mut health = shared.lock();

    let late = test_peer(10);
    let delays = [1, 5, 15, 15].map(|minutes| Duration::from_secs(minutes * 60));
    for delay in delays {
        assert!(!health.gave_up(late, &PEER_RECONNECT_AFTER));
        assert_eq!(health.note_unreachable(late, &PEER_RECONNECT_AFTER), delay);
        assert!(!health.is_eligible(late));
    }
    assert!(health.gave_up(late, &PEER_RECONNECT_AFTER));
    health.note_success(late);
    assert_eq!(
        health.note_disconnected(late, &PEER_RECONNECT_AFTER),
        Duration::ZERO
    );
    assert_eq!(
        health.note_disconnected(late, &PEER_RECONNECT_AFTER),
        delays[0]
    );

    // Sibling downloads sharing a pooled connection count one broken
    // `conn_id` once instead of multiplying `reconnects` or deferring the peer.
    let pooled = test_peer(11);
    for _ in 0..4 {
        assert_eq!(
            health.note_connection_lost(pooled, 42, &PEER_RECONNECT_AFTER),
            Duration::ZERO
        );
        assert!(health.is_eligible(pooled));
        assert!(!health.gave_up(pooled, &PEER_RECONNECT_AFTER));
    }
    // A second distinct connection dying before any success advances once.
    assert_eq!(
        health.note_connection_lost(pooled, 43, &PEER_RECONNECT_AFTER),
        delays[0]
    );
    assert!(!health.is_eligible(pooled));
    // Siblings reporting the same second dead `conn_id` do not stack further.
    for _ in 0..3 {
        let remaining = health.note_connection_lost(pooled, 43, &PEER_RECONNECT_AFTER);
        assert!(remaining > Duration::ZERO && remaining <= delays[0]);
        assert!(!health.gave_up(pooled, &PEER_RECONNECT_AFTER));
    }
}

/// One provider leaves in the middle of the download; the other one
/// finishes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn peer_leaves() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(1024 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let leaving = seeder(pack_store(&root, "a")?, &bytes, Some(throttled(256).await?)).await?;
    let staying = seeder(pack_store(&root, "b")?, &bytes, Some(throttled(512).await?)).await?;
    let receiver = pack_store(&root, "receiver")?;
    let client = endpoint().await?;
    let (progress_tx, mut progress_rx) = tokio::sync::mpsc::channel(64);
    let downloader = PackSwarmDownloader::new(
        client.clone(),
        receiver.clone(),
        vec![peer(&leaving), peer(&staying)],
    )?
    .with_piece_size(64 * KIB)?
    .with_progress_sender(progress_tx);
    let download = tokio::spawn(async move { downloader.download(object, 1024 * KIB).await });
    let progress = progress_rx.recv().await.context("first piece")?;
    assert_eq!(
        progress.task_id,
        Some(download.id()),
        "progress names its owner task"
    );
    let leaving_id = leaving.endpoint().id();
    leaving.shutdown().await?;
    let report = download.await??;
    assert!(report
        .pieces
        .iter()
        .any(|piece| piece.peer_id != leaving_id));
    assert_eq!(
        receiver.read_range(object, ByteRange::new(0, bytes.len() as u64)?)?,
        bytes
    );
    client.close().await;
    staying.shutdown().await?;
    Ok(())
}

/// A provider whose bytes fail bao verification is banned after its first
/// answer and receives no requests beyond the window already sent. The
/// ban lives in the session's health: the next download skips it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn corrupt_peer_banned() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(512 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let (liar, gets) = fake(bytes.len() as u64, true).await?;
    let honest = seeder(pack_store(&root, "honest")?, &bytes, None).await?;
    let receiver = pack_store(&root, "receiver")?;
    let client = endpoint().await?;
    let health = Arc::new(PeerHealth::default());
    let report = PackSwarmDownloader::new(
        client.clone(),
        receiver.clone(),
        vec![peer(&liar), peer(&honest)],
    )?
    .with_piece_size(64 * KIB)?
    .with_peer_health(health.clone())
    .download(object, bytes.len() as u64)
    .await?;
    assert!(health.is_banned(liar.endpoint().id()));
    // Only the first window was sent before the ban.
    let sent = gets.load(Ordering::SeqCst);
    assert!(sent <= PEER_WINDOW);
    let again = pack_store(&root, "again")?;
    PackSwarmDownloader::new(client.clone(), again, vec![peer(&liar), peer(&honest)])?
        .with_piece_size(64 * KIB)?
        .with_peer_health(health)
        .download(object, bytes.len() as u64)
        .await?;
    assert_eq!(gets.load(Ordering::SeqCst), sent, "banned peer asked again");
    assert!(report
        .pieces
        .iter()
        .all(|piece| piece.peer_id == honest.endpoint().id()));
    assert_eq!(
        receiver.read_range(object, ByteRange::new(0, bytes.len() as u64)?)?,
        bytes
    );
    client.close().await;
    liar.shutdown().await?;
    honest.shutdown().await?;
    Ok(())
}

/// The provider admits one request per peer: the rest of the window is
/// refused with `ERR_LIMIT` while the first is in flight. Those refusals
/// shrink the window and are not provider faults, so the only provider
/// is never deferred and the download completes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slot_refusal_within_window_is_not_a_fault() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(16 * 64 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let controller = ServeController::new(ServeConfig {
        max_slots: 4,
        max_slots_per_peer: 1,
        upload_kib_per_second: 0,
    })?;
    let router = seeder(pack_store(&root, "seed")?, &bytes, Some(controller.clone())).await?;
    let receiver = pack_store(&root, "receiver")?;
    let client = endpoint().await?;
    let report = PackSwarmDownloader::new(client.clone(), receiver.clone(), vec![peer(&router)])?
        .with_piece_size(64 * KIB)?
        .download(object, bytes.len() as u64)
        .await?;
    assert_eq!(report.downloaded_bytes, bytes.len() as u64);
    // R2.5: one source keeps one record, not one per group or piece.
    assert_eq!(report.pieces.len(), 1);
    let stats = controller.stats().await;
    assert!(stats.requests_rejected > 0, "the window was not refused");
    assert_eq!(stats.requests_completed, 16);
    client.close().await;
    router.shutdown().await?;
    Ok(())
}

/// The slots of the launcher: two per peer under a window of four. The
/// refusals of the first window reveal the two slots and the window stays
/// there: no further request is refused, where growing the window back after
/// every success cost one refusal per piece.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn window_stays_at_the_slots_a_refusal_revealed() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(16 * 64 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let controller = ServeController::new(ServeConfig {
        max_slots: 4,
        max_slots_per_peer: 2,
        upload_kib_per_second: 0,
    })?;
    let router = seeder(pack_store(&root, "seed")?, &bytes, Some(controller.clone())).await?;
    let client = endpoint().await?;
    let report = PackSwarmDownloader::new(
        client.clone(),
        pack_store(&root, "receiver")?,
        vec![peer(&router)],
    )?
    .with_piece_size(64 * KIB)?
    .download(object, bytes.len() as u64)
    .await?;
    assert_eq!(report.downloaded_bytes, bytes.len() as u64);
    let stats = controller.stats().await;
    assert_eq!(stats.requests_completed, 16);
    assert!(
        (1..=3).contains(&stats.requests_rejected),
        "{} requests refused for 16 pieces",
        stats.requests_rejected
    );
    client.close().await;
    router.shutdown().await?;
    Ok(())
}

/// The only provider is full (its single slot is taken by someone else):
/// every request is refused with no request of ours in flight. That is
/// a pause, not a fault: the provider is asked again by timer and the
/// download finishes once the slot frees up.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn busy_provider_is_retried_by_timer() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(4 * 64 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let controller = ServeController::new(ServeConfig {
        max_slots: 1,
        max_slots_per_peer: 1,
        upload_kib_per_second: 0,
    })?;
    let other = SecretKey::generate().public();
    let taken = controller
        .acquire(other, Some(std::net::Ipv4Addr::new(192, 0, 2, 1).into()))
        .await?;
    let router = seeder(pack_store(&root, "seed")?, &bytes, Some(controller.clone())).await?;
    let receiver = pack_store(&root, "receiver")?;
    let client = endpoint().await?;
    let downloader = PackSwarmDownloader::new(client.clone(), receiver, vec![peer(&router)])?
        .with_piece_size(64 * KIB)?;
    let download = tokio::spawn(async move { downloader.download(object, 4 * 64 * KIB).await });
    sleep(Duration::from_millis(2500)).await;
    assert!(
        controller.stats().await.requests_rejected >= 3,
        "slot was not refused"
    );
    taken.finish(0).await;
    let report = timeout(Duration::from_secs(10), download).await???;
    assert_eq!(report.downloaded_bytes, bytes.len() as u64);
    client.close().await;
    router.shutdown().await?;
    Ok(())
}

/// Refuses connections until `open` is set.
#[derive(Debug, Clone)]
struct Flaky {
    inner: DirectBlobsProtocol,
    open: Arc<std::sync::atomic::AtomicBool>,
}

impl ProtocolHandler for Flaky {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        if !self.open.load(Ordering::SeqCst) {
            connection.close(3u32.into(), b"not reachable yet");
            return Ok(());
        }
        self.inner.accept(connection).await
    }
}

/// R2.4: the only provider, unreachable at the start and at its first
/// retry, serves the download from the second one (schedule 1/5/15 min
/// scaled to 0.1/0.3/0.9 s): the download waits for the schedule.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unreachable_peer_rejoins_on_retry_schedule() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(1024 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let late_store = pack_store(&root, "late")?;
    late_store.create(object, bytes.len() as u64)?;
    late_store.write_range(object, 0, &bytes)?;
    let open = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flaky = Flaky {
        inner: DirectBlobsProtocol::new(BlobsProtocol::new(&PackBlobStore::new(late_store), None)),
        open: open.clone(),
    };
    let late = Router::builder(endpoint().await?)
        .accept(crate::BLOBS_ALPN, flaky)
        .spawn();
    let receiver = pack_store(&root, "receiver")?;
    let client = endpoint().await?;
    let downloader = PackSwarmDownloader::new(client.clone(), receiver.clone(), vec![peer(&late)])?
        .with_piece_size(64 * KIB)?
        .with_reconnect_after([
            Duration::from_millis(100),
            Duration::from_millis(300),
            Duration::from_millis(900),
        ]);
    let download = tokio::spawn(async move { downloader.download(object, 1024 * KIB).await });
    // Past the first retry (0.1 s), before the second one (0.4 s).
    sleep(Duration::from_millis(250)).await;
    open.store(true, Ordering::SeqCst);
    let report = download.await??;
    assert!(report
        .pieces
        .iter()
        .all(|piece| piece.peer_id == late.endpoint().id()));
    assert_eq!(
        receiver.read_range(object, ByteRange::new(0, bytes.len() as u64)?)?,
        bytes
    );
    client.close().await;
    late.shutdown().await?;
    Ok(())
}

/// The candidate cap counts connected candidates, not every one asked:
/// seventeen unreachable ones come first, more than `MAX_OPEN_CANDIDATES`,
/// and each lets the next in, so the seeder behind them is reached at once
/// instead of after the no-progress time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unreachable_candidates_do_not_use_up_the_cap() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(256 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let size = bytes.len() as u64;
    let refusing = Flaky {
        inner: DirectBlobsProtocol::new(BlobsProtocol::new(
            &PackBlobStore::new(pack_store(&root, "none")?),
            None,
        )),
        open: Default::default(),
    };
    let mut routers = Vec::new();
    for _ in 0..=MAX_OPEN_CANDIDATES {
        let router = Router::builder(endpoint().await?)
            .accept(crate::BLOBS_ALPN, refusing.clone())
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
    )?;
    let report = timeout(Duration::from_secs(20), downloader.download(object, size)).await??;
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

/// Health is shared by the downloads of a session, and a provider that has
/// only some of the objects is normal (policy §5). A seeder of object A is
/// asked for object B, which it does not have: that is not a fault, so it
/// stays eligible and serves A right after.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn provider_without_one_object_stays_eligible_for_another() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (a, b) = (payload(256 * KIB), payload(512 * KIB));
    let only_a = seeder(pack_store(&root, "a")?, &a, None).await?;
    // Slow enough for the first seeder to be asked again before B is done.
    let only_b = seeder(pack_store(&root, "b")?, &b, Some(throttled(256).await?)).await?;
    let client = endpoint().await?;
    let health = Arc::new(PeerHealth::default());
    let receiver = pack_store(&root, "receiver")?;
    let report = PackSwarmDownloader::new(
        client.clone(),
        receiver.clone(),
        vec![peer(&only_a), peer(&only_b)],
    )?
    .with_piece_size(64 * KIB)?
    .with_peer_health(health.clone())
    .download(ObjectId::from(blake3::hash(&b)), b.len() as u64)
    .await?;
    assert_eq!(report.providers_used, 1);
    assert!(
        health.lock().is_eligible(only_a.endpoint().id()),
        "a provider without object B was deferred for every object"
    );
    let downloader = PackSwarmDownloader::new(client.clone(), receiver, vec![peer(&only_a)])?
        .with_peer_health(health);
    let object = ObjectId::from(blake3::hash(&a));
    let report = timeout(
        Duration::from_secs(10),
        downloader.download(object, a.len() as u64),
    )
    .await??;
    assert_eq!(report.downloaded_bytes, a.len() as u64);
    client.close().await;
    only_a.shutdown().await?;
    only_b.shutdown().await?;
    Ok(())
}

/// Closes the first connection it accepts after a short while.
#[derive(Debug, Clone)]
struct DropsFirst {
    inner: DirectBlobsProtocol,
    dropped: Arc<std::sync::atomic::AtomicBool>,
}

impl ProtocolHandler for DropsFirst {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        if !self.dropped.swap(true, Ordering::SeqCst) {
            let first = connection.clone();
            tokio::spawn(async move {
                sleep(Duration::from_millis(300)).await;
                first.close(4u32.into(), b"dropped");
            });
        }
        self.inner.accept(connection).await
    }
}

/// R2.10: after its connection breaks, a provider is subscribed to Observe
/// again: the data it gets later is announced and downloaded.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reconnected_peer_observes_again() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(256 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let size = bytes.len() as u64;
    let store = pack_store(&root, "late")?;
    store.create(object, size)?;
    let provider = DropsFirst {
        inner: DirectBlobsProtocol::new(BlobsProtocol::new(
            &PackBlobStore::new(store.clone()),
            None,
        )),
        dropped: Default::default(),
    };
    let router = Router::builder(endpoint().await?)
        .accept(crate::BLOBS_ALPN, provider)
        .spawn();
    let receiver = pack_store(&root, "receiver")?;
    let client = endpoint().await?;
    let downloader =
        PackSwarmDownloader::new(client.clone(), receiver.clone(), vec![peer(&router)])?
            .with_piece_size(64 * KIB)?;
    let download = tokio::spawn(async move { downloader.download(object, size).await });
    // The data arrives after the first connection broke.
    sleep(Duration::from_millis(600)).await;
    store.write_range(object, 0, &bytes)?;
    let report = timeout(PIECE_TIMEOUT / 3, download).await???;
    assert_eq!(report.downloaded_bytes, size);
    client.close().await;
    router.shutdown().await?;
    Ok(())
}
