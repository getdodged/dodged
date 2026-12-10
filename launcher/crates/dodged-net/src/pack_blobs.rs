//! iroh-blobs bridge backed by the DODGED `PackStore`, and the provider of
//! `dodged/blobs/1` (protocol §5.1) over it.
//!
//! The actor implements only these commands: `ImportBao` writes
//! bao-verified groups and their parent nodes into PackStore as they arrive;
//! `ExportBao` serves verified ranges, also of partial objects; `BlobStatus`
//! reads the status snapshot and `Observe` answers on each of its changes.
//! Every other command fails with an explicit error, so there is no second
//! store.

use std::{io, ops::Deref, sync::Arc};

use anyhow::{ensure, Context};
use bao_tree::{
    io::{
        mixed::{traverse_ranges_validated, EncodedItem},
        outboard::PreOrderOutboard,
        BaoContentItem,
    },
    BaoTree, ChunkNum, ChunkRanges,
};
use iroh::{
    endpoint::Connection,
    protocol::{AcceptError, ProtocolHandler},
    Endpoint,
};
use irpc::channel::mpsc;
use tokio::{
    task::JoinHandle,
    time::{timeout, Duration},
};

use crate::{
    connect, packstore::Snapshot, ByteRange, ObjectId, ObjectState, PackStore, ServeController,
    BLOBS_ALPN,
};

use iroh_blobs::{
    api::{
        self,
        blobs::{Bitfield, BlobStatus},
        proto::{
            self, AddProgressItem, BlobStatusMsg, Command, ExportBaoMsg, ExportProgressItem,
            ImportBaoMsg, ObserveMsg, ObserveRequest,
        },
    },
    store::IROH_BLOCK_SIZE,
    Hash,
};

/// A connected provider must finish a verified-size reply within this time.
/// QUIC keepalives do not imply progress on the request stream.
const SIZE_PROBE_TIMEOUT: Duration = Duration::from_secs(15);
/// Received leaves are coalesced into PackStore writes of this size.
const IMPORT_BATCH_BYTES: usize = 1024 * 1024;

/// Size of a download object. A bounded root object (the release manifest)
/// has no size in TON: it is taken from a peer's bao answer for the last
/// chunk, which iroh-blobs verifies together with the root, and rejected above
/// the bound before anything is allocated.
pub async fn object_size(
    endpoint: &Endpoint,
    store: &PackStore,
    peers: &[crate::DirectPeer],
    object: ObjectId,
    size: dodged_ipc::ObjectSize,
) -> anyhow::Result<u64> {
    object_size_with_timeout(endpoint, store, peers, object, size, SIZE_PROBE_TIMEOUT).await
}

async fn object_size_with_timeout(
    endpoint: &Endpoint,
    store: &PackStore,
    peers: &[crate::DirectPeer],
    object: ObjectId,
    size: dodged_ipc::ObjectSize,
    probe_timeout: Duration,
) -> anyhow::Result<u64> {
    let max = match size {
        dodged_ipc::ObjectSize::Exact(size) => return Ok(size),
        dodged_ipc::ObjectSize::Bounded(max) => max,
    };
    // The size of a local object is verified only when the hash tree proved
    // it: the object is complete or has a verified group. One registered
    // with a declared size and nothing verified is asked for like an unknown
    // one, and `PackStore::create` then registers it anew.
    let local = store
        .status(object)
        .ok()
        .filter(|status| status.state == ObjectState::Complete || status.verified_bytes > 0);
    let size = match local {
        Some(status) => status.size,
        None => {
            let probe = |_, peer: crate::DirectPeer| {
                let endpoint = endpoint.clone();
                async move {
                    let connection = connect(&endpoint, peer.addr, BLOBS_ALPN).await?;
                    let hash = Hash::from(object.0);
                    let probe = iroh_blobs::get::request::get_verified_size(&connection, &hash);
                    let size = timeout(probe_timeout, probe).await;
                    // Close on success, protocol failure and timeout alike.
                    // A timeout is not a corruption ban.
                    connection.close(0u32.into(), b"size probe finished");
                    anyhow::Ok(size.context("verified size probe timed out")??.0)
                }
            };
            crate::wire::first_ok(peers, probe).await?.1
        }
    };
    ensure!(
        size > 0 && size <= max,
        "object size {size} exceeds the bound {max}"
    );
    Ok(size)
}

