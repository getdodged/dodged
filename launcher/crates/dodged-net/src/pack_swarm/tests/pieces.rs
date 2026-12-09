//! Тесты выбора кусков: частичные источники и недостающие группы, докачка
//! прерванного запроса, редкость, копии endgame без двойного зачёта.

use super::*;

#[test]
fn partial_availability_uses_whole_missing_groups_and_coalesces() {
    let size = 5 * GROUP_SIZE + 17;
    let wanted = vec![ByteRange {
        start: GROUP_SIZE,
        end: size,
    }];
    let have = ChunkRanges::bytes(0..3 * GROUP_SIZE) | ChunkRanges::bytes(4 * GROUP_SIZE..size);
    assert_eq!(
        available_groups(&wanted, &have),
        vec![
            ByteRange {
                start: GROUP_SIZE,
                end: 3 * GROUP_SIZE
            },
            ByteRange {
                start: 4 * GROUP_SIZE,
                end: size
            },
        ]
    );
    assert_eq!(
        availability(&[have], &[], DEFAULT_PIECE_SIZE, size),
        vec![1]
    );
    let partial_group = ChunkRanges::bytes(GROUP_SIZE..GROUP_SIZE + 1024);
    assert!(available_groups(&wanted, &partial_group).is_empty());
    assert_eq!(
        availability(&[partial_group], &[], DEFAULT_PIECE_SIZE, size),
        vec![0]
    );
}

async fn import_ranges(store: &PackStore, bytes: &[u8], ranges: ChunkRanges) -> Result<()> {
    let hash = Hash::new(bytes);
    store.create(ObjectId::from_bytes(*hash.as_bytes()), bytes.len() as u64)?;
    let source = MemStore::new();
    source.add_slice(bytes).await?;
    let bao = source.export_bao(hash, ranges.clone()).bao_to_vec().await?;
    PackBlobStore::new(store.clone())
        .import_bao_bytes(hash, ranges, bao)
        .await?;
    Ok(())
}

/// Default 1 MiB scheduling must also assemble a piece from peers with
/// fewer than 1 MiB each, including the original 16 KiB + 16 KiB failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn default_piece_assembles_complementary_partial_sources() -> Result<()> {
    for size in [2 * GROUP_SIZE, DEFAULT_PIECE_SIZE, DEFAULT_PIECE_SIZE + 17] {
        let root = tempfile::tempdir()?;
        let bytes = payload(size);
        let object = ObjectId::from(blake3::hash(&bytes));
        let split = (size / 2 / GROUP_SIZE) * GROUP_SIZE;
        let a = pack_store(&root, "a")?;
        let b = pack_store(&root, "b")?;
        import_ranges(&a, &bytes, ChunkRanges::bytes(0..split)).await?;
        import_ranges(&b, &bytes, ChunkRanges::bytes(split..size)).await?;
        let a = serve(a, None).await?;
        let b = serve(b, None).await?;
        let receiver = pack_store(&root, "receiver")?;
        let client = endpoint().await?;
        let downloader =
            PackSwarmDownloader::new(client.clone(), receiver.clone(), vec![peer(&a), peer(&b)])?;
        let report = timeout(Duration::from_secs(10), downloader.download(object, size)).await??;
        assert_eq!(report.piece_count, size.div_ceil(DEFAULT_PIECE_SIZE));
        assert_eq!(report.providers_used, 2);
        assert_eq!(report.downloaded_bytes, size);
        assert_eq!(
            report.pieces.iter().map(|p| p.end - p.start).sum::<u64>(),
            size
        );
        let mut covered = 0;
        for piece in report.pieces {
            assert_eq!(piece.start, covered, "unique contiguous credit");
            covered = piece.end;
            assert_eq!(
                piece.peer_id,
                if piece.start < split {
                    a.endpoint().id()
                } else {
                    b.endpoint().id()
                }
            );
        }
        assert_eq!(covered, size);
        assert_eq!(
            receiver.read_range(object, ByteRange::new(0, size)?)?,
            bytes
        );
        a.shutdown().await?;
        b.shutdown().await?;
        client.close().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn default_piece_resume_requests_only_peer_missing_groups_and_tail() -> Result<()> {
    let root = tempfile::tempdir()?;
    let size = 5 * GROUP_SIZE + 17;
    let bytes = payload(size);
    let object = ObjectId::from(blake3::hash(&bytes));
    let local =
        ChunkRanges::bytes(0..GROUP_SIZE) | ChunkRanges::bytes(2 * GROUP_SIZE..4 * GROUP_SIZE);
    let remote =
        ChunkRanges::bytes(GROUP_SIZE..2 * GROUP_SIZE) | ChunkRanges::bytes(4 * GROUP_SIZE..size);
    let provider = pack_store(&root, "provider")?;
    import_ranges(&provider, &bytes, remote).await?;
    let provider = serve(provider, None).await?;
    let receiver = pack_store(&root, "receiver")?;
    import_ranges(&receiver, &bytes, local).await?;
    let client = endpoint().await?;
    let downloader =
        PackSwarmDownloader::new(client.clone(), receiver.clone(), vec![peer(&provider)])?;
    let report = timeout(Duration::from_secs(10), downloader.download(object, size)).await??;
    assert_eq!(report.piece_count, 1);
    assert_eq!(report.downloaded_bytes, 2 * GROUP_SIZE + 17);
    assert_eq!(
        report
            .pieces
            .iter()
            .map(|p| (p.start, p.end))
            .collect::<Vec<_>>(),
        vec![(GROUP_SIZE, 2 * GROUP_SIZE), (4 * GROUP_SIZE, size),]
    );
    assert_eq!(
        receiver.read_range(object, ByteRange::new(0, size)?)?,
        bytes
    );
    provider.shutdown().await?;
    client.close().await;
    Ok(())
}

/// Ensure the full peer becomes available only after the partial peer
/// got a request. This makes the endgame overlap deterministic.
#[derive(Debug)]
struct WaitBlobs {
    inner: DirectBlobsProtocol,
    ready: Arc<Notify>,
}

impl ProtocolHandler for WaitBlobs {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        self.ready.notified().await;
        self.inner.accept(connection).await
    }
}

