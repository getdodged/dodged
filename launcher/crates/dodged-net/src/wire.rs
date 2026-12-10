//! The wire of the public node (protocol §5.1): its two data ALPNs and the
//! connection they share. Its other two ALPNs are the directory of seeders,
//! [`crate::peers`], and the change offers, [`crate::changes`].
//!
//! - `dodged/blobs/1` is a subset of the iroh-blobs 0.104 wire: a `Get` of
//!   ranges of one object and `Observe`. The provider refuses `GetMany`,
//!   `Push`, a `Get` of a hash sequence and the unused request types, and
//!   serves only objects it has (`PackBlobStore`).
//! - `dodged/outboard/1` is the bao tree of an object ([`crate::outboard`]).
//!
//! A connection of either ALPN is an ordinary iroh connection: the direct
//! path first, a relay of the configured list when hole punching fails.
//! [`direct_ip`] tells which one carries the data now; the upload slots and
//! the request window of a download depend on it.

use std::net::IpAddr;

use anyhow::Context;
use iroh::{endpoint::Connection, Endpoint, EndpointAddr, TransportAddr};
use iroh_blobs::{
    protocol::GetRequest,
    provider::events::{EventMask, RequestMode},
};
use tokio::time::{timeout, Duration};

/// ALPN of the data protocol (§5.1).
pub const BLOBS_ALPN: &[u8] = b"dodged/blobs/1";
/// ALPN of the bao tree of an object (§5.1, SHOULD).
pub const OUTBOARD_ALPN: &[u8] = b"dodged/outboard/1";

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Providers asked the same question at once ([`first_ok`]).
pub(crate) const ASK_AT_ONCE: usize = 3;

/// Asks each of `peers` the same question, [`ASK_AT_ONCE`] at a time in
/// their order, and returns the first good answer with the place of its
/// peer; the others are stopped before it returns. A silent or slow provider
/// holds nothing back while another one answers. Without a good answer —
/// the last error.
pub(crate) async fn first_ok<T, F>(
    peers: &[crate::DirectPeer],
    ask: impl Fn(usize, crate::DirectPeer) -> F,
) -> anyhow::Result<(usize, T)>
where
    T: Send + 'static,
    F: std::future::Future<Output = anyhow::Result<T>> + Send + 'static,
{
    let mut waiting = peers.iter().cloned().enumerate();
    let mut asks = tokio::task::JoinSet::new();
    let mut last_error = None;
    loop {
        while asks.len() < ASK_AT_ONCE {
            let Some((place, peer)) = waiting.next() else {
                break;
            };
            let asked = ask(place, peer);
            asks.spawn(async move { (place, asked.await) });
        }
        match asks.join_next().await {
            None => {
                return Err(last_error.unwrap_or_else(|| anyhow::anyhow!("no peer to ask")));
            }
            Some(Ok((place, Ok(answer)))) => {
                // The files and connections of the others are let go first.
                asks.shutdown().await;
                return Ok((place, answer));
            }
            Some(Ok((_, Err(error)))) => last_error = Some(error),
            Some(Err(error)) => last_error = Some(error.into()),
        }
    }
}

/// Provider events of `blobs/1`: `Get` and `Observe` are intercepted by the
/// serve controller; `GetMany` and `Push` are refused by iroh-blobs itself
/// (a stream reset with `ERR_PERMISSION`).
pub(crate) const BLOBS_EVENTS: EventMask = EventMask {
    get_many: RequestMode::Disabled,
    push: RequestMode::Disabled,
    ..EventMask::ALL_READONLY
};

/// Whether a `Get` belongs to `blobs/1`: ranges of the requested object
/// only. Ranges of children would make the provider read the object as a
/// hash sequence.
pub(crate) fn is_blobs_get(request: &GetRequest) -> bool {
    request.ranges.is_blob()
}

/// IP and smoothed RTT of the selected path when it is direct: every selected
/// path must be a direct IP path, never a relay ("одно правило — одно место").
fn direct_path(connection: &Connection) -> Option<(IpAddr, Option<Duration>)> {
    let paths = connection.paths();
    let mut best: Option<(IpAddr, Option<Duration>)> = None;
    for path in paths.iter().filter(|path| path.is_selected()) {
        let TransportAddr::Ip(addr) = path.remote_addr() else {
            return None;
        };
        let rtt = connection.rtt(path.id());
        best = match best {
            Some((prev_ip, Some(prev_rtt))) if rtt.is_none_or(|r| r >= prev_rtt) => {
                Some((prev_ip, Some(prev_rtt)))
            }
            _ => Some((addr.ip(), rtt)),
        };
    }
    best
}

