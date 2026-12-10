//! Tests of status and limits: the cadence of progress events, the halved
//! download limit while a game runs, measured rates and connections.

use super::*;

/// `DownloadProgress` is sent at most every 250 ms per request (R3.7).
#[test]
fn download_progress_is_rate_limited() {
    let mut meter = RateMeter::default();
    assert!(meter.progress(1, 0));
    assert!(!meter.progress(1, 1024));
    assert!(meter.progress(2, 0), "limit is per request");
    meter.verified.get_mut(&1).unwrap().1 = Some(Instant::now() - PROGRESS_INTERVAL);
    assert!(meter.progress(1, 2048));
    assert_eq!(meter.received, 2048, "skipped events still count bytes");
}

#[test]
fn rate_meter_advance_excludes_local_reuse_and_throttles_cadence() {
    let mut meter = RateMeter::default();
    // 500 KiB already came from local base reuse; only 128 KiB crossed the wire.
    assert!(meter.advance(7, 640 * 1024, 128 * 1024));
    assert_eq!(meter.received, 128 * 1024);
    assert_eq!(meter.verified[&7].0, 640 * 1024);

    // Within 250 ms updates are throttled (including local-only progress), while bytes still count.
    assert!(!meter.advance(7, 650 * 1024, 138 * 1024));
    assert_eq!(meter.received, 138 * 1024);
    assert!(!meter.advance(7, 700 * 1024, 0));
    assert_eq!(meter.received, 138 * 1024);
    meter.verified.get_mut(&7).unwrap().1 = Some(Instant::now() - PROGRESS_INTERVAL);
    assert!(meter.advance(7, 720 * 1024, 158 * 1024));
    assert_eq!(meter.received, 158 * 1024);
}

/// Policy §5: while a game runs downloads get half the limit; after it exits the
/// full limit returns. Without a limit the half comes from the peak rate.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn game_halves_download_limit_until_it_exits() -> anyhow::Result<()> {
    assert_eq!(receive_config(0, true, 6 * 1024).upload_kib_per_second, 3);
    assert_eq!(receive_config(0, true, 0).upload_kib_per_second, 0);
    assert_eq!(receive_config(0, false, 6 * 1024).upload_kib_per_second, 0);
    let root = tempfile::tempdir()?;
    let provider_store = PackStore::open(root.path().join("provider"))?.with_free_space_reserve(0);
    let mut objects = Vec::new();
    for seed in 0..2u8 {
        let bytes = (0..2 * 1024 * 1024)
            .map(|index| (index % 251) as u8 ^ seed)
            .collect::<Vec<_>>();
        let object = ObjectId(*blake3::hash(&bytes).as_bytes());
        provider_store.create(object, bytes.len() as u64)?;
        provider_store.write_range(object, 0, &bytes)?;
        objects.push((object, bytes.len() as u64));
    }
    let provider = Router::builder(client().await?)
        .accept(
            crate::BLOBS_ALPN,
            DirectBlobsProtocol::with_controller(
                &PackBlobStore::new(provider_store),
                ServeController::new(Default::default())?,
            ),
        )
        .spawn();
    let receiver = client().await?;
    let store = PackStore::open(root.path().join("receiver"))?.with_free_space_reserve(0);
    let receive = ServeController::new(Default::default())?;
    let limit = 2 * 1024 * 1024;
    for ((object, size), running) in objects.into_iter().zip([true, false]) {
        receive
            .set_config(receive_config(limit, running, 0))
            .await?;
        let started = Instant::now();
        PackSwarmDownloader::new(
            receiver.clone(),
            store.clone(),
            vec![DirectPeer::new(loopback(provider.endpoint()))],
        )?
        .with_receive_limit(receive.clone())
        .download(object, size)
        .await?;
        let rate = size as f64 / started.elapsed().as_secs_f64();
        let expected = if running { limit / 2 } else { limit } as f64;
        assert!(
            (0.8..=1.2).contains(&(rate / expected)),
            "game running {running}: {rate:.0} B/s, expected {expected}"
        );
    }
    receiver.close().await;
    provider.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_reports_measured_rates_and_connections() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let controller = ServeController::new(serve_config(Limits {
        upload_bytes_per_second: 1024 * 1024,
        download_bytes_per_second: 0,
        slots: 4,
    }))?;
    let mut session = session(root.path(), controller.clone()).await?;
    let mut meter = RateMeter::default();
    for byte in 1..=5 {
        session
            .store
            .create(ObjectId::from_bytes([byte; 32]), 16 * 1024)?;
    }
    let Event::Status {
        mode,
        public_node_id,
        reachability,
        peers,
        rates,
        dht_unreachable,
    } = status_event(Some(&session), &controller, &mut meter).await
    else {
        unreachable!()
    };
    assert_eq!(
        (mode, public_node_id, reachability, peers),
        (Mode::Invisible, None, Reachability::Closed, 0)
    );
    assert!(!dht_unreachable, "the DHT of this session is off");
    assert_eq!(rates, Rates::default(), "the limit is not a measured rate");

    session.set_mode(Mode::Public).await?;
    let Event::Status {
        public_node_id,
        reachability,
        ..
    } = status_event(Some(&session), &controller, &mut meter).await
    else {
        unreachable!()
    };
    let public = session.public.as_ref().expect("public endpoint");
    assert_eq!(public_node_id, Some(*public.endpoint().id().as_bytes()));
    // R6: without a global address the public node is closed from outside.
    let closed = record_addrs(public.endpoint(), false).is_empty();
    let expected = if closed {
        Reachability::Closed
    } else {
        Reachability::Unknown
    };
    assert_eq!(reachability, expected);

    // Two seconds of measured traffic: 2 MiB verified, 1 MiB served.
    meter.verified.insert(9, (0, None));
    meter.progress(9, 2 * 1024 * 1024);
    controller
        .acquire(
            SecretKey::generate().public(),
            Some(std::net::Ipv4Addr::LOCALHOST.into()),
        )
        .await?
        .finish(1024 * 1024)
        .await;
    meter.sampled_at = Some(Instant::now() - Duration::from_secs(2));
    let rates = meter.sample(controller.stats().await.bytes_sent);
    assert!((1_000_000..=1_100_000).contains(&rates.download_bytes_per_second));
    assert!((500_000..=550_000).contains(&rates.upload_bytes_per_second));
    session.shutdown().await
}