#[derive(Debug)]
struct InterruptedPartial {
    size: u64,
    ranges: ChunkRanges,
    prefix: Vec<u8>,
    sent: Arc<Notify>,
    interrupt: Arc<Notify>,
    ready: Arc<Notify>,
    gets: Arc<AtomicUsize>,
}

impl ProtocolHandler for InterruptedPartial {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        if self.gets.load(Ordering::SeqCst) > 0 {
            connection.close(0u32.into(), b"provider disappeared");
            return Ok(());
        }
        let mut observes = Vec::new();
        while let Ok((mut send, mut recv)) = connection.accept_bi().await {
            let request = recv.read_to_end(64 * 1024).await.unwrap_or_default();
            if request.first() == Some(&1) {
                let mut reply = Vec::new();
                irpc::util::WriteVarintExt::write_length_prefixed(
                    &mut reply,
                    iroh_blobs::protocol::ObserveItem {
                        size: self.size,
                        ranges: self.ranges.clone(),
                    },
                )
                .map_err(AcceptError::from)?;
                let _ = send.write_all(&reply).await;
                observes.push(send);
            } else {
                self.gets.fetch_add(1, Ordering::SeqCst);
                let _ = send.write_all(&self.prefix).await;
                self.sent.notify_one();
                self.interrupt.notified().await;
                connection.close(0u32.into(), b"interrupted fragmented Get");
                self.ready.notify_one();
                break;
            }
        }
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_fragmented_get_keeps_verified_prefix_and_completes() -> Result<()> {
    let root = tempfile::tempdir()?;
    let size = 4 * GROUP_SIZE;
    let bytes = payload(size);
    let hash = Hash::new(&bytes);
    let object = ObjectId::from_bytes(*hash.as_bytes());
    let ranges = ChunkRanges::bytes(0..GROUP_SIZE) | ChunkRanges::bytes(2 * GROUP_SIZE..size);
    let source = MemStore::new();
    source.add_slice(&bytes).await?;
    let mut prefix = source.export_bao(hash, ranges.clone()).bao_to_vec().await?;
    prefix.truncate(prefix.len() - GROUP_SIZE as usize);
    let sent = Arc::new(Notify::new());
    let interrupt = Arc::new(Notify::new());
    let ready = Arc::new(Notify::new());
    let gets = Arc::new(AtomicUsize::new(0));
    let partial = Router::builder(endpoint().await?)
        .accept(
            crate::BLOBS_ALPN,
            InterruptedPartial {
                size,
                ranges,
                prefix,
                sent: sent.clone(),
                interrupt: interrupt.clone(),
                ready: ready.clone(),
                gets: gets.clone(),
            },
        )
        .spawn();
    let other = pack_store(&root, "other")?;
    import_ranges(&other, &bytes, ChunkRanges::bytes(GROUP_SIZE..size)).await?;
    let other = Router::builder(endpoint().await?)
        .accept(
            crate::BLOBS_ALPN,
            WaitBlobs {
                inner: DirectBlobsProtocol::new(BlobsProtocol::new(
                    &PackBlobStore::new(other),
                    None,
                )),
                ready,
            },
        )
        .spawn();
    let receiver = pack_store(&root, "receiver")?;
    receiver.create(object, size)?;
    let mut verified = receiver.subscribe(object)?;
    let observe_prefix = tokio::spawn(async move {
        sent.notified().await;
        while verified.borrow_and_update().status.verified_bytes < GROUP_SIZE {
            verified.changed().await.unwrap();
        }
        // g0 was flushed when g2 started, but the Get still lacks g3.
        interrupt.notify_one();
    });
    let client = endpoint().await?;
    let downloader = PackSwarmDownloader::new(
        client.clone(),
        receiver.clone(),
        vec![peer(&partial), peer(&other)],
    )?
    .with_reconnect_after([Duration::from_millis(20); 3]);
    let report = timeout(Duration::from_secs(10), downloader.download(object, size)).await??;
    observe_prefix.await?;
    assert_eq!(gets.load(Ordering::SeqCst), 1);
    assert_eq!(report.downloaded_bytes, size);
    assert!(!report.pieces.is_empty());
    let mut end = GROUP_SIZE;
    for piece in report.pieces {
        assert_eq!(piece.peer_id, other.endpoint().id());
        assert!(piece.start >= end, "no credit for failed Get or overlap");
        end = piece.end;
    }
    assert_eq!(end, size);
    assert_eq!(
        receiver.read_range(object, ByteRange::new(0, size)?)?,
        bytes
    );
    partial.shutdown().await?;
    other.shutdown().await?;
    client.close().await;
    Ok(())
}

#[derive(Debug)]
struct ObserveOnly {
    size: u64,
    ranges: ChunkRanges,
    observed: Arc<Notify>,
}

impl ProtocolHandler for ObserveOnly {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let (mut send, mut recv) = connection.accept_bi().await.map_err(AcceptError::from)?;
        let request = recv.read_to_end(64 * 1024).await.unwrap_or_default();
        assert_eq!(request.first(), Some(&1));
        let mut reply = Vec::new();
        irpc::util::WriteVarintExt::write_length_prefixed(
            &mut reply,
            iroh_blobs::protocol::ObserveItem {
                size: self.size,
                ranges: self.ranges.clone(),
            },
        )
        .map_err(AcceptError::from)?;
        let _ = send.write_all(&reply).await;
        self.observed.notify_one();
        connection.closed().await;
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_verified_store_update_wakes_idle_scheduler() -> Result<()> {
    let root = tempfile::tempdir()?;
    let size = 2 * GROUP_SIZE;
    let bytes = payload(size);
    let object = ObjectId::from(blake3::hash(&bytes));
    let observed = Arc::new(Notify::new());
    let provider = Router::builder(endpoint().await?)
        .accept(
            crate::BLOBS_ALPN,
            ObserveOnly {
                size,
                ranges: ChunkRanges::bytes(0..GROUP_SIZE),
                observed: observed.clone(),
            },
        )
        .spawn();
    let receiver = pack_store(&root, "receiver")?;
    import_ranges(&receiver, &bytes, ChunkRanges::bytes(0..GROUP_SIZE)).await?;
    let client = endpoint().await?;
    let downloader =
        PackSwarmDownloader::new(client.clone(), receiver.clone(), vec![peer(&provider)])?;
    let download = tokio::spawn(async move { downloader.download(object, size).await });
    timeout(Duration::from_secs(5), observed.notified()).await?;
    // No further peer events: only the late importer can wake the scheduler.
    sleep(Duration::from_millis(100)).await;
    import_ranges(&receiver, &bytes, ChunkRanges::bytes(GROUP_SIZE..size)).await?;
    let report = timeout(Duration::from_secs(2), download).await???;
    assert_eq!(report.downloaded_bytes, GROUP_SIZE);
    assert!(
        report.pieces.is_empty(),
        "external writes do not imply provider credit"
    );
    assert_eq!(
        receiver.read_range(object, ByteRange::new(0, size)?)?,
        bytes
    );
    provider.shutdown().await?;
    client.close().await;
    Ok(())
}

#[test]
fn rarity_ignores_already_verified_groups() {
    let mut have = vec![ChunkRanges::bytes(0..GROUP_SIZE); 100];
    have.push(ChunkRanges::bytes(GROUP_SIZE..2 * GROUP_SIZE));
    have.extend(vec![ChunkRanges::bytes(2 * GROUP_SIZE..4 * GROUP_SIZE); 2]);
    let local = [ByteRange {
        start: 0,
        end: GROUP_SIZE,
    }];
    let counts = availability(&have, &local, 2 * GROUP_SIZE, 4 * GROUP_SIZE);
    assert_eq!(counts, vec![1, 2]);
    let mut queue = [1, 0];
    rarest_first(&mut queue, &counts, &RandomState::new());
    assert_eq!(queue, [0, 1]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn partial_piece_endgame_copies_exact_subset_without_double_credit() -> Result<()> {
    use iroh_blobs::provider::events::{EventMask, EventSender, ProviderMessage, RequestMode};
    let root = tempfile::tempdir()?;
    let size = 8 * GROUP_SIZE + 17;
    let split = 4 * GROUP_SIZE;
    let bytes = payload(size);
    let hash = Hash::new(&bytes);
    let object = ObjectId::from_bytes(*hash.as_bytes());
    let partial = pack_store(&root, "partial")?;
    import_ranges(&partial, &bytes, ChunkRanges::bytes(0..split)).await?;
    let full = pack_store(&root, "full")?;
    import_ranges(&full, &bytes, ChunkRanges::all()).await?;
    let ready = Arc::new(Notify::new());
    let copied = Arc::new(Notify::new());
    let full_gets = Arc::new(Mutex::new(Vec::new()));
    let mask = EventMask {
        get: RequestMode::Intercept,
        ..EventMask::DEFAULT
    };
    let (partial_tx, mut partial_rx) = EventSender::channel(64, mask);
    let start_full = ready.clone();
    let wait_copy = copied.clone();
    let partial_events = tokio::spawn(async move {
        while let Some(message) = partial_rx.recv().await {
            if let ProviderMessage::GetRequestReceived(message) = message {
                start_full.notify_one();
                wait_copy.notified().await;
                let _ = message.tx.send(Ok(())).await;
            }
        }
    });
    let (full_tx, mut full_rx) = EventSender::channel(64, mask);
    let gets = full_gets.clone();
    let full_events = tokio::spawn(async move {
        while let Some(message) = full_rx.recv().await {
            if let ProviderMessage::GetRequestReceived(message) = message {
                gets.lock().unwrap().push(message.request.clone());
                copied.notify_one();
                let _ = message.tx.send(Ok(())).await;
            }
        }
    });
    let partial = Router::builder(endpoint().await?)
        .accept(
            crate::BLOBS_ALPN,
            DirectBlobsProtocol::new(BlobsProtocol::new(
                &PackBlobStore::new(partial),
                Some(partial_tx),
            )),
        )
        .spawn();
    let full = Router::builder(endpoint().await?)
        .accept(
            crate::BLOBS_ALPN,
            WaitBlobs {
                inner: DirectBlobsProtocol::new(BlobsProtocol::new(
                    &PackBlobStore::new(full),
                    Some(full_tx),
                )),
                ready,
            },
        )
        .spawn();
    let receiver = pack_store(&root, "receiver")?;
    let client = endpoint().await?;
    let downloader = PackSwarmDownloader::new(
        client.clone(),
        receiver.clone(),
        vec![peer(&partial), peer(&full)],
    )?;
    let report = timeout(Duration::from_secs(10), downloader.download(object, size)).await??;
    let requests = full_gets.lock().unwrap().clone();
    assert_eq!(
        requests.len(),
        2,
        "one exact endgame copy, then the remainder"
    );
    assert_eq!(
        requests[0],
        GetRequest::blob_ranges(hash, ChunkRanges::bytes(0..split))
    );
    assert_eq!(
        requests[1],
        GetRequest::blob_ranges(hash, ChunkRanges::bytes(split..size))
    );
    assert_eq!(report.downloaded_bytes, size);
    let mut covered = 0;
    for piece in report.pieces {
        assert_eq!(piece.start, covered, "copies must not overlap credits");
        covered = piece.end;
    }
    assert_eq!(covered, size);
    assert_eq!(
        receiver.read_range(object, ByteRange::new(0, size)?)?,
        bytes
    );
    partial.shutdown().await?;
    full.shutdown().await?;
    partial_events.abort();
    full_events.abort();
    client.close().await;
    Ok(())
}

/// R2.15: whole pieces count per peer; the rarest go first, equal ones in
/// random order.
#[test]
fn rarest_first_breaks_ties_randomly() {
    let piece = 64 * KIB;
    let have = [
        ChunkRanges::bytes(0..4 * piece),
        ChunkRanges::bytes(piece..2 * piece + 7) | ChunkRanges::bytes(3 * piece..4 * piece),
    ];
    let counts = availability(&have, &[], piece, 4 * piece);
    assert_eq!(counts, vec![1, 2, 1, 2]);
    let mut first = BTreeSet::new();
    for _ in 0..32 {
        let mut queue = [0, 1, 2, 3];
        rarest_first(&mut queue, &counts, &RandomState::new());
        assert!(matches!(queue, [0 | 2, 0 | 2, 1 | 3, 1 | 3]), "{queue:?}");
        first.insert(queue[0]);
    }
    assert_eq!(first.len(), 2, "equal pieces must not keep one order");
}

/// The tail is not held by a provider that never answers: endgame
/// copies finish it well before the 15 s no-progress timeout.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn endgame_no_tail_stall() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bytes = payload(512 * KIB);
    let object = ObjectId::from(blake3::hash(&bytes));
    let (staller, gets) = fake(bytes.len() as u64, false).await?;
    let honest = seeder(pack_store(&root, "honest")?, &bytes, None).await?;
    let receiver = pack_store(&root, "receiver")?;
    let client = endpoint().await?;
    let started = Instant::now();
    let report = PackSwarmDownloader::new(
        client.clone(),
        receiver.clone(),
        vec![peer(&staller), peer(&honest)],
    )?
    .with_piece_size(64 * KIB)?
    .download(object, bytes.len() as u64)
    .await?;
    assert!(
        started.elapsed() < PIECE_TIMEOUT / 2,
        "{:?}",
        started.elapsed()
    );
    assert!(gets.load(Ordering::SeqCst) >= 1, "the staller got a piece");
    assert_eq!(report.downloaded_bytes, bytes.len() as u64);
    client.close().await;
    staller.shutdown().await?;
    honest.shutdown().await?;
    Ok(())
}

/// N3: an Observe item is cut to the object, and a bitfield with more
/// boundaries than the object has groups is refused (the provider is then
/// banned like one that sent bad data).
#[test]
fn observe_ranges_are_cut_to_the_object_and_bounded() {
    let size = 4 * GROUP_SIZE + 100;
    let nothing = ChunkRanges::empty();
    // "Everything" and a claim far beyond the end are the object itself.
    let whole = ChunkRanges::bytes(0..size);
    assert_eq!(
        observed(&nothing, &ChunkRanges::all(), size),
        Some(whole.clone())
    );
    let beyond = ChunkRanges::bytes(GROUP_SIZE..1 << 40);
    let cut = observed(&nothing, &beyond, size).expect("cut to the object");
    assert_eq!(cut, ChunkRanges::bytes(GROUP_SIZE..size));
    assert_eq!(
        observed(
            &nothing,
            &ChunkRanges::bytes(size + GROUP_SIZE..1 << 40),
            size
        ),
        Some(ChunkRanges::empty())
    );
    // A later item is the difference to the bitfield before it.
    let first = ChunkRanges::bytes(0..GROUP_SIZE);
    let more = ChunkRanges::bytes(GROUP_SIZE..2 * GROUP_SIZE);
    assert_eq!(
        observed(&first, &more, size),
        Some(ChunkRanges::bytes(0..2 * GROUP_SIZE))
    );
    // Every other group: as fragmented as a bitfield of five groups gets.
    let mut striped = ChunkRanges::empty();
    for group in [0, 2, 4] {
        striped |= ChunkRanges::bytes(group * GROUP_SIZE..((group + 1) * GROUP_SIZE).min(size));
    }
    assert!(observed(&nothing, &striped, size).is_some());
    // Every other 1 KiB chunk has more boundaries than the object has
    // groups, at once or built up item by item.
    let mut dust = ChunkRanges::empty();
    for chunk in (0..size / 1024).step_by(2) {
        dust |= ChunkRanges::bytes(chunk * 1024..(chunk + 1) * 1024);
    }
    assert_eq!(observed(&nothing, &dust, size), None);
    let mut have = striped;
    let mut refused = false;
    for chunk in (1..size / 1024).step_by(2) {
        let item = ChunkRanges::bytes(chunk * 1024..chunk * 1024 + 1);
        match observed(&have, &item, size) {
            Some(next) => have = next,
            None => refused = true,
        }
    }
    assert!(refused, "many small items are refused as well");
}