/// A cloneable `iroh_blobs::Store` facade over `PackStore`.
#[derive(Debug, Clone)]
pub struct PackBlobStore {
    store: api::Store,
}

/// The `blobs/1` provider: the requests of [`crate::wire`] only, slots and
/// limits of a [`ServeController`].
#[derive(Debug, Clone)]
pub struct DirectBlobsProtocol {
    inner: iroh_blobs::BlobsProtocol,
    controller: Option<ServeController>,
    controller_task: Option<Arc<tokio::sync::Mutex<Option<JoinHandle<()>>>>>,
}

impl DirectBlobsProtocol {
    /// Test providers with their own event handling; production serves
    /// through [`Self::with_controller`].
    #[cfg(test)]
    pub(crate) fn new(inner: iroh_blobs::BlobsProtocol) -> Self {
        Self {
            inner,
            controller: None,
            controller_task: None,
        }
    }

    /// Builds the provider with the admission and accounting controller.
    ///
    /// `iroh-blobs` exposes provider events through its constructor, so the
    /// controller task must be started at the same time as the protocol.  The
    /// task is owned by the protocol and is stopped with the router, keeping
    /// SetMode/SetLimits lifecycle transitions from leaking a stale event
    /// consumer.
    pub fn with_controller(store: &PackBlobStore, controller: crate::ServeController) -> Self {
        let (sender, events) = controller.provider_events(64);
        let events_controller = controller.clone();
        let task = tokio::spawn(async move {
            events_controller.run_provider_events(events).await;
        });
        Self {
            inner: iroh_blobs::BlobsProtocol::new(store.as_ref(), Some(sender)),
            controller: Some(controller),
            controller_task: Some(Arc::new(tokio::sync::Mutex::new(Some(task)))),
        }
    }
}

impl ProtocolHandler for DirectBlobsProtocol {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        // Get slots are keyed by this peer and, at each request, by the IP
        // of the connection's direct path (policy §5).
        let id = connection.stable_id() as u64;
        if let Some(controller) = &self.controller {
            controller
                .register_connection(id, connection.remote_id(), connection.clone())
                .await;
        }

        let result = self.inner.accept(connection).await;
        if let Some(controller) = &self.controller {
            controller.forget_connection(id).await;
        }
        result
    }

    async fn shutdown(&self) {
        if let Some(task) = &self.controller_task {
            if let Some(task) = task.lock().await.take() {
                task.abort();
                let _ = task.await;
            }
        }
        self.inner.shutdown().await;
    }
}

impl Deref for PackBlobStore {
    type Target = api::Store;

    fn deref(&self) -> &Self::Target {
        &self.store
    }
}

impl From<PackBlobStore> for api::Store {
    fn from(value: PackBlobStore) -> Self {
        value.store
    }
}

impl AsRef<api::Store> for PackBlobStore {
    fn as_ref(&self) -> &api::Store {
        &self.store
    }
}

impl PackBlobStore {
    /// Spawn the local store actor.
    pub fn new(pack_store: PackStore) -> Self {
        let (sender, receiver) = tokio::sync::mpsc::channel(32);
        tokio::spawn(
            Actor {
                commands: receiver,
                tasks: tokio::task::JoinSet::new(),
                pack_store: Arc::new(pack_store),
            }
            .run(),
        );
        Self {
            store: api::Store::from_sender(irpc::LocalSender::from(sender).into()),
        }
    }
}

struct Actor {
    commands: tokio::sync::mpsc::Receiver<proto::Command>,
    tasks: tokio::task::JoinSet<()>,
    pack_store: Arc<PackStore>,
}

