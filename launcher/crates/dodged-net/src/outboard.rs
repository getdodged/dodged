//! `dodged/outboard/1` (protocol §5.1, SHOULD): the bao tree of a sealed
//! object without its data, for updates. An iroh-blobs `Get` always carries
//! the leaves, so an update takes the tree of its new pack here and
//! `import_from_base` fills every group it confirms from pieces of the
//! installed packs.
//! The receiver checks the tree against the root.
//!
//! One bidirectional stream per request:
//! - request: the 32-byte hash of the object, then the stream ends;
//! - answer: `len: u64 LE ‖ the pre-order bao tree, 16 KiB groups`, where
//!   `len` is the object size and the tree length follows from it;
//! - or a reset of the stream with [`RESET_NO_OBJECT`] or [`RESET_BUSY`].
//!
//! Without the tree a client downloads the object whole.

use std::{io, path::Path};

use anyhow::{ensure, Context};
use bao_tree::BaoTree;
use dodged_ipc::BasePiece;
use iroh::{
    endpoint::{Connection, ReadError, ReadExactError},
    protocol::{AcceptError, ProtocolHandler},
    Endpoint, EndpointAddr,
};
use iroh_blobs::store::IROH_BLOCK_SIZE;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::{timeout, timeout_at, Duration},
};

use crate::{
    connect, direct_ip,
    serve::{Served, CLOSE_SLOW_REQUEST, MAX_REQUEST_DURATION, SLOW_WINDOW},
    ObjectId, ObjectState, PackStore, ServeController, CONNECT_TIMEOUT, OUTBOARD_ALPN,
};

/// Reset code: the node has no complete object with this hash.
pub const RESET_NO_OBJECT: u32 = 1;
/// Reset code: sharing is paused or every upload slot is taken.
pub const RESET_BUSY: u32 = 2;

/// A request or a bao tree transfer fails after this long without bytes.
const OUTBOARD_PROGRESS_TIMEOUT: Duration = Duration::from_secs(15);
/// The bao tree is sent and throttled in pieces of this size.
const OUTBOARD_CHUNK_BYTES: usize = 64 * 1024;
/// The peers have this long together to give the tree of an update
/// ([`import_from_base`]). A tree is 1/256 of its pack, so two minutes carry
/// the tree of a 16 GiB pack at 0.5 MiB/s; peers slower than that save the
/// download less than they hold its permit, and it goes on without the tree.
const IMPORT_TREE_DEADLINE: Duration = Duration::from_secs(2 * 60);
/// Close code of a connection whose request was not a 32-byte hash.
const CLOSE_BAD_REQUEST: u32 = 0x102;

/// Length of the tree that follows `len` for an object of `size` bytes.
fn tree_bytes(size: u64) -> u64 {
    BaoTree::new(size, IROH_BLOCK_SIZE).outboard_size()
}

/// Serves `outboard/1` under the slots, pause and upload limit of a
/// [`ServeController`].
#[derive(Clone)]
pub struct OutboardProtocol {
    store: PackStore,
    controller: ServeController,
    /// [`OUTBOARD_PROGRESS_TIMEOUT`]; shorter in tests.
    progress_timeout: Duration,
    /// [`SLOW_WINDOW`] of the slot rule; shorter in tests.
    slow_window: Duration,
}

impl std::fmt::Debug for OutboardProtocol {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("OutboardProtocol")
    }
}

impl OutboardProtocol {
    /// A node passes the controller it shares with the blobs provider.
    pub fn new(store: PackStore, controller: ServeController) -> Self {
        Self {
            store,
            controller,
            progress_timeout: OUTBOARD_PROGRESS_TIMEOUT,
            slow_window: SLOW_WINDOW,
        }
    }