/// IP of the selected path when it is direct: an IP path, not a relay.
/// The path of a connection can change while it lives.
pub fn direct_ip(connection: &Connection) -> Option<IpAddr> {
    direct_path(connection).map(|(ip, _)| ip)
}

/// Smoothed RTT of the selected direct path, if direct and known.
pub(crate) fn direct_rtt(connection: &Connection) -> Option<Duration> {
    direct_path(connection).and_then(|(_, rtt)| rtt)
}

/// A connection for `alpn` within [`CONNECT_TIMEOUT`].
pub(crate) async fn connect(
    endpoint: &Endpoint,
    addr: EndpointAddr,
    alpn: &[u8],
) -> anyhow::Result<Connection> {
    Ok(timeout(CONNECT_TIMEOUT, endpoint.connect(addr, alpn))
        .await
        .context("connection timed out")??)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{DirectBlobsProtocol, ObjectId, PackBlobStore, PackStore, ServeController};
    use iroh::{endpoint::presets, protocol::Router, RelayMap, RelayMode};
    use iroh_blobs::protocol::{
        ChunkRanges, ChunkRangesExt, ChunkRangesSeq, GetManyRequest, ObserveRequest, PushRequest,
        Request,
    };

    /// B16: providers are asked [`ASK_AT_ONCE`] at a time in their order; the
    /// first good answer ends the asking, a silent one holds nothing back and
    /// is stopped; with no good answer the last error comes back.
    #[tokio::test]
    async fn first_ok_takes_the_first_good_answer() -> anyhow::Result<()> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        let key = |seed: u8| iroh::SecretKey::from_bytes(&[seed; 32]).public();
        let peers = (1..=5)
            .map(|seed| crate::DirectPeer::new(EndpointAddr::new(key(seed))))
            .collect::<Vec<_>>();
        // The first never answers, the second fails, the third answers.
        let (asked, running) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let ask = |place: usize, _| {
            let (asked, running) = (asked.clone(), running.clone());
            async move {
                asked.fetch_add(1, Ordering::SeqCst);
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                assert!(now <= ASK_AT_ONCE, "more than {ASK_AT_ONCE} asked at once");
                let answer = match place {
                    0 => std::future::pending().await,
                    1 => Err(anyhow::anyhow!("refused")),
                    place => Ok(place * 10),
                };
                running.fetch_sub(1, Ordering::SeqCst);
                answer
            }
        };
        let answer = timeout(Duration::from_secs(5), first_ok(&peers, ask)).await??;
        assert_eq!(answer, (2, 20));
        assert!(asked.load(Ordering::SeqCst) <= 4, "the rest were not asked");

        let failing = |place: usize, _| async move { anyhow::bail!("peer {place} failed") };
        let error = first_ok::<(), _>(&peers, failing).await.unwrap_err();
        assert!(error.to_string().starts_with("peer "), "{error}");
        let nobody = first_ok::<(), _>(&[], failing).await.unwrap_err();
        assert_eq!(nobody.to_string(), "no peer to ask");
        Ok(())
    }

    pub(crate) fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    pub(crate) async fn test_endpoint() -> anyhow::Result<Endpoint> {
        Ok(Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .clear_relay_transports()
            .clear_address_lookup()
            .bind()
            .await?)
    }

    /// An endpoint on the local test relay of `relays`
    /// (`iroh::test_utils::run_relay_server`), whose self-signed certificate
    /// it does not check. Without `direct` it has no IP transport: its
    /// connections go through the relay and never get a direct path.
    pub(crate) async fn relay_endpoint(
        relays: &RelayMap,
        direct: bool,
    ) -> anyhow::Result<Endpoint> {
        let mut builder = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Custom(relays.clone()))
            .ca_tls_config(iroh::tls::CaTlsConfig::insecure_skip_verify())
            .clear_address_lookup();
        if !direct {
            builder = builder.clear_ip_transports();
        }
        let endpoint = builder.bind().await?;
        timeout(Duration::from_secs(20), endpoint.online())
            .await
            .context("the test relay was not reached")?;
        Ok(endpoint)
    }

    /// Compares `vectors` with `spec/vectors/net/<name>` by value; with
    /// `DODGED_WRITE_VECTORS=1` writes the file first.
    pub(crate) fn network_vectors(name: &str, vectors: serde_json::Value) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../spec/vectors/net")
            .join(name);
        if std::env::var_os("DODGED_WRITE_VECTORS").is_some() {
            let text = serde_json::to_string_pretty(&vectors).unwrap() + "\n";
            std::fs::write(&path, text).unwrap();
        }
        let file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            file, vectors,
            "{name}: regenerate with DODGED_WRITE_VECTORS=1"
        );
    }

    /// What one request stream got back.
    #[derive(Debug, PartialEq)]
    pub(crate) enum Answer {
        /// The stream finished after these bytes (none: a refusal without data).
        Bytes(Vec<u8>),
        /// The provider reset the stream with this code.
        Reset(u64),
        /// The provider closed the connection.
        Closed,
    }

    fn answer(read: Result<Vec<u8>, iroh::endpoint::ReadToEndError>) -> Answer {
        use iroh::endpoint::{ReadError, ReadToEndError};
        match read {
            Ok(bytes) => Answer::Bytes(bytes),
            Err(ReadToEndError::Read(ReadError::Reset(code))) => Answer::Reset(code.into_inner()),
            Err(_) => Answer::Closed,
        }
    }

    /// Sends `request` on one stream of a new connection and reads the
    /// whole answer.
    pub(crate) async fn raw_exchange(
        client: &Endpoint,
        addr: EndpointAddr,
        alpn: &[u8],
        request: &[u8],
    ) -> anyhow::Result<Answer> {
        let connection = connect(client, addr, alpn).await?;
        let (mut send, mut recv) = connection.open_bi().await?;
        send.write_all(request).await?;
        send.finish()?;
        let read = timeout(Duration::from_secs(10), recv.read_to_end(1 << 20)).await?;
        connection.close(0u32.into(), b"vector done");
        Ok(answer(read))
    }

    /// An `Observe` stream: its first item (`varint length ‖ postcard`) and
    /// what follows within half a second (`None`: the subscription is open),
    /// or the reset that ended it. A reset can discard an item sent before
    /// it, so an item followed by a reset is reported as the reset.
    async fn raw_observe(
        client: &Endpoint,
        addr: EndpointAddr,
        request: &[u8],
    ) -> anyhow::Result<Result<(Vec<u8>, Option<Answer>), Answer>> {
        use iroh::endpoint::{ReadError, ReadExactError};
        let connection = connect(client, addr, BLOBS_ALPN).await?;
        let (mut send, mut recv) = connection.open_bi().await?;
        send.write_all(request).await?;
        send.finish()?;
        let mut first = vec![0u8; 1];
        let mut item = Vec::new();
        let read = async {
            recv.read_exact(&mut first).await?;
            item.resize(usize::from(first[0] & 0x7f), 0);
            recv.read_exact(&mut item).await
        };
        let result = match read.await {
            Err(ReadExactError::ReadError(ReadError::Reset(code))) => {
                Err(Answer::Reset(code.into_inner()))
            }
            Err(error) => return Err(error.into()),
            Ok(()) => {
                anyhow::ensure!(first[0] < 0x80, "a one-byte length");
                first.extend(item);
                let rest = timeout(Duration::from_millis(500), recv.read_to_end(1 << 20))
                    .await
                    .ok()
                    .map(answer);
                match rest {
                    Some(reset @ Answer::Reset(_)) => Err(reset),
                    rest => Ok((first, rest)),
                }
            }
        };
        connection.close(0u32.into(), b"vector done");
        Ok(result)
    }

    /// `spec/vectors/net/blobs-wire.json`: the bytes of `blobs/1` requests and
    /// of the provider's answers over a real connection: a `Get` of ranges and
    /// of a whole object, `Observe` of an object and of an unknown hash, and
    /// the refusals (a hash sequence, `GetMany`, `Push`, an unused request
    /// type, an object the node does not have).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn blobs_wire_matches_the_shared_vectors() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = PackStore::open(root.path())?.with_free_space_reserve(0);
        let mut objects = Vec::new();
        for size in [3 * 16 * 1024 + 17u64, 1000] {
            let bytes = (0..size)
                .map(|index| (index % 251) as u8)
                .collect::<Vec<_>>();
            let object = ObjectId::from(blake3::hash(&bytes));
            store.create(object, size)?;
            store.write_range(object, 0, &bytes)?;
            objects.push((iroh_blobs::Hash::from_bytes(object.0), size));
        }
        let [(large, large_size), (small, small_size)] = objects[..] else {
            unreachable!()
        };
        let controller = ServeController::new(Default::default())?;
        let blobs = PackBlobStore::new(store);
        let router = Router::builder(test_endpoint().await?)
            .accept(
                BLOBS_ALPN,
                DirectBlobsProtocol::with_controller(&blobs, controller),
            )
            .spawn();
        let client = test_endpoint().await?;
        let addr = router.endpoint().addr();
        let unknown = iroh_blobs::Hash::from_bytes([0x55; 32]);
        let encode = |request: Request| postcard::to_allocvec(&request).unwrap();
        let get_ranges = GetRequest::blob_ranges(large, ChunkRanges::chunks(48..));
        let push = {
            let request =
                PushRequest::new(small, ChunkRangesSeq::from_ranges([ChunkRanges::all()]));
            let body = postcard::to_allocvec(&request).unwrap();
            let mut bytes = vec![8u8, u8::try_from(body.len()).unwrap()];
            bytes.extend(body);
            bytes
        };
        let exchanges = [
            (
                "get ranges: the last group of a 49169-byte object",
                encode(Request::Get(get_ranges)),
            ),
            (
                "get a whole object of 1000 bytes",
                encode(Request::Get(GetRequest::blob(small))),
            ),
            (
                "get an object the node does not have",
                encode(Request::Get(GetRequest::blob(unknown))),
            ),
            (
                "refused: get of a hash sequence",
                encode(Request::Get(GetRequest::all(large))),
            ),
            (
                "refused: GetMany",
                encode(Request::GetMany(GetManyRequest::from_iter([small]))),
            ),
            ("refused: Push", push),
            ("refused: unused request type 2", vec![2]),
        ];
        let mut cases = Vec::new();
        for (case, request) in exchanges {
            let answer = raw_exchange(&client, addr.clone(), BLOBS_ALPN, &request).await?;
            let result = match &answer {
                Answer::Bytes(bytes) => serde_json::json!({ "response": hex(bytes) }),
                Answer::Reset(code) => serde_json::json!({ "reset": code }),
                Answer::Closed => panic!("{case}: the connection closed"),
            };
            cases.push(
                serde_json::json!({ "case": case, "request": hex(&request), "result": result }),
            );
        }
        for (case, hash) in [
            ("observe an object", large),
            ("observe an unknown hash", unknown),
        ] {
            let request = encode(Request::Observe(ObserveRequest::new(hash)));
            let result = match raw_observe(&client, addr.clone(), &request).await? {
                Ok((first, None)) => serde_json::json!({ "first": hex(&first), "then": "open" }),
                Err(Answer::Reset(code)) => serde_json::json!({ "reset": code }),
                other => panic!("{case}: {other:?}"),
            };
            cases.push(
                serde_json::json!({ "case": case, "request": hex(&request), "result": result }),
            );
        }
        let vectors = serde_json::json!({
            "alpn": "dodged/blobs/1",
            "spec": "docs/open-protocol-v1.md §5.1",
            "base": "iroh-blobs 0.104: one bidirectional stream per request; request = type u8 ‖ postcard(request), then the stream ends (Push: type ‖ varint length ‖ postcard ‖ data). Get answer = size u64 LE ‖ bao pre-order parents and leaves of the requested ranges, chunk groups of 16 KiB. Observe answer = items varint length ‖ postcard(ObserveItem {size, ranges}); the first is the whole bitfield, later ones the changes; an unknown hash gets an empty bitfield and a reset (the reset may discard the bitfield)",
            "resetCodes": { "1": "permission (refused request)", "2": "limit (busy)", "3": "internal (no such object)" },
            "objects": [
                { "size": large_size, "blake3": hex(large.as_bytes()) },
                { "size": small_size, "blake3": hex(small.as_bytes()) },
            ],
            "data": "byte i of an object is i mod 251",
            "cases": cases,
        });
        network_vectors("blobs-wire.json", vectors);

        // The iroh-blobs ALPN itself is not served.
        assert!(client.connect(addr, iroh_blobs::ALPN).await.is_err());
        client.close().await;
        router.shutdown().await?;
        Ok(())
    }

    /// The registry (`spec/registry.json`) holds the ALPNs and retires the
    /// earlier ones.
    #[test]
    fn alpns_are_registered() {
        let registry: serde_json::Value =
            serde_json::from_str(include_str!("../../../../spec/registry.json")).unwrap();
        for alpn in [
            BLOBS_ALPN,
            OUTBOARD_ALPN,
            crate::PEERS_ALPN,
            crate::CHANGES_ALPN,
            crate::REFERRALS_ALPN,
        ] {
            let alpn = std::str::from_utf8(alpn).unwrap();
            assert!(registry["alpn"].get(alpn).is_some(), "{alpn}");
        }
        assert!(registry["retired"].get("dodged/swarm-ctl/1").is_some());
        assert_ne!(BLOBS_ALPN, iroh_blobs::ALPN);
    }

    #[test]
    fn only_a_get_of_one_object_is_served() {
        let hash = iroh_blobs::Hash::new(b"object");
        assert!(is_blobs_get(&GetRequest::blob(hash)));
        assert!(is_blobs_get(&GetRequest::blob_ranges(
            hash,
            ChunkRanges::chunks(16..32)
        )));
        assert!(!is_blobs_get(&GetRequest::all(hash)));
        let child = ChunkRangesSeq::from_ranges([ChunkRanges::empty(), ChunkRanges::all()]);
        assert!(!is_blobs_get(&GetRequest::new(hash, child)));
    }
}