impl Actor {
    async fn handle_command(&mut self, cmd: Command) -> bool {
        let store = self.pack_store.clone();
        match cmd {
            Command::ImportBao(ImportBaoMsg { inner, rx, tx, .. }) => {
                self.tasks.spawn(async move {
                    let result = import_bao(store, inner.hash, inner.size.get(), rx)
                        .await
                        .map_err(|error| api::Error::other(format!("{error:#}")));
                    let _ = tx.send(result).await;
                });
            }
            Command::ExportBao(ExportBaoMsg { inner, tx, .. }) => {
                self.tasks
                    .spawn(export_bao(store, inner.hash, inner.ranges, tx));
            }

            Command::Observe(ObserveMsg {
                inner: ObserveRequest { hash },
                tx,
                ..
            }) => {
                self.tasks.spawn(observe(store, hash, tx));
            }
            Command::BlobStatus(BlobStatusMsg { inner, tx, .. }) => {
                let id = ObjectId::from_bytes(*inner.hash.as_bytes());
                let status = match store.status(id) {
                    Ok(value) if value.state == ObjectState::Complete => {
                        BlobStatus::Complete { size: value.size }
                    }
                    Ok(value) => BlobStatus::Partial {
                        size: Some(value.size),
                    },
                    Err(_) => BlobStatus::NotFound,
                };
                let _ = tx.send(status).await;
            }
            Command::Shutdown(cmd) => {
                let _ = cmd.tx.send(()).await;
                return true;
            }
            other => reject(other).await,
        }
        false
    }

    async fn run(mut self) {
        loop {
            tokio::select! {
                Some(cmd) = self.commands.recv() => {
                    if self.handle_command(cmd).await {
                        break;
                    }
                }
                Some(_) = self.tasks.join_next(), if !self.tasks.is_empty() => {}
                else => break,
            }
        }
    }
}

/// Other commands (paths, bytes, ranges, tags, deletion) fail explicitly.
/// Commands without an error channel fail by the dropped reply channel.
async fn reject(cmd: Command) {
    const MESSAGE: &str = "not supported by the DODGED PackStore bridge";
    let error = || api::Error::other(MESSAGE);
    let io_error = || io::Error::other(MESSAGE);
    match cmd {
        Command::ListBlobs(msg) => drop(msg.tx.send(Err(error())).await),
        Command::DeleteBlobs(msg) => drop(msg.tx.send(Err(error())).await),
        Command::ImportBytes(msg) => drop(msg.tx.send(AddProgressItem::Error(io_error())).await),
        Command::ImportByteStream(msg) => {
            drop(msg.tx.send(AddProgressItem::Error(io_error())).await)
        }
        Command::ImportPath(msg) => drop(msg.tx.send(AddProgressItem::Error(io_error())).await),
        Command::ExportPath(msg) => drop(msg.tx.send(ExportProgressItem::Error(error())).await),
        Command::ListTags(msg) => drop(msg.tx.send(vec![Err(error())]).await),
        Command::SetTag(msg) => drop(msg.tx.send(Err(error())).await),
        Command::DeleteTags(msg) => drop(msg.tx.send(Err(error())).await),
        Command::RenameTag(msg) => drop(msg.tx.send(Err(error())).await),
        Command::CreateTag(msg) => drop(msg.tx.send(Err(error())).await),
        Command::SyncDb(msg) => drop(msg.tx.send(Err(error())).await),
        Command::ClearProtected(msg) => drop(msg.tx.send(Err(error())).await),
        _ => {}
    }
}

/// Verified ranges from the in-memory map, as BLAKE3 chunk ranges.
fn verified_chunks(store: &PackStore, id: ObjectId) -> ChunkRanges {
    chunk_ranges(&store.verified_ranges(id).unwrap_or_default())
}

/// Sorted byte ranges as chunk ranges, merged pairwise: O(n log n).
pub(crate) fn chunk_ranges(ranges: &[ByteRange]) -> ChunkRanges {
    match ranges {
        [] => ChunkRanges::empty(),
        [range] => ChunkRanges::from(ChunkNum::chunks(range.start)..ChunkNum::chunks(range.end)),
        _ => {
            let (left, right) = ranges.split_at(ranges.len() / 2);
            chunk_ranges(left) | chunk_ranges(right)
        }
    }
}

fn bitfield(snapshot: &Snapshot) -> Bitfield {
    let status = &snapshot.status;
    match status.state {
        ObjectState::Complete => Bitfield::complete(status.size),
        ObjectState::Partial => Bitfield::new(chunk_ranges(&snapshot.ranges), status.size),
    }
}