    async fn serve(&self, connection: &Connection) -> anyhow::Result<()> {
        let Ok(stream) = timeout(self.progress_timeout, connection.accept_bi()).await else {
            connection.close(CLOSE_BAD_REQUEST.into(), b"no outboard request in time");
            anyhow::bail!("no outboard request in time");
        };
        let (mut send, mut recv) = stream?;
        let request = timeout(self.progress_timeout, recv.read_to_end(32)).await;
        let Some(hash) = request
            .ok()
            .and_then(|read| read.ok())
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
        else {
            connection.close(
                CLOSE_BAD_REQUEST.into(),
                b"outboard request is a 32-byte hash",
            );
            anyhow::bail!("outboard request is not a 32-byte hash");
        };
        let id = ObjectId::from_bytes(hash);
        let refuse = |mut send: iroh::endpoint::SendStream, code: u32| async move {
            let _ = send.reset(code.into());
            // The reset reaches the client before the connection ends.
            let _ = timeout(CONNECT_TIMEOUT, connection.closed()).await;
        };
        let size = match self.store.status(id) {
            Ok(status) if status.state == ObjectState::Complete => status.size,
            _ => {
                refuse(send, RESET_NO_OBJECT).await;
                anyhow::bail!("object {id} is not complete");
            }
        };
        // The slot is keyed by the IP of the direct path now, as for a `Get`.
        let ip = direct_ip(connection);
        let permit = match self.controller.acquire(connection.remote_id(), ip).await {
            Ok(permit) => permit,
            Err(error) => {
                refuse(send, RESET_BUSY).await;
                anyhow::bail!("{error}");
            }
        };
        let store = self.store.clone();
        let tree =
            tokio::task::spawn_blocking(move || store.open_bao(id).map(|(_, tree)| tree)).await??;
        ensure!(
            tree.metadata()?.len() == tree_bytes(size),
            "bao tree of {id} has a wrong length"
        );
        // Like a `Get` (policy §5), the answer keeps its slot only while it
        // moves: every write within the progress timeout, and the slot rule
        // of `Served` (rate and duration) after each piece. The wait for our
        // own upload limit is not a stalled write.
        let progress_timeout = self.progress_timeout;
        let mut served = Served::with_window(std::time::Instant::now(), self.slow_window);
        let answer = async {
            timeout(progress_timeout, send.write_all(&size.to_le_bytes()))
                .await
                .context("bao tree write stalled")??;
            let mut tree = tokio::fs::File::from_std(tree);
            let mut buffer = vec![0u8; OUTBOARD_CHUNK_BYTES];
            loop {
                let read = tree.read(&mut buffer).await?;
                if read == 0 {
                    break;
                }
                permit.throttle(read as u64).await;
                timeout(progress_timeout, send.write_all(&buffer[..read]))
                    .await
                    .context("bao tree write stalled")??;
                served.sent += read as u64;
                ensure!(
                    !self.controller.loses_slot(&mut served).await,
                    "bao tree answer too slow"
                );
            }
            send.finish()?;
            anyhow::Ok(())
        };
        let sent = timeout(MAX_REQUEST_DURATION, answer)
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("bao tree answer took too long")));
        if let Err(error) = sent {
            // The connection is closed; the dropped permit frees the slot.
            connection.close(CLOSE_SLOW_REQUEST.into(), b"upload slot: request too slow");
            return Err(error);
        }
        permit.finish(8 + tree_bytes(size)).await;
        let _ = timeout(CONNECT_TIMEOUT, connection.closed()).await;
        Ok(())
    }
}

impl ProtocolHandler for OutboardProtocol {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        self.serve(&connection)
            .await
            .map_err(|error| AcceptError::from(io::Error::other(error.to_string())))
    }
}

/// Why the provider reset the answer stream, for the error message.
fn reset_reason(error: &ReadError) -> Option<&'static str> {
    match error {
        ReadError::Reset(code) if code.into_inner() == u64::from(RESET_NO_OBJECT) => {
            Some("the provider has no such object")
        }
        ReadError::Reset(code) if code.into_inner() == u64::from(RESET_BUSY) => {
            Some("the provider is busy")
        }
        _ => None,
    }
}

fn read_error(error: ReadError) -> anyhow::Error {
    match reset_reason(&error) {
        Some(reason) => anyhow::anyhow!("bao tree refused: {reason}"),
        None => error.into(),
    }
}