/// Sends the current bitfield, then a new one on each change of the map, as
/// published by PackStore: no polling, no disk I/O and no object lock.
/// An unknown hash gets an empty bitfield and the subscription ends.
async fn observe(store: Arc<PackStore>, hash: Hash, tx: mpsc::Sender<Bitfield>) {
    let id = ObjectId::from_bytes(*hash.as_bytes());
    let Ok(mut changes) = store.subscribe(id) else {
        let _ = tx.send(Bitfield::empty()).await;
        return;
    };
    let mut sent = None;
    loop {
        let snapshot = changes.borrow_and_update().clone();
        let current = (snapshot.status.verified_bytes, snapshot.status.state);
        if sent != Some(current) {
            if tx.send(bitfield(&snapshot)).await.is_err() {
                return;
            }
            sent = Some(current);
        }
        tokio::select! {
            _ = tx.closed() => return,
            changed = changes.changed() => if changed.is_err() {
                return;
            },
        }
    }
}

/// Writes leaves already verified by the bao decoder, with their parents.
/// Only an object registered by the local downloader is written: a peer can
/// never create one.
async fn import_bao(
    store: Arc<PackStore>,
    hash: Hash,
    size: u64,
    mut rx: mpsc::Receiver<BaoContentItem>,
) -> anyhow::Result<()> {
    let id = ObjectId::from_bytes(*hash.as_bytes());
    ensure!(
        store.status(id)?.size == size,
        "bao size does not match the registered object"
    );
    let tree = BaoTree::new(size, IROH_BLOCK_SIZE);
    let mut parents = Vec::new();
    let mut data = Vec::with_capacity((size as usize).min(256 * 1024));
    let mut start = 0u64;
    loop {
        match rx.recv().await {
            Ok(Some(item)) => match item {
                BaoContentItem::Parent(parent) => {
                    // Nodes inside a 16 KiB group are not stored in the outboard.
                    if let Some(index) = tree.pre_order_offset(parent.node) {
                        let mut pair = [0u8; 64];
                        pair[..32].copy_from_slice(parent.pair.0.as_bytes());
                        pair[32..].copy_from_slice(parent.pair.1.as_bytes());
                        parents.push((index, pair));
                    }
                }
                BaoContentItem::Leaf(leaf) => {
                    let contiguous = start + data.len() as u64 == leaf.offset;
                    if !data.is_empty() && (!contiguous || data.len() >= IMPORT_BATCH_BYTES) {
                        flush_import(&store, id, size, &mut parents, start, &mut data).await?;
                    }
                    if data.is_empty() {
                        start = leaf.offset;
                    }
                    data.extend_from_slice(&leaf.data);
                }
            },
            Ok(None) => break,
            Err(error) => {
                // Persist already-verified leaves buffered before the stream failed.
                let _ = flush_import(&store, id, size, &mut parents, start, &mut data).await;
                return Err(error.into());
            }
        }
    }
    flush_import(&store, id, size, &mut parents, start, &mut data).await
}

async fn flush_import(
    store: &Arc<PackStore>,
    id: ObjectId,
    size: u64,
    parents: &mut Vec<(u64, [u8; 64])>,
    start: u64,
    data: &mut Vec<u8>,
) -> anyhow::Result<()> {
    if parents.is_empty() && data.is_empty() {
        return Ok(());
    }
    let (store, parents, mut bytes) =
        (store.clone(), std::mem::take(parents), std::mem::take(data));
    let bytes = tokio::task::spawn_blocking(move || {
        store.write_bao(id, size, &parents, start, &bytes)?;
        bytes.clear();
        anyhow::Ok(bytes)
    })
    .await
    .context("pack store task panicked")??;
    *data = bytes;
    Ok(())
}