/// Fetches the bao tree of `object` (§5.1) into `dest` and returns its size.
/// The bytes are not trusted here: `PackStore::import_partial` checks them.
pub async fn fetch_outboard(
    endpoint: &Endpoint,
    addr: EndpointAddr,
    object: ObjectId,
    size: u64,
    dest: &Path,
) -> anyhow::Result<u64> {
    let connection = connect(endpoint, addr, OUTBOARD_ALPN).await?;
    let transfer = async {
        let (mut send, mut recv) = connection.open_bi().await?;
        send.write_all(&object.0).await?;
        send.finish()?;
        let mut len = [0u8; 8];
        timeout(OUTBOARD_PROGRESS_TIMEOUT, recv.read_exact(&mut len))
            .await
            .context("outboard answer timed out")?
            .map_err(|error| match error {
                ReadExactError::ReadError(error) => read_error(error),
                error => error.into(),
            })?;
        ensure!(
            u64::from_le_bytes(len) == size,
            "bao tree is for an object of another size"
        );
        let expected = tree_bytes(size);
        let mut file = tokio::fs::File::create(dest).await?;
        let (mut buffer, mut received) = (vec![0u8; OUTBOARD_CHUNK_BYTES], 0u64);
        while let Some(read) = timeout(OUTBOARD_PROGRESS_TIMEOUT, recv.read(&mut buffer))
            .await
            .context("bao tree transfer stalled")?
            .map_err(read_error)?
        {
            received += read as u64;
            ensure!(
                received <= expected,
                "bao tree is longer than the object needs"
            );
            file.write_all(&buffer[..read]).await?;
        }
        ensure!(received == expected, "bao tree ended early");
        file.flush().await?;
        anyhow::Ok(received)
    };
    // One read may not stall and the whole answer has its term as well (the
    // same as the serving side gives it): a peer that trickles bytes does
    // not hold the download.
    let result = timeout(MAX_REQUEST_DURATION, transfer)
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("bao tree transfer took too long")));
    if result.is_err() {
        let _ = tokio::fs::remove_file(dest).await;
    }
    connection.close(0u32.into(), b"outboard done");
    result
}

/// `import_partial` before a download: the bao tree of `object` comes from
/// the first peer that serves it, and `base` (pieces of installed packs)
/// provides every group the tree confirms. Returns the bytes of the tree
/// received; an object with verified groups is left as is.
/// The step is optional and has one deadline for all its peers
/// ([`IMPORT_TREE_DEADLINE`]): without a tree by then it fails, and the
/// download fetches the whole object.
pub async fn import_from_base(
    endpoint: &Endpoint,
    store: &PackStore,
    peers: &[crate::DirectPeer],
    object: ObjectId,
    size: u64,
    base: &[BasePiece],
) -> anyhow::Result<u64> {
    import_from_base_within(
        endpoint,
        store,
        peers,
        object,
        size,
        base,
        IMPORT_TREE_DEADLINE,
    )
    .await
}

struct TempTreesGuard<'a> {
    root: &'a Path,
    object: ObjectId,
    serial: u64,
    count: usize,
}

impl Drop for TempTreesGuard<'_> {
    fn drop(&mut self) {
        for place in 0..self.count {
            let name = format!("{}.{}.{place}.obao.in", self.object.hex(), self.serial);
            let _ = std::fs::remove_file(self.root.join(name));
        }
    }
}