/// Encodes the requested ranges intersected with the verified ones. Disk
/// reads and hashing run on a blocking thread.
async fn export_bao(
    store: Arc<PackStore>,
    hash: Hash,
    ranges: ChunkRanges,
    tx: mpsc::Sender<EncodedItem>,
) {
    let (mut encoded_tx, mut encoded_rx) = tokio::sync::mpsc::channel(32);
    let encoder = tokio::task::spawn_blocking(move || {
        let id = ObjectId::from_bytes(*hash.as_bytes());
        let prepared = store.status(id).and_then(|status| {
            let verified = match status.state {
                ObjectState::Complete => ChunkRanges::all(),
                ObjectState::Partial => verified_chunks(&store, id),
            };
            Ok((store.open_bao(id)?, status.size, verified))
        });
        let ((data, outboard_file), size, verified) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                let error = bao_tree::io::EncodeError::Io(io::Error::other(error.to_string()));
                let _ = encoded_tx.blocking_send(EncodedItem::Error(error));
                return;
            }
        };
        let outboard = PreOrderOutboard {
            root: blake3::Hash::from_bytes(*hash.as_bytes()),
            tree: BaoTree::new(size, IROH_BLOCK_SIZE),
            data: outboard_file,
        };
        let ranges = &ranges & &verified;
        let _ = futures_lite::future::block_on(traverse_ranges_validated(
            data,
            outboard,
            &ranges,
            &mut encoded_tx,
        ));
    });
    while let Some(item) = encoded_rx.recv().await {
        if tx.send(item).await.is_err() {
            break;
        }
    }
    drop(encoded_rx);
    let _ = encoder.await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GROUP_SIZE;
    use crate::{outboard::fetch_outboard, OutboardProtocol, BLOBS_ALPN as ALPN, OUTBOARD_ALPN};
    use futures_lite::StreamExt;
    use iroh::{endpoint::presets, protocol::Router, RelayMode};
    use iroh_blobs::{protocol::ChunkRangesExt, store::mem::MemStore, BlobsProtocol};
    use std::path::Path;

    async fn endpoint() -> anyhow::Result<Endpoint> {
        Ok(Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .clear_relay_transports()
            .clear_address_lookup()
            .bind()
            .await?)
    }

    fn payload(size: usize) -> Vec<u8> {
        (0..size)
            .map(|index| (index as u8).wrapping_mul(31))
            .collect()
    }

    #[derive(Debug, Clone)]
    struct SilentSizeProvider {
        requests: Arc<std::sync::atomic::AtomicUsize>,
        closed: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl ProtocolHandler for SilentSizeProvider {
        async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
            // Hold a request open while QUIC continues to send keepalives.
            let _streams = connection.accept_bi().await.map_err(AcceptError::from)?;
            self.requests
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            connection.closed().await;
            self.closed
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn size_probe_times_out_closes_and_tries_next_provider() -> anyhow::Result<()> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let root = tempfile::tempdir()?;
        let data = payload(2 * GROUP_SIZE as usize + 17);
        let object = ObjectId::from(blake3::hash(&data));
        let requests = Arc::new(AtomicUsize::new(0));
        let closed = Arc::new(AtomicUsize::new(0));
        let silent = Router::builder(endpoint().await?)
            .accept(
                ALPN,
                SilentSizeProvider {
                    requests: requests.clone(),
                    closed: closed.clone(),
                },
            )
            .spawn();
        let controller = ServeController::new(Default::default())?;
        let (_, healthy) = seeder(&root.path().join("seed"), &data, &controller).await?;
        let client = endpoint().await?;
        let store = PackStore::open(root.path().join("client"))?;
        let silent_peer = crate::DirectPeer::new(silent.endpoint().addr());
        let healthy_peer = crate::DirectPeer::new(healthy.endpoint().addr());
        let bound = dodged_ipc::ObjectSize::Bounded(data.len() as u64);
        // Asked together: the silent provider does not hold the answer of
        // the healthy one for its whole probe time.
        let started = std::time::Instant::now();
        let together = [silent_peer.clone(), healthy_peer.clone()];
        let long = Duration::from_secs(8);
        let size = object_size_with_timeout(&client, &store, &together, object, bound, long);
        assert_eq!(timeout(long, size).await??, data.len() as u64);
        assert!(started.elapsed() < Duration::from_secs(4), "not waited for");
        // More silent providers than are asked at once: the next one is
        // asked when a probe times out, and the abandoned probes are closed.
        let before = requests.load(Ordering::SeqCst);
        let silent_first = [
            silent_peer.clone(),
            silent_peer.clone(),
            silent_peer.clone(),
            healthy_peer,
        ];
        assert_eq!(silent_first.len(), crate::wire::ASK_AT_ONCE + 1);
        let peers = [silent_peer];
        let size = timeout(
            Duration::from_secs(10),
            object_size_with_timeout(
                &client,
                &store,
                &silent_first,
                object,
                bound,
                Duration::from_millis(500),
            ),
        )
        .await??;
        assert_eq!(size, data.len() as u64);
        assert_eq!(requests.load(Ordering::SeqCst) - before, 3);
        timeout(Duration::from_secs(2), async {
            while closed.load(Ordering::SeqCst) != requests.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        let error = timeout(
            Duration::from_secs(10),
            object_size_with_timeout(
                &client,
                &store,
                &peers[..1],
                object,
                dodged_ipc::ObjectSize::Bounded(data.len() as u64),
                Duration::from_millis(500),
            ),
        )
        .await?
        .unwrap_err();
        assert!(format!("{error:#}").contains("size probe timed out"));
        assert!(
            store.status(object).is_err(),
            "a size probe allocates no object"
        );
        silent.shutdown().await?;
        healthy.shutdown().await?;
        client.close().await;
        Ok(())
    }

    /// A local size binds a bounded request only when it is verified: after
    /// a request that declared a wrong size and verified nothing, the size
    /// is asked from the providers again; a size with a verified group is
    /// taken as it is, without a provider.
    #[tokio::test]
    async fn an_unverified_local_size_is_probed_again() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let data = payload(2 * GROUP_SIZE as usize + 17);
        let object = ObjectId::from(blake3::hash(&data));
        let controller = ServeController::new(Default::default())?;
        let (_, provider) = seeder(&root.path().join("seed"), &data, &controller).await?;
        let client = endpoint().await?;
        let store = PackStore::open(root.path().join("client"))?.with_free_space_reserve(0);
        let peers = [crate::DirectPeer::new(provider.endpoint().addr())];
        let (size, wrong) = (data.len() as u64, 7 * GROUP_SIZE);
        let bound = dodged_ipc::ObjectSize::Bounded(wrong);

        store.create(object, wrong)?;
        let probed = object_size(&client, &store, &peers, object, bound).await?;
        assert_eq!(probed, size);
        let alone = object_size(&client, &store, &[], object, bound).await;
        assert!(alone.is_err(), "nothing local to trust");
        // `create` with the probed size replaces the unverified object.
        store.create(object, size)?;
        store.write_range(object, 0, &data[..GROUP_SIZE as usize])?;
        let local = object_size(&client, &store, &[], object, bound).await?;
        assert_eq!(local, size);
        provider.shutdown().await?;
        client.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn sealed_pack_gets_a_bao_sidecar_without_copying_data() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = PackStore::open(root.path())?.with_free_space_reserve(0);
        let data = vec![0x42; 64 * 1024 + 17];
        let id = ObjectId::from(blake3::hash(&data));
        store.create(id, data.len() as u64)?;
        store.write_range(id, 0, &data)?;
        let pack = std::fs::metadata(root.path().join(format!("{}.pack", id.hex())))?.len();
        assert_eq!(pack, data.len() as u64);
        let expected = BaoTree::new(data.len() as u64, IROH_BLOCK_SIZE).outboard_size();
        assert_eq!(store.open_bao(id)?.1.metadata()?.len(), expected);
        Ok(())
    }

    /// A complete seeder behind `controller` on `blobs/1` and `outboard/1`.
    async fn seeder(
        root: &Path,
        data: &[u8],
        controller: &crate::ServeController,
    ) -> anyhow::Result<(PackStore, iroh::protocol::Router)> {
        let store = PackStore::open(root)?.with_free_space_reserve(0);
        let id = ObjectId::from(blake3::hash(data));
        store.create(id, data.len() as u64)?;
        store.write_range(id, 0, data)?;
        let blobs = PackBlobStore::new(store.clone());
        let router = Router::builder(endpoint().await?)
            .accept(
                ALPN,
                DirectBlobsProtocol::with_controller(&blobs, controller.clone()),
            )
            .accept(
                OUTBOARD_ALPN,
                OutboardProtocol::new(store.clone(), controller.clone()),
            )
            .spawn();
        Ok((store, router))
    }

    /// R2.7: an `outboard/1` request obeys the pause and the slots of
    /// the serving controller; a free slot serves the whole tree.
    #[tokio::test]
    async fn outboard_request_obeys_pause_and_slots() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let data = payload(5 * 16 * 1024 + 3);
        let id = ObjectId::from(blake3::hash(&data));
        let size = data.len() as u64;
        let controller = crate::ServeController::new(Default::default())?;
        let (_store, router) = seeder(&root.path().join("seed"), &data, &controller).await?;
        let client = endpoint().await?;
        let tree = root.path().join("tree.obao");
        let fetch = || fetch_outboard(&client, router.endpoint().addr(), id, size, &tree);

        controller.set_paused(true).await;
        assert!(format!("{:#}", fetch().await.unwrap_err()).contains("refused"));
        controller.set_paused(false).await;
        let held = controller
            .acquire(client.id(), Some(std::net::Ipv4Addr::LOCALHOST.into()))
            .await?;
        assert!(fetch().await.is_err(), "the peer slot is taken");
        held.finish(0).await;
        let expected = BaoTree::new(size, IROH_BLOCK_SIZE).outboard_size();
        assert_eq!(fetch().await?, expected);
        let stats = controller.stats().await;
        assert_eq!((stats.requests_rejected, stats.active_slots), (2, 0));
        router.shutdown().await?;
        client.close().await;
        Ok(())
    }

    /// R2.8, R2.12: while the token bucket holds one peer's Get, another
    /// peer is admitted and observes at once; the bytes of the aborted Get
    /// are counted.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn throttled_peer_does_not_delay_another() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let data = payload(256 * 1024);
        let hash = Hash::new(&data);
        let controller = crate::ServeController::new(crate::ServeConfig {
            upload_kib_per_second: 4,
            ..Default::default()
        })?;
        let (_store, router) = seeder(&root.path().join("seed"), &data, &controller).await?;
        let slow = endpoint().await?;
        let connection = connect(&slow, router.endpoint().addr(), ALPN).await?;
        let fetching = connection.clone();
        let get = tokio::spawn(async move {
            let store = MemStore::new();
            let _ = store.remote().fetch(fetching, hash).await;
        });
        tokio::time::sleep(Duration::from_millis(500)).await;

        let started = std::time::Instant::now();
        let other = endpoint().await?;
        let observer = connect(&other, router.endpoint().addr(), ALPN).await?;
        let mut observe = MemStore::new()
            .remote()
            .observe(observer, iroh_blobs::protocol::ObserveRequest::new(hash));
        let first = observe.next().await.context("observe ended")??;
        assert_eq!(first.size(), data.len() as u64);
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(700),
            "admission took {elapsed:?}"
        );

        connection.close(0u32.into(), b"abort");
        get.abort();
        let aborted = timeout(Duration::from_secs(10), async {
            loop {
                let stats = controller.stats().await;
                if stats.requests_aborted == 1 {
                    return stats;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        assert!(aborted.bytes_sent > 0, "aborted bytes are counted");
        router.shutdown().await?;
        slow.close().await;
        other.close().await;
        Ok(())
    }

    /// R2.6: an Observe of an unknown hash gets an empty bitfield and ends.
    #[tokio::test]
    async fn observe_of_unknown_hash_is_empty_and_ends() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = PackBlobStore::new(PackStore::open(root.path())?);
        let mut observe = store
            .blobs()
            .observe(Hash::new(b"unknown"))
            .stream()
            .await?;
        let first = observe.next().await.context("no first bitfield")?;
        assert_eq!(first.total_bytes(), 0);
        let end = timeout(Duration::from_secs(2), observe.next()).await?;
        assert!(end.is_none(), "the subscription must end");
        Ok(())
    }

    #[tokio::test]
    async fn remote_fetch_reads_from_packstore_actor() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let pack = PackStore::open(root.path())?.with_free_space_reserve(0);
        let payload = payload(64 * 1024 + 17);
        let id = ObjectId::from(blake3::hash(&payload));
        pack.create(id, payload.len() as u64)?;
        pack.write_range(id, 0, &payload)?;
        let server_store = PackBlobStore::new(pack);
        let controller = crate::ServeController::new(crate::ServeConfig {
            max_slots: 1,
            max_slots_per_peer: 1,
            upload_kib_per_second: 0,
        })?;
        let router = Router::builder(endpoint().await?)
            .accept(
                ALPN,
                DirectBlobsProtocol::with_controller(&server_store, controller.clone()),
            )
            .spawn();
        let client_endpoint = endpoint().await?;
        let client_store = MemStore::new();
        let connection = connect(&client_endpoint, router.endpoint().addr(), ALPN).await?;
        client_store
            .remote()
            .fetch(connection.clone(), Hash::from_bytes(id.0))
            .await?;
        assert!(matches!(
            client_store.blobs().status(Hash::from_bytes(id.0)).await?,
            BlobStatus::Complete { size } if size == payload.len() as u64
        ));
        let stats = controller.stats().await;
        assert_eq!(stats.active_slots, 0);
        assert_eq!(stats.requests_completed, 1);
        assert!(stats.bytes_sent >= payload.len() as u64);
        // Other commands fail with an explicit error.
        let error = server_store
            .add_slice(b"x")
            .await
            .expect_err("import is rejected");
        assert!(format!("{error:#}").contains("not supported"), "{error:#}");
        connection.close(0u32.into(), b"test complete");
        router.shutdown().await?;
        client_endpoint.close().await;
        Ok(())
    }

    /// Partial objects: ImportBao writes verified groups with their parents,
    /// Observe reports them and ExportBao serves only verified ranges.
    #[tokio::test]
    async fn partial_object_imports_observes_and_exports_verified_ranges() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let pack = PackStore::open(root.path())?.with_free_space_reserve(0);
        let size = 3 * GROUP_SIZE + 17;
        let payload = payload(size as usize);
        let hash = Hash::new(&payload);
        let id = ObjectId::from_bytes(*hash.as_bytes());
        let source = MemStore::new();
        source.add_slice(&payload).await?;
        let first = ChunkRanges::bytes(0..GROUP_SIZE);
        let bao = source.export_bao(hash, first.clone()).bao_to_vec().await?;
        pack.create(id, size)?;
        let store = PackBlobStore::new(pack.clone());
        store.import_bao_bytes(hash, first.clone(), bao).await?;
        assert_eq!(pack.status(id)?.verified_bytes, GROUP_SIZE);

        let router = Router::builder(endpoint().await?)
            .accept(ALPN, BlobsProtocol::new(&store, None))
            .spawn();
        let client_endpoint = endpoint().await?;
        let connection = connect(&client_endpoint, router.endpoint().addr(), ALPN).await?;
        let client = MemStore::new();
        let mut observations = client.remote().observe(
            connection.clone(),
            iroh_blobs::protocol::ObserveRequest::new(hash),
        );
        let bitfield = observations
            .next()
            .await
            .context("observe stream ended")??;
        assert_eq!(bitfield.size(), size);
        assert_eq!(bitfield.total_bytes(), GROUP_SIZE);
        client
            .remote()
            .execute_get(
                connection.clone(),
                iroh_blobs::protocol::GetRequest::blob_ranges(hash, first),
            )
            .await?;
        assert!(client
            .remote()
            .execute_get(
                connection.clone(),
                iroh_blobs::protocol::GetRequest::blob_ranges(
                    hash,
                    ChunkRanges::bytes(GROUP_SIZE..2 * GROUP_SIZE),
                ),
            )
            .await
            .is_err());
        // The next verified group is reported to the open subscription.
        let second = ChunkRanges::bytes(GROUP_SIZE..2 * GROUP_SIZE);
        let bao = source.export_bao(hash, second.clone()).bao_to_vec().await?;
        store.import_bao_bytes(hash, second, bao).await?;
        let delta = observations
            .next()
            .await
            .context("observe stream ended")??;
        assert_eq!(delta.total_bytes(), GROUP_SIZE);
        connection.close(0u32.into(), b"test complete");
        router.shutdown().await?;
        client_endpoint.close().await;
        Ok(())
    }
}