async fn import_from_base_within(
    endpoint: &Endpoint,
    store: &PackStore,
    peers: &[crate::DirectPeer],
    object: ObjectId,
    size: u64,
    base: &[BasePiece],
    deadline: Duration,
) -> anyhow::Result<u64> {
    if store
        .status(object)
        .is_ok_and(|status| status.verified_bytes > 0)
    {
        return Ok(0);
    }
    // Without an installed or complete cached base source the tree is not worth asking for.
    let installed = |piece: &BasePiece| store.has_base_source(ObjectId(piece.pack));
    ensure!(base.iter().any(installed), "no previous pack is available");
    // One temporary tree per call and peer: two downloads of one object, and
    // two peers asked at once, never share it; `PackStore::open` removes one
    // a kill left behind.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temp_root = store.root_for(object);
    let _cleanup = TempTreesGuard {
        root: &temp_root,
        object,
        serial,
        count: peers.len(),
    };
    let tree = |place: usize| {
        let name = format!("{}.{serial}.{place}.obao.in", object.hex());
        temp_root.join(name)
    };
    // A peer whose tree did not pass `import_partial` is not asked again.
    // The deadline runs over the peers' answers only: the local import of a
    // tree that came is not cut short.
    let deadline = tokio::time::Instant::now() + deadline;
    let mut left = peers.iter().cloned().enumerate().collect::<Vec<_>>();
    let mut last_error = None;
    loop {
        let asked = left
            .iter()
            .map(|(_, peer)| peer.clone())
            .collect::<Vec<_>>();
        let places = left.iter().map(|(place, _)| *place).collect::<Vec<_>>();
        let fetch = |at: usize, peer: crate::DirectPeer| {
            let (endpoint, dest) = (endpoint.clone(), tree(places[at]));
            async move { fetch_outboard(&endpoint, peer.addr, object, size, &dest).await }
        };
        let fetched = match timeout_at(deadline, crate::wire::first_ok(&asked, fetch)).await {
            Ok(fetched) => fetched,
            Err(_) => break Err(anyhow::anyhow!("no bao tree from the peers in time")),
        };
        let (at, received) = match fetched {
            Ok(fetched) => fetched,
            Err(error) => break Err(last_error.unwrap_or(error)),
        };
        let (store, pieces, fetched) = (store.clone(), base.to_vec(), tree(places[at]));
        let res = tokio::task::spawn_blocking(move || {
            let out = store.import_partial(object, size, &pieces, &fetched);
            let _ = std::fs::remove_file(&fetched);
            out
        })
        .await?;
        match res {
            Ok(_) => break Ok(received),
            Err(error) => {
                last_error = Some(error);
                left.remove(at);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::tests::{hex, network_vectors, raw_exchange, test_endpoint, Answer};
    use iroh::protocol::Router;

    /// Byte `i` of a vector object is `i mod 251`.
    fn object_bytes(size: u64) -> Vec<u8> {
        (0..size).map(|index| (index % 251) as u8).collect()
    }

    /// A client that asks for a tree and never reads it does not hold the
    /// upload slot: once a write stalls for the progress timeout the provider
    /// closes the connection and the slot is free again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn client_that_never_reads_loses_its_slot() -> anyhow::Result<()> {
        use iroh::endpoint::{presets, ConnectionError, QuicTransportConfig};
        let root = tempfile::tempdir()?;
        let store = PackStore::open(root.path())?.with_free_space_reserve(0);
        // A tree of 8 KiB against a client stream window of 1 KiB.
        let bytes = object_bytes(2 * 1024 * 1024);
        let object = ObjectId::from(blake3::hash(&bytes));
        store.create(object, bytes.len() as u64)?;
        store.write_range(object, 0, &bytes)?;
        assert!(tree_bytes(bytes.len() as u64) > 4 * 1024);
        let controller = ServeController::new(Default::default())?;
        let protocol = OutboardProtocol {
            progress_timeout: Duration::from_millis(500),
            ..OutboardProtocol::new(store, controller.clone())
        };
        let router = Router::builder(test_endpoint().await?)
            .accept(OUTBOARD_ALPN, protocol)
            .spawn();
        let window = QuicTransportConfig::builder()
            .stream_receive_window(1024u32.into())
            .build();
        let client = Endpoint::builder(presets::Minimal)
            .relay_mode(iroh::RelayMode::Disabled)
            .clear_relay_transports()
            .clear_address_lookup()
            .transport_config(window)
            .bind()
            .await?;
        let connection = connect(&client, router.endpoint().addr(), OUTBOARD_ALPN).await?;
        let (mut send, _unread) = connection.open_bi().await?;
        send.write_all(&object.0).await?;
        send.finish()?;
        let closed = timeout(Duration::from_secs(10), connection.closed())
            .await
            .context("the provider kept serving a client that does not read")?;
        assert!(
            matches!(&closed, ConnectionError::ApplicationClosed(close)
                if close.error_code == CLOSE_SLOW_REQUEST.into()),
            "{closed:?}"
        );
        let released = async {
            loop {
                let stats = controller.stats().await;
                if (stats.active_slots, stats.requests_aborted) == (0, 1) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(Duration::from_secs(5), released)
            .await
            .context("the slot was not released")?;
        client.close().await;
        router.shutdown().await?;
        Ok(())
    }

    /// A client that reads the tree, but slower than the slot rule (policy
    /// §5) asks, loses its slot like a slow `Get`, although every write moves
    /// within the progress timeout.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn slow_reader_loses_its_slot() -> anyhow::Result<()> {
        use iroh::endpoint::{presets, ConnectionError, QuicTransportConfig};
        let root = tempfile::tempdir()?;
        let store = PackStore::open(root.path())?.with_free_space_reserve(0);
        // A tree of two pieces, read at about 20 KiB/s.
        let bytes = object_bytes(32 * 1024 * 1024);
        let object = ObjectId::from(blake3::hash(&bytes));
        store.create(object, bytes.len() as u64)?;
        store.write_range(object, 0, &bytes)?;
        assert!(tree_bytes(bytes.len() as u64) > OUTBOARD_CHUNK_BYTES as u64);
        let controller = ServeController::new(Default::default())?;
        let protocol = OutboardProtocol {
            progress_timeout: Duration::from_secs(10),
            slow_window: Duration::from_secs(2),
            ..OutboardProtocol::new(store, controller.clone())
        };
        let router = Router::builder(test_endpoint().await?)
            .accept(OUTBOARD_ALPN, protocol)
            .spawn();
        let window = QuicTransportConfig::builder()
            .stream_receive_window(1024u32.into())
            .build();
        let client = Endpoint::builder(presets::Minimal)
            .relay_mode(iroh::RelayMode::Disabled)
            .clear_relay_transports()
            .clear_address_lookup()
            .transport_config(window)
            .bind()
            .await?;
        let connection = connect(&client, router.endpoint().addr(), OUTBOARD_ALPN).await?;
        let (mut send, mut recv) = connection.open_bi().await?;
        send.write_all(&object.0).await?;
        send.finish()?;
        let trickle = async {
            let mut buffer = [0u8; 1024];
            while let Ok(Some(_)) = recv.read(&mut buffer).await {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(Duration::from_secs(20), trickle)
            .await
            .context("the provider kept serving a slow client")?;
        let closed = connection.closed().await;
        assert!(
            matches!(&closed, ConnectionError::ApplicationClosed(close)
                if close.error_code == CLOSE_SLOW_REQUEST.into()),
            "{closed:?}"
        );
        let released = async {
            loop {
                let stats = controller.stats().await;
                if (stats.active_slots, stats.requests_aborted) == (0, 1) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(Duration::from_secs(5), released)
            .await
            .context("the slot was not released")?;
        client.close().await;
        router.shutdown().await?;
        Ok(())
    }

    /// An `outboard/1` provider that takes a request and never answers it.
    #[derive(Debug, Clone)]
    struct SilentTree;

    impl ProtocolHandler for SilentTree {
        async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
            let _stream = connection.accept_bi().await.map_err(AcceptError::from)?;
            connection.closed().await;
            Ok(())
        }
    }

    /// The tree of an update has one deadline for all its peers: more silent
    /// peers than are asked at once do not hold the download for a progress
    /// timeout each. The step fails, leaves no temporary tree and registers
    /// nothing, so the download fetches the whole object.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn silent_peers_hold_the_tree_step_for_one_deadline() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let library = root.path().join("library");
        std::fs::create_dir_all(&library)?;
        let base = ObjectId::from(blake3::hash(b"previous pack"));
        std::fs::write(crate::sealed_object_path(&library, base), b"previous pack")?;
        let cache = root.path().join("cache");
        let store = PackStore::open_with_library(&cache, Some(library))?.with_free_space_reserve(0);
        let silent = Router::builder(test_endpoint().await?)
            .accept(OUTBOARD_ALPN, SilentTree)
            .spawn();
        let client = test_endpoint().await?;
        let peer = crate::DirectPeer::new(silent.endpoint().addr());
        let peers = vec![peer; crate::wire::ASK_AT_ONCE + 2];
        let object = ObjectId::from(blake3::hash(b"new pack"));
        let (size, deadline) = (64 * 1024, Duration::from_millis(500));
        let started = std::time::Instant::now();
        let base = [BasePiece::head(base.0, 13)];
        let step = import_from_base_within(&client, &store, &peers, object, size, &base, deadline);
        let error = timeout(Duration::from_secs(10), step).await?.unwrap_err();
        assert!(error.to_string().contains("in time"), "{error:#}");
        assert!(started.elapsed() < OUTBOARD_PROGRESS_TIMEOUT);
        assert!(store.status(object).is_err());
        assert_eq!(std::fs::read_dir(&cache)?.count(), 0, "no temporary tree");
        client.close().await;
        silent.shutdown().await?;
        Ok(())
    }

    /// `spec/vectors/net/outboard.json`: the exact bytes a client sends and
    /// the provider answers, over a real `outboard/1` connection, for objects
    /// of one group, the group boundary and several groups; and the resets
    /// for an unknown or incomplete object and for paused sharing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn outboard_wire_matches_the_shared_vectors() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = PackStore::open(root.path())?.with_free_space_reserve(0);
        let controller = ServeController::new(Default::default())?;
        let router = Router::builder(test_endpoint().await?)
            .accept(
                OUTBOARD_ALPN,
                OutboardProtocol::new(store.clone(), controller.clone()),
            )
            .spawn();
        let client = test_endpoint().await?;
        let addr = router.endpoint().addr();
        let mut cases = Vec::new();
        for size in [
            1u64,
            16 * 1024,
            16 * 1024 + 1,
            3 * 16 * 1024 + 17,
            1024 * 1024 + 7,
        ] {
            let bytes = object_bytes(size);
            let object = ObjectId::from(blake3::hash(&bytes));
            store.create(object, size)?;
            store.write_range(object, 0, &bytes)?;
            let answer = raw_exchange(&client, addr.clone(), OUTBOARD_ALPN, &object.0).await?;
            let Answer::Bytes(response) = answer else {
                panic!("size {size}: {answer:?}");
            };
            // The answer is what `fetch_outboard` accepts.
            let tree = root.path().join("tree.obao");
            let fetched = fetch_outboard(&client, addr.clone(), object, size, &tree).await?;
            assert_eq!(response.len() as u64, 8 + fetched);
            assert_eq!(&response[8..], std::fs::read(&tree)?.as_slice());
            cases.push(serde_json::json!({
                "size": size,
                "blake3": hex(&object.0),
                "request": hex(&object.0),
                "response": hex(&response),
            }));
        }
        let partial_bytes = object_bytes(2 * 16 * 1024);
        let partial = ObjectId::from(blake3::hash(&partial_bytes));
        store.create(partial, partial_bytes.len() as u64)?;
        let unknown = [0x55u8; 32];
        let mut refused = Vec::new();
        for (case, hash, paused) in [
            ("unknown object", unknown, false),
            ("incomplete object", partial.0, false),
            (
                "sharing paused",
                ObjectId::from(blake3::hash(&object_bytes(1))).0,
                true,
            ),
        ] {
            controller.set_paused(paused).await;
            let answer = raw_exchange(&client, addr.clone(), OUTBOARD_ALPN, &hash).await?;
            let Answer::Reset(code) = answer else {
                panic!("{case}: {answer:?}");
            };
            refused.push(serde_json::json!({ "case": case, "request": hex(&hash), "reset": code }));
        }
        controller.set_paused(false).await;
        let vectors = serde_json::json!({
            "alpn": "dodged/outboard/1",
            "spec": "docs/open-protocol-v1.md §5.1",
            "stream": "one bidirectional stream: the client sends the request and finishes; the provider answers and finishes, or resets the stream",
            "request": "the 32-byte BLAKE3 hash of the object",
            "response": "len: u64 LE (the object size) ‖ the bao tree in pre-order, chunk groups of 16 KiB, as iroh-blobs 0.104 stores it",
            "resetCodes": { "1": "no object", "2": "busy" },
            "data": "byte i of an object is i mod 251",
            "cases": cases,
            "refused": refused,
        });
        network_vectors("outboard.json", vectors);

        // A request that is not a 32-byte hash closes the connection.
        let answer = raw_exchange(&client, addr.clone(), OUTBOARD_ALPN, &[1; 31]).await?;
        assert!(matches!(answer, Answer::Closed), "{answer:?}");
        // The previous ALPN of the tree is refused.
        assert!(client.connect(addr, b"dodged/swarm-ctl/1").await.is_err());
        client.close().await;
        router.shutdown().await?;
        Ok(())
    }
}
