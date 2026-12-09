//! Mainline DHT discovery (protocol §5.2, §5.3; reference launcher policy §5).
//!
//! `MainlineBackend` over the vendored `librqbit-dht`: announces of release
//! roots, searches of their providers, each confirmed by a signed `DGWHO1`,
//! and the `DGWHO1` responder of a public node on the DHT socket. A search
//! has no time of its own: one `DGWHO1` has [`WHOAMI_TIMEOUT`], the
//! candidates are asked [`WHOAMI_PARALLEL`] at once for as long as somebody
//! listens, and every provider is handed over the moment it answers. Formats and
//! acceptance rules are in `dodged_sdk_proto::{dht, whoami}`; the choice of
//! candidates is in [`crate::candidates`]. Nothing here contacts TON or
//! sends file bytes.

use std::{
    collections::BTreeMap,
    future::Future,
    hash::{BuildHasher, RandomState},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{ensure, Context, Result};
use dodged_ipc::MAX_DHT_BOOTSTRAP_NODES;
use dodged_sdk_proto::dht::{content_key, SourceLimiter};
use dodged_sdk_proto::whoami;
pub(crate) use dodged_sdk_proto::{
    dht::{open_key, DhtKey},
    whoami::{is_global_unicast, Record as WhoamiRecord, MAX_ADDRS as MAX_RECORD_ADDRS},
};
use futures_lite::{Stream, StreamExt};
use iroh::{EndpointAddr, EndpointId, RelayUrl, TransportAddr};

use crate::candidates::CandidateSet;

/// Release roots a public node announces at most (policy §5).
pub const MAX_ROOT_ANNOUNCEMENTS: usize = 200;
/// Keys one node announces at most: the key of open nodes, its own release
/// roots and the roots of its directory of seeders (protocol §5.4). The
/// keys go by priority ([`announce_keys`]): the directory,
/// filled by others, comes last and gives way to the node's own keys.
const MAX_ANNOUNCES: usize = MAX_ROOT_ANNOUNCEMENTS + crate::peers::MAX_DIRECTORY_ROOTS + 1;
/// `DGWHO1` queries answered per source IPv4 address or IPv6 /64 and minute.
pub(crate) const WHOAMI_QUERIES_PER_MINUTE: u32 = 10;
/// `DGWHO1` answers of one node per second, over all sources: a bound on
/// the CPU, not on reachability. An answer costs one ed25519 signature,
/// about 20 µs (its addresses are worked out once a second, not per
/// answer: `net_role::session::RECORD_ADDRS_FRESH`), so the budget is about 4 % of one core; to use it up and
/// silence the node for honest askers takes 2000 padded requests
/// ([`whoami::REQUEST_BYTES`]) a second, over 2 MB/s.
const WHOAMI_ANSWERS_PER_SECOND: u32 = 2000;
pub(crate) const WHOAMI_TIMEOUT: Duration = Duration::from_secs(2);
/// Candidates asked by `DGWHO1` at once.
pub(crate) const WHOAMI_PARALLEL: usize = 8;
/// Candidates that arrive within this time of the first of a pass are
/// asked in random order, not in the order of arrival.
const GATHER_CANDIDATES: Duration = Duration::from_millis(500);
/// A pass of a search lasts at least this long, the time after which the
/// DHT layer asks the nodes near the key again, and until its candidates
/// are asked; then the limits of [`CandidateSet`] start again.
const SEARCH_PASS: Duration = Duration::from_secs(60);
/// Providers a search may hold for a listener that is busy.
const SEARCH_BUFFER: usize = 32;
/// Re-announce period of the announced roots (policy §5).
pub(crate) const ANNOUNCE_INTERVAL: Duration = Duration::from_secs(15 * 60);
/// A routing table below this many nodes (both stacks) is still cold.
pub(crate) const DHT_WARM_NODES: usize = 8;
/// A bounded lookup that finds nobody while the table is cold waits this
/// many times its timeout.
pub(crate) const LOOKUP_ROUNDS: u32 = 4;
/// Public Mainline DHT bootstrap nodes; the role resolves the names.
pub use dodged_sdk_proto::dht::MAINLINE_BOOTSTRAP;
/// The default relay list: the production relays of n0
/// (`iroh::defaults::prod`). A relay carries a connection only when hole
/// punching fails.
pub const DEFAULT_RELAYS: [&str; 4] = [
    "https://use1-1.relay.n0.iroh.link.",
    "https://usw1-1.relay.n0.iroh.link.",
    "https://euc1-1.relay.n0.iroh.link.",
    "https://aps1-1.relay.n0.iroh.link.",
];
/// Dedicated-server sockets a lookup returns, chosen at random of its
/// candidates (the launcher polls each one).
pub(crate) const MAX_SERVER_CANDIDATES: usize = 32;

/// A provider found by a lookup: its signed record and the DHT socket that
/// answered `DGWHO1`, whose IP is among the record's addresses. A seeder
/// named by an open node ([`Self::registered`]) has neither addresses nor a
/// responder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Provider {
    pub record: WhoamiRecord,
    pub responder: SocketAddr,
}

impl Provider {
    /// A seeder from its accepted `peers/1` record (protocol §5.4): its key,
    /// wallet and relay, and no address.
    pub(crate) fn registered(record: dodged_sdk_proto::peers::Record) -> Self {
        Self {
            record: WhoamiRecord {
                endpoint_id: record.endpoint_id,
                nonce: [0; 16],
                addrs: Vec::new(),
                tip_wallet: record.tip_wallet,
                relay_url: record.relay_url,
            },
            responder: SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), 0),
        }
    }

    pub fn endpoint_id(&self) -> Option<EndpointId> {
        EndpointId::from_bytes(&self.record.endpoint_id).ok()
    }

    /// The addresses of the record at the responder's IP: a client connects
    /// there first, the others only after verified bytes (policy §5).
    /// `relays` is the client's own relay list, see [`Self::full_addr`].
    pub fn responder_addr(&self, relays: &[RelayUrl]) -> Option<EndpointAddr> {
        let ip = self.responder.ip().to_canonical();
        self.addr(relays, |addr| addr.ip() == ip)
    }

    /// Every address of the record. Its relay URL is added only when it is
    /// one of `relays`, the client's own list: a record never makes a client
    /// connect to a server the client did not choose.
    pub fn full_addr(&self, relays: &[RelayUrl]) -> Option<EndpointAddr> {
        self.addr(relays, |_| true)
    }

    fn addr(
        &self,
        relays: &[RelayUrl],
        keep: impl Fn(&SocketAddr) -> bool,
    ) -> Option<EndpointAddr> {
        let addrs = self.record.addrs.iter().copied().filter(|addr| keep(addr));
        let addr = EndpointAddr::from_parts(self.endpoint_id()?, addrs.map(TransportAddr::Ip));
        let relay = self.record.relay_url.as_deref();
        let relay = relay
            .and_then(|url| url.parse::<RelayUrl>().ok())
            .filter(|url| relays.contains(url));
        let addr = addr.with_addrs(relay.map(TransportAddr::Relay));
        (!addr.is_empty()).then_some(addr)
    }
}

/// The keys an open node announces, most important first and at most
/// [`MAX_ANNOUNCES`]: the key of open nodes, its `own` release roots (the
/// `changesRoot` of its offers is one), then the roots of its `directory`,
/// filled by others, which give way. A repeated key counts once.
pub(crate) fn announce_keys(
    own: impl IntoIterator<Item = [u8; 32]>,
    directory: impl IntoIterator<Item = [u8; 32]>,
) -> Vec<DhtKey> {
    let roots = own.into_iter().chain(directory);
    let keys = std::iter::once(open_key()).chain(roots.map(|root| content_key(&root)));
    let mut seen = std::collections::BTreeSet::new();
    let fresh = keys.filter(|key| seen.insert(*key));
    fresh.take(MAX_ANNOUNCES).collect()
}

/// Whoami budget: [`WHOAMI_QUERIES_PER_MINUTE`] per IPv4 address or IPv6
/// /64, at most [`SourceLimiter::ENTRIES`] sources, and
/// [`WHOAMI_ANSWERS_PER_SECOND`] answers of the node in all. A new source
/// beyond the table takes the place of the oldest one: datagrams with
/// forged source addresses cannot fill the limiter and silence the node for
/// everybody else, and the node-wide budget bounds the signatures they
/// cost. Loopback sources are not limited: they are this host (local test
/// networks).
struct WhoamiLimiter {
    /// The per-source budget, shared with the beacon of a game server.
    sources: SourceLimiter,
    second: Option<(Instant, u32)>,
}

impl Default for WhoamiLimiter {
    fn default() -> Self {
        Self {
            sources: SourceLimiter::new(WHOAMI_QUERIES_PER_MINUTE),
            second: None,
        }
    }
}

impl WhoamiLimiter {
    fn admit(&mut self, ip: IpAddr, now: Instant) -> bool {
        // A dual-stack socket reports IPv4 sources as IPv4-mapped IPv6.
        if ip.to_canonical().is_loopback() {
            return true;
        }
        // Check the O(1) node-wide cap before touching the source table so a
        // spoofed-source flood short-circuits immediately; only admitted
        // sources consume the node-wide budget so one spammer cannot silence others.
        if self.node_full(now) {
            return false;
        }
        if !self.sources.admit(ip, now) {
            return false;
        }
        self.note_node(now);
        true
    }

    fn node_full(&mut self, now: Instant) -> bool {
        let (since, count) = self.second.get_or_insert((now, 0));
        if now.saturating_duration_since(*since) >= Duration::from_secs(1) {
            (*since, *count) = (now, 0);
        }
        *count >= WHOAMI_ANSWERS_PER_SECOND
    }

    fn note_node(&mut self, now: Instant) {
        let (since, count) = self.second.get_or_insert((now, 0));
        if now.saturating_duration_since(*since) >= Duration::from_secs(1) {
            (*since, *count) = (now, 0);
        }
        *count += 1;
    }
}

/// Answers `DGWHO1` requests on the DHT socket within the [`WhoamiLimiter`]
/// budget. `answer(nonce)` is the record for the nonce and its signature;
/// an answer longer than the request is not sent. A request is padded to
/// [`whoami::REQUEST_BYTES`]: a shorter datagram is dropped before the
/// limiter, so it costs neither a limiter entry nor a signature.
pub(crate) fn whoami_responder(
    answer: impl Fn(&[u8; 16]) -> Option<(Vec<u8>, [u8; 64])> + Send + Sync + 'static,
) -> librqbit_dht::RawHandler {
    let limiter = Mutex::new(WhoamiLimiter::default());
    Arc::new(move |datagram, from| {
        if datagram.len() < whoami::REQUEST_BYTES {
            return None;
        }
        let nonce = whoami::request_nonce(datagram)?;
        if !limiter.lock().ok()?.admit(from.ip(), Instant::now()) {
            return None;
        }
        let (record, signature) = answer(&nonce)?;
        whoami::response(&record, &signature, datagram.len())
    })
}

/// One `DGWHO1` query to a DHT socket; returns the accepted record.
pub(crate) async fn query_whoami(target: SocketAddr, timeout: Duration) -> Result<Provider> {
    let local = match target.ip() {
        ip if ip.is_loopback() => SocketAddr::new(ip, 0),
        IpAddr::V4(_) => SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), 0),
        IpAddr::V6(_) => SocketAddr::new(Ipv6Addr::UNSPECIFIED.into(), 0),
    };
    let socket = tokio::net::UdpSocket::bind(local).await?;
    let nonce: [u8; 16] = iroh::SecretKey::generate().to_bytes()[..16].try_into()?;
    socket.send_to(&whoami::request(&nonce), target).await?;
    let mut buffer = [0u8; whoami::MAX_REQUEST_BYTES];
    let length = tokio::time::timeout(timeout, async {
        loop {
            let (length, from) = socket.recv_from(&mut buffer).await?;
            if from == target {
                return Ok::<_, std::io::Error>(length);
            }
        }
    })
    .await
    .context("whoami timed out")??;
    let record = whoami::accept(&buffer[..length], &nonce, target)
        .map_err(|refused| anyhow::anyhow!("whoami answer refused: {refused:?}"))?;
    Ok(Provider {
        record,
        responder: target,
    })
}

/// Mainline DHT backend over the vendored `librqbit-dht` (BEP 5, BEP 32 and
/// BEP 43 read-only).
///
/// The library performs the iterative Kademlia lookup and the announces in
/// both address families; this type only applies DODGED policy. Mainline
/// stores bare socket addresses: a public node announces its DHT port and
/// answers `DGWHO1` there, `find_providers` verifies every candidate that way.
pub struct MainlineBackend {
    dht: librqbit_dht::Dht,
    read_only: bool,
    /// Bound to loopback: a local test network, whose candidates are
    /// loopback addresses.
    local: bool,
    announces: BTreeMap<DhtKey, tokio::task::JoinHandle<()>>,
}

impl MainlineBackend {
    /// Starts a DHT node inside the current Tokio runtime. Without `whoami`
    /// (invisible) the node is read-only: its queries carry `ro=1` and incoming
    /// queries are never answered. A public node answers `DGWHO1` on the DHT
    /// socket. Production listens on `[::]:port`, one dual-stack socket; the
    /// node id is new for every node (policy §5: per session).
    pub async fn bind(
        listen: SocketAddr,
        bootstrap: &[SocketAddr],
        whoami: Option<librqbit_dht::RawHandler>,
    ) -> Result<Self> {
        ensure!(
            !bootstrap.is_empty() && bootstrap.len() <= MAX_DHT_BOOTSTRAP_NODES,
            "invalid Mainline bootstrap node count"
        );
        let read_only = whoami.is_none();
        let dht = librqbit_dht::DhtBuilder::with_config(librqbit_dht::DhtConfig {
            listen_addr: Some(listen),
            bootstrap_addrs: Some(bootstrap.iter().map(SocketAddr::to_string).collect()),
            read_only,
            raw_handler: whoami,
            announce_interval: Some(ANNOUNCE_INTERVAL),
            ..Default::default()
        })
        .await
        .context("start Mainline DHT")?;
        Ok(Self {
            dht,
            read_only,
            local: listen.ip().is_loopback(),
            announces: BTreeMap::new(),
        })
    }

    pub fn listen_addr(&self) -> SocketAddr {
        self.dht.listen_addr()
    }

    /// Routing table sizes and requests in flight.
    pub fn stats(&self) -> librqbit_dht::DhtStats {
        self.dht.stats()
    }

    /// Addresses of the routing table, for the snapshot of contacts.
    pub fn contacts(&self) -> Vec<SocketAddr> {
        self.answers().into_iter().map(|(addr, _)| addr).collect()
    }

    /// Addresses of the routing table and how long ago each last answered a
    /// query of this node (`None`: not yet), for the uptime of the contacts.
    pub fn answers(&self) -> Vec<(SocketAddr, Option<Duration>)> {
        self.dht.with_routing_tables(|v4, v6| {
            (v4.iter().chain(v6.iter()))
                .map(|node| (node.addr(), node.last_response().map(|at| at.elapsed())))
                .collect()
        })
    }

    /// The providers of `key` as they are found, until the receiver is
    /// dropped: iterative `get_peers` in IPv4 and IPv6 and a `DGWHO1` to
    /// each candidate ([`search`]). The sockets of `first` are asked before
    /// any candidate of the DHT. Call inside the Tokio runtime.
    pub fn search(
        &self,
        key: DhtKey,
        first: Vec<SocketAddr>,
    ) -> tokio::sync::mpsc::Receiver<Provider> {
        search_in(&self.dht, key, first, self.local)
    }

    /// A bounded lookup over [`Self::search`]: up to `limit` providers of
    /// `key`, one per EndpointId, in random order, within `timeout`. While
    /// the routing table is cold (fewer than [`DHT_WARM_NODES`]) and nobody
    /// is found, it waits up to [`LOOKUP_ROUNDS`] timeouts.
    pub fn find_providers(
        &self,
        key: DhtKey,
        timeout: Duration,
        limit: usize,
    ) -> impl Future<Output = Vec<Provider>> + Send + 'static {
        let (dht, local) = (self.dht.clone(), self.local);
        async move {
            let mut found = search_in(&dht, key, Vec::new(), local);
            let mut providers = BTreeMap::new();
            for round in 1..=LOOKUP_ROUNDS {
                let stats = dht.stats();
                let cold = stats.routing_table_size + stats.routing_table_size_v6 < DHT_WARM_NODES;
                let _ = tokio::time::timeout(timeout, async {
                    while providers.len() < limit {
                        let Some(provider) = found.recv().await else {
                            break;
                        };
                        providers.insert(provider.record.endpoint_id, provider);
                    }
                })
                .await;
                if !providers.is_empty() || !cold || round == LOOKUP_ROUNDS {
                    break;
                }
            }
            shuffled(providers.into_values().collect())
        }
    }

    /// Bare sockets announced under `key` (dedicated servers, verified later by
    /// their signed beacon) within `timeout`: [`server_sockets`].
    pub fn find_peers(
        &self,
        key: DhtKey,
        timeout: Duration,
    ) -> impl Future<Output = Vec<SocketAddr>> + Send + 'static {
        let peers = self.dht.get_peers_from(librqbit_dht::Id20::new(key), None);
        let peers = peers.map(|(from, peer)| (peer, Some(from)));
        server_sockets(peers, self.local, timeout)
    }

    /// Announces `key` with `implied_port = 1` (the DHT port, where `DGWHO1`
    /// is answered). librqbit repeats the lookup and the announce every
    /// [`ANNOUNCE_INTERVAL`].
    pub fn announce(&mut self, key: DhtKey) -> Result<()> {
        ensure!(!self.read_only, "invisible node cannot announce");
        if self.announces.contains_key(&key) {
            return Ok(());
        }
        ensure!(
            self.announces.len() < MAX_ANNOUNCES,
            "too many announcements"
        );
        let port = self.dht.listen_addr().port();
        let mut stream = self.dht.get_peers(librqbit_dht::Id20::new(key), Some(port));
        let task = tokio::spawn(async move { while stream.next().await.is_some() {} });
        self.announces.insert(key, task);
        Ok(())
    }

    /// Announces exactly `keys` ([`announce_keys`]): the missing ones
    /// start, the others stop.
    pub fn announce_only(&mut self, keys: Vec<DhtKey>) {
        let wanted = keys.iter().collect::<std::collections::BTreeSet<_>>();
        let stale = self.announces.keys().filter(|key| !wanted.contains(key));
        for key in stale.copied().collect::<Vec<_>>() {
            self.unannounce(key);
        }
        for key in keys {
            // Best effort: the next call tries again.
            let _ = self.announce(key);
        }
    }

    /// Stops re-announcing `key`; other nodes drop the entry when it expires.
    pub fn unannounce(&mut self, key: DhtKey) {
        if let Some(task) = self.announces.remove(&key) {
            task.abort();
        }
    }

    pub fn announced(&self) -> usize {
        self.announces.len()
    }

    /// Stops the DHT worker and releases its UDP socket immediately, even if
    /// cloned `Arc<MainlineBackend>` handles still exist.
    pub fn cancel(&self) {
        self.dht.cancellation_token().cancel();
    }
}

impl Drop for MainlineBackend {
    fn drop(&mut self) {
        for task in self.announces.values() {
            task.abort();
        }
        self.cancel();
    }
}

/// Providers in an order no provider can choose: sorted by EndpointId, the
/// first places of every download would go to whoever grinds a small key.
pub(crate) fn shuffled(mut providers: Vec<Provider>) -> Vec<Provider> {
    let random = RandomState::new();
    providers.sort_by_cached_key(|provider| random.hash_one(provider.record.endpoint_id));
    providers
}

/// The sockets of dedicated servers `announced` (the address and the DHT
/// node whose answer carried it) within `timeout`: they go through
/// [`CandidateSet`] like the candidates of a pass of a search, and
/// [`MAX_SERVER_CANDIDATES`] of those are taken at random (policy §5). A
/// private or loopback address is never polled, and one DHT node cannot
/// crowd out the servers others name.
async fn server_sockets(
    mut announced: impl Stream<Item = (SocketAddr, Option<SocketAddr>)> + Unpin,
    local: bool,
    timeout: Duration,
) -> Vec<SocketAddr> {
    let mut candidates = CandidateSet::new(local);
    let collect = async {
        while let Some((peer, from)) = announced.next().await {
            candidates.offer(peer, from);
            if candidates.full() {
                break;
            }
        }
    };
    let _ = tokio::time::timeout(timeout, collect).await;
    let taken = std::iter::from_fn(|| candidates.take_random());
    taken.take(MAX_SERVER_CANDIDATES).collect()
}

/// Starts [`search`] over the candidates the DHT names for `key`.
fn search_in(
    dht: &librqbit_dht::Dht,
    key: DhtKey,
    first: Vec<SocketAddr>,
    local: bool,
) -> tokio::sync::mpsc::Receiver<Provider> {
    let (found, providers) = tokio::sync::mpsc::channel(SEARCH_BUFFER);
    // Each candidate with the node whose answer carried it: one node
    // cannot fill a pass (`CandidateSet`).
    let announced = dht.get_peers_from(librqbit_dht::Id20::new(key), None);
    let announced = announced.map(|(from, peer)| (peer, Some(from)));
    let verify = |peer| query_whoami(peer, WHOAMI_TIMEOUT);
    tokio::spawn(search(announced, first, verify, local, found));
    providers
}

/// A search: sends every provider that answers `DGWHO1` to `found`, until
/// nobody listens there or `announced` ends and all it named are asked.
/// - The sockets of `first` (providers known before) are asked first.
/// - The candidates the DHT names (`announced`: the address and the node
///   whose answer carried it) go through
///   [`CandidateSet`] and are asked in random order: the ones that arrive
///   first, a crowd of announces from one network or the answers of one DHT
///   node cannot crowd out a real provider (policy §5).
/// - [`WHOAMI_PARALLEL`] are asked at once, each within the time of
///   `verify`; the search itself has no deadline.
/// - A pass ends when its candidates are asked and [`SEARCH_PASS`] is over;
///   the limits then start again, and a candidate named again is asked again.
pub(crate) async fn search<F>(
    mut announced: impl Stream<Item = (SocketAddr, Option<SocketAddr>)> + Unpin,
    first: Vec<SocketAddr>,
    verify: impl Fn(SocketAddr) -> F,
    local: bool,
    found: tokio::sync::mpsc::Sender<Provider>,
) where
    F: Future<Output = Result<Provider>> + Send + 'static,
{
    let mut candidates = CandidateSet::new(local);
    let first = first.into_iter().filter(|peer| candidates.reachable(*peer));
    let mut first = first.collect::<Vec<_>>().into_iter();
    let mut queries = tokio::task::JoinSet::new();
    let mut ended = false;
    let mut gathered = None::<tokio::time::Instant>;
    let mut pass_ends = tokio::time::Instant::now() + SEARCH_PASS;
    loop {
        let now = tokio::time::Instant::now();
        let gathering = gathered.is_some_and(|at| now < at) && !ended;
        while queries.len() < WHOAMI_PARALLEL {
            let next = match first.next() {
                Some(known) => Some(known),
                None if gathering => None,
                None => candidates.take_random(),
            };
            let Some(peer) = next else {
                break;
            };
            queries.spawn(verify(peer));
        }
        let asked = queries.is_empty() && candidates.is_empty();
        if ended && asked {
            return;
        }
        if asked && now >= pass_ends {
            candidates.next_pass();
            (gathered, pass_ends) = (None, now + SEARCH_PASS);
        }
        // Nothing to ask: until the candidates are gathered, or the pass ends.
        let wake = match gathered.filter(|_| gathering) {
            Some(gathered) => Some(gathered),
            None => asked.then_some(pass_ends),
        };
        tokio::select! {
            _ = found.closed() => return,
            peer = announced.next(), if !ended => match peer {
                Some((peer, from)) => {
                    if candidates.offer(peer, from) && gathered.is_none() {
                        gathered = Some(tokio::time::Instant::now() + GATHER_CANDIDATES);
                    }
                }
                None => ended = true,
            },
            Some(answer) = queries.join_next(), if !queries.is_empty() => {
                if let Ok(Ok(provider)) = answer {
                    if found.send(provider).await.is_err() {
                        return;
                    }
                }
            }
            _ = tokio::time::sleep_until(wake.unwrap_or(now)), if wake.is_some() => {}
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use dodged_sdk_proto::dht::content_key;
    use iroh::SecretKey;

    fn secret(seed: u8) -> SecretKey {
        SecretKey::from_bytes(&[seed; 32])
    }

    /// The signed answer of node `seed` with `addrs` for `nonce`.
    pub(crate) fn answer(seed: u8, addrs: &[SocketAddr], nonce: &[u8; 16]) -> (Vec<u8>, [u8; 64]) {
        let key = secret(seed);
        let record = WhoamiRecord {
            endpoint_id: *key.public().as_bytes(),
            nonce: *nonce,
            addrs: addrs.to_vec(),
            tip_wallet: None,
            relay_url: None,
        }
        .encode();
        let signature = key.sign(&whoami::signed_message(&record)).to_bytes();
        (record, signature)
    }

    /// A whoami responder that signs `addrs` for every request nonce.
    fn responder(seed: u8, addrs: Vec<SocketAddr>) -> librqbit_dht::RawHandler {
        whoami_responder(move |nonce| Some(answer(seed, &addrs, nonce)))
    }

    fn provider(seed: u8, responder: SocketAddr) -> Provider {
        Provider {
            record: WhoamiRecord {
                endpoint_id: *secret(seed).public().as_bytes(),
                nonce: [0; 16],
                addrs: vec![responder],
                tip_wallet: None,
                relay_url: None,
            },
            responder,
        }
    }

    /// net-correct-3: ten thousand forged sources in one second get at most
    /// the node-wide budget of answers (signatures); the next second has a
    /// new budget, and loopback stays unlimited.
    #[test]
    fn whoami_answers_have_a_node_wide_budget() {
        let now = Instant::now();
        let mut limiter = WhoamiLimiter::default();
        let answered = (0..10_000u32)
            .filter(|index| limiter.admit(Ipv4Addr::from(0x0900_0000 + index).into(), now))
            .count();
        assert_eq!(answered, WHOAMI_ANSWERS_PER_SECOND as usize);
        assert!(limiter.admit(Ipv4Addr::LOCALHOST.into(), now));
        let next = now + Duration::from_secs(1);
        assert!(limiter.admit("9.9.9.9".parse().unwrap(), next));
    }

    /// net-correct-2: keys go by priority. A full directory of others' roots
    /// does not crowd out the node's own roots; a root both own and in the
    /// directory counts once.
    #[test]
    fn own_keys_are_announced_before_the_directory() {
        let root = |tag: u8, n: u32| {
            let mut root = [tag; 32];
            root[..4].copy_from_slice(&n.to_be_bytes());
            root
        };
        let own = (0..MAX_ROOT_ANNOUNCEMENTS as u32).map(|n| root(1, n));
        let directory = (0..crate::peers::MAX_DIRECTORY_ROOTS as u32 + 64).map(|n| root(3, n));
        let chosen = announce_keys(own.clone(), own.clone().chain(directory));
        assert_eq!(chosen.len(), MAX_ANNOUNCES);
        assert_eq!(chosen[0], open_key());
        let mut first = own.map(|root| content_key(&root));
        assert!(first.all(|key| chosen.contains(&key)));
    }

    /// N2: providers leave a lookup in an order their keys do not decide.
    #[test]
    fn found_providers_are_not_in_key_order() {
        let responder: SocketAddr = "8.8.8.8:6881".parse().unwrap();
        let sorted = (1..=32).map(|seed| provider(seed, responder));
        let sorted = sorted.map(|provider| (provider.record.endpoint_id, provider));
        let sorted = sorted.collect::<BTreeMap<_, _>>();
        let sorted = sorted.into_values().collect::<Vec<_>>();
        let found = shuffled(sorted.clone());
        assert_eq!(found.len(), 32);
        assert_ne!(found, sorted, "equal with chance 1 in 32!");
    }

    /// A datagram shorter than a padded request is dropped before the
    /// limiter: any number of them from one source leaves its whole budget
    /// to the full-length requests that follow.
    #[test]
    fn short_whoami_datagrams_do_not_use_the_budget() {
        let whoami = responder(13, vec!["8.8.8.8:4000".parse().unwrap()]);
        let from: SocketAddr = "9.9.9.9:6881".parse().unwrap();
        let request = whoami::request(&[1; 16]);
        for length in [22, 64, 400, whoami::REQUEST_BYTES - 1] {
            for _ in 0..2 * WHOAMI_QUERIES_PER_MINUTE {
                assert!(whoami(&request[..length], from).is_none(), "{length} bytes");
            }
        }
        for _ in 0..WHOAMI_QUERIES_PER_MINUTE {
            assert!(whoami(&request, from).is_some());
        }
        assert!(whoami(&request, from).is_none(), "the budget is spent");
    }

    /// What a search over `announced` (the address and the DHT node that
    /// named it) found once all were asked, and the sockets it asked, in
    /// order. The sockets of `good` answer; the others stay silent for the
    /// whole time of a check (shortened here).
    async fn searched(
        announced: Vec<(SocketAddr, Option<SocketAddr>)>,
        first: Vec<SocketAddr>,
        good: Vec<SocketAddr>,
    ) -> (Vec<Provider>, Vec<SocketAddr>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (found, mut providers) = tokio::sync::mpsc::channel(SEARCH_BUFFER);
        let log = asked.clone();
        let verify = move |peer: SocketAddr| {
            log.lock().unwrap().push(peer);
            let answers = good.iter().position(|good| *good == peer);
            async move {
                match answers {
                    Some(place) => Ok(provider(place as u8 + 1, peer)),
                    None => {
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        anyhow::bail!("whoami timed out")
                    }
                }
            }
        };
        let announced = futures_lite::stream::iter(announced);
        let search = tokio::spawn(search(announced, first, verify, false, found));
        let mut all = Vec::new();
        while let Some(provider) = providers.recv().await {
            all.push(provider);
        }
        search.await.unwrap();
        let asked = asked.lock().unwrap().clone();
        (all, asked)
    }

    /// An invented address in a network of its own for every `index`.
    fn invented(index: u32) -> SocketAddr {
        SocketAddr::from(((0x0900_0000 + (index << 8)).to_be_bytes(), 6881))
    }

    /// Finding 12 of the review of 11.11: a hundred invented addresses and
    /// one provider. A search has no time of its own, so every candidate is
    /// asked and the provider is found, wherever the random order puts it:
    /// with the earlier five seconds for a whole lookup about twenty were
    /// asked, and the provider mostly was not among them.
    #[tokio::test]
    async fn a_hundred_invented_addresses_do_not_hide_a_provider() {
        let real: SocketAddr = "8.8.4.4:6881".parse().unwrap();
        let mut announced = (0..100)
            .map(|index| (invented(index), None))
            .collect::<Vec<_>>();
        announced.push((real, None));
        let (found, asked) = searched(announced, Vec::new(), vec![real]).await;
        assert_eq!(found, [provider(1, real)]);
        assert_eq!(asked.len(), 101, "every candidate was asked");
    }

    /// The providers known before are asked first, before any candidate of
    /// the DHT, and outside its limits; an address that is not to be asked
    /// at all (a private one in a cache file) is not.
    #[tokio::test]
    async fn known_providers_are_asked_first() {
        let known: Vec<SocketAddr> = vec![
            "8.8.4.4:6881".parse().unwrap(),
            "8.8.4.5:6881".parse().unwrap(),
            "8.8.4.6:6881".parse().unwrap(),
            "192.168.1.5:6881".parse().unwrap(),
        ];
        let announced = (0..100).map(|index| (invented(index), None)).collect();
        let (found, asked) = searched(announced, known.clone(), vec![known[1]]).await;
        assert_eq!(asked[..3], known[..3], "first, in their order");
        assert!(!asked.contains(&known[3]));
        assert_eq!(found, [provider(1, known[1])]);
        assert_eq!(asked.len(), 103);
    }

    /// Policy §5: of many announces from one /24 only two are asked, of the
    /// many addresses the DHT nodes of one network name only eight, and the
    /// order of asking is not the order of arrival. The provider an honest
    /// node names is asked whatever the others answered before it.
    #[tokio::test]
    async fn candidates_are_capped_per_network_and_responder_and_shuffled() {
        let node = |host: u8| Some(SocketAddr::from(([203, 0, 113, host], 6881)));
        let crowd = (1..=50u8).map(|host| (SocketAddr::from(([8, 8, 8, host], 6881)), None));
        let others = (1..=20u8).map(|net| (SocketAddr::from(([9, net, 0, 1], 6881)), None));
        // One server with several DHT nodes answers with 300 addresses.
        let poison = (1000..1300).map(|index| (invented(index), node(index as u8 % 5 + 1)));
        let real: SocketAddr = "8.8.4.4:6881".parse().unwrap();
        let honest = Some("198.51.100.7:6881".parse().unwrap());
        let announced = crowd.chain(others).chain(poison).chain([(real, honest)]);
        let announced = announced.collect::<Vec<_>>();
        let (found, asked) = searched(announced.clone(), Vec::new(), vec![real]).await;
        assert_eq!(found, [provider(1, real)]);
        let count = |from: std::ops::Range<u32>| {
            let named = from.map(invented).collect::<Vec<_>>();
            asked.iter().filter(|peer| named.contains(peer)).count()
        };
        assert_eq!(
            count(1000..1300),
            crate::candidates::CANDIDATES_PER_RESPONDER
        );
        assert_eq!(
            asked.len(),
            2 + 20 + 8 + 1,
            "two of the crowd, twenty others"
        );
        assert_eq!(
            asked
                .iter()
                .filter(|peer| peer.ip().to_string().starts_with("8.8.8."))
                .count(),
            2
        );
        let arrival = announced.iter().map(|(peer, _)| *peer);
        let arrival = arrival
            .filter(|peer| asked.contains(peer))
            .collect::<Vec<_>>();
        assert_ne!(
            asked, arrival,
            "not the order of arrival (equal with chance 1 in 31!)"
        );
    }

    /// What a server lookup returns for `announced`.
    async fn servers(
        announced: Vec<(SocketAddr, Option<SocketAddr>)>,
        local: bool,
    ) -> Vec<SocketAddr> {
        let announced = futures_lite::stream::iter(announced);
        server_sockets(announced, local, Duration::from_secs(5)).await
    }

    /// N3 of the review of 16.11: a DHT node that names this host or a
    /// private network does not make the launcher poll it with `DGSRV1`;
    /// a local test network polls loopback only.
    #[tokio::test]
    async fn server_lookup_drops_addresses_that_are_not_global() {
        let node = Some("203.0.113.1:6881".parse().unwrap());
        let named = [
            "127.0.0.1:2302",
            "10.0.0.1:2302",
            "192.168.1.1:2302",
            "169.254.1.1:2302",
            "[::1]:2302",
            "[fe80::1]:2302",
            "[::ffff:192.168.1.1]:2302",
            "8.8.8.8:0",
            "8.8.8.8:2302",
        ];
        let named = named.map(|addr| (addr.parse::<SocketAddr>().unwrap(), node));
        let public = servers(named.to_vec(), false).await;
        assert_eq!(public, ["8.8.8.8:2302".parse::<SocketAddr>().unwrap()]);
        let mut local = servers(named.to_vec(), true).await;
        local.sort();
        let loopback = ["127.0.0.1:2302", "[::1]:2302"];
        assert_eq!(local, loopback.map(|addr| addr.parse().unwrap()));
    }

    /// N3 of the review of 16.11: one DHT node naming more invented sockets
    /// than a lookup returns gives eight of them, and the servers the other
    /// nodes name are returned; of more candidates than that a random
    /// choice, not the first to arrive.
    #[tokio::test]
    async fn one_dht_node_does_not_crowd_out_the_servers() {
        let poison =
            (0..100).map(|index| (invented(index), Some("203.0.113.1:6881".parse().unwrap())));
        let real = (1..=10u8).map(|net| {
            let server = SocketAddr::from(([8, net, 0, 1], 2302));
            (server, Some(SocketAddr::from(([198, 51, net, 7], 6881))))
        });
        let announced = poison.chain(real.clone()).collect::<Vec<_>>();
        let found = servers(announced, false).await;
        assert_eq!(
            found.len(),
            crate::candidates::CANDIDATES_PER_RESPONDER + 10
        );
        assert!(real.clone().all(|(server, _)| found.contains(&server)));

        let many = (1..=100u8).map(|net| {
            let server = SocketAddr::from(([8, net, 0, 1], 2302));
            (server, Some(SocketAddr::from(([198, 51, net, 7], 6881))))
        });
        let many = many.collect::<Vec<_>>();
        let found = servers(many.clone(), false).await;
        assert_eq!(found.len(), MAX_SERVER_CANDIDATES);
        let first = many[..MAX_SERVER_CANDIDATES]
            .iter()
            .map(|(server, _)| *server);
        assert_ne!(
            found
                .iter()
                .copied()
                .collect::<std::collections::HashSet<_>>(),
            first.collect(),
            "not the first to arrive (equal with chance 1 in C(100, 32))"
        );
    }

    /// The record's addresses at the responder's IP come first; all of them
    /// only after verified bytes.
    #[test]
    fn a_provider_is_reached_at_the_responder_ip_first() {
        let responder: SocketAddr = "8.8.8.8:6881".parse().unwrap();
        let mut found = provider(4, responder);
        found.record.addrs = vec![
            "8.8.8.8:4433".parse().unwrap(),
            "[2a00:1450::4]:4433".parse().unwrap(),
            "9.9.9.9:4433".parse().unwrap(),
        ];
        let first = found.responder_addr(&[]).unwrap();
        assert_eq!(
            first.ip_addrs().copied().collect::<Vec<_>>(),
            vec!["8.8.8.8:4433".parse::<SocketAddr>().unwrap()]
        );
        assert_eq!(found.full_addr(&[]).unwrap().ip_addrs().count(), 3);
        // A dual-stack socket reports the responder as IPv4-mapped IPv6.
        found.responder = "[::ffff:8.8.8.8]:6881".parse().unwrap();
        assert_eq!(found.responder_addr(&[]), Some(first));
    }

    /// The relay URL of a record is used only when it is in the client's
    /// own relay list: a record cannot name a server for the client to
    /// connect to.
    #[test]
    fn a_record_relay_is_used_only_from_the_clients_list() {
        let ours: Vec<RelayUrl> = vec![
            "https://relay.example.".parse().unwrap(),
            "https://other.example.".parse().unwrap(),
        ];
        let mut found = provider(4, "8.8.8.8:6881".parse().unwrap());
        let relays = |addr: Option<EndpointAddr>| {
            let addr = addr.expect("an address");
            assert_eq!(addr.ip_addrs().count(), 1, "the IP addresses stay");
            addr.relay_urls().cloned().collect::<Vec<_>>()
        };
        assert!(relays(found.full_addr(&ours)).is_empty(), "no relay named");
        // The record names the URL as iroh prints it.
        found.record.relay_url = Some("https://relay.example./".into());
        assert_eq!(relays(found.responder_addr(&ours)), ours[..1]);
        assert_eq!(relays(found.full_addr(&ours)), ours[..1]);
        assert!(relays(found.full_addr(&ours[1..])).is_empty(), "not ours");
        assert!(relays(found.full_addr(&[])).is_empty(), "relay is off");
        for foreign in [
            "https://evil.example./",
            "https://relay.example.:8443/",
            "x",
        ] {
            found.record.relay_url = Some(foreign.into());
            assert!(relays(found.full_addr(&ours)).is_empty(), "{foreign}");
            assert!(relays(found.responder_addr(&ours)).is_empty(), "{foreign}");
        }
    }

    /// The default relay list is the production relays of the pinned iroh.
    #[test]
    fn default_relays_are_the_production_relays_of_n0() {
        let ours = DEFAULT_RELAYS.map(|url| url.parse::<RelayUrl>().unwrap());
        let n0 = iroh::defaults::prod::default_relay_map().urls::<Vec<_>>();
        assert_eq!(n0.len(), ours.len());
        assert!(ours.iter().all(|url| n0.contains(url)), "{n0:?}");
        let options = dodged_ipc::NetworkOptions {
            relays: DEFAULT_RELAYS.map(String::from).to_vec(),
            ..Default::default()
        };
        options.validate().unwrap();
    }

    /// Loopback Mainline networks built from the vendored library. No
    /// Internet: every node binds 127.0.0.1 or [::1].
    pub(crate) mod mainline {
        use super::*;
        use std::net::UdpSocket;

        const LOOKUP: Duration = Duration::from_secs(30);
        const NETWORK_NODES: u8 = 16;
        const PROVIDER_PORT: u16 = 7;

        /// Sixteen plain DHT nodes on one loopback stack. Node 0 is the entry
        /// node, far from `key`; nodes 1..=3 share its 16-bit prefix, which is
        /// where librqbit sends announces.
        pub(crate) async fn network(host: IpAddr, key: DhtKey) -> Vec<librqbit_dht::Dht> {
            network_of(host, &[key]).await
        }

        /// [`network`] for one or two keys: three nodes near each key, the
        /// other nodes around the first. One network, not one per key: a
        /// node that enters two networks by two bootstrap addresses knows,
        /// for a moment, only one of them, and a lookup or an announce that
        /// starts in that moment walks the wrong network and is repeated
        /// only minutes later (the announce interval). The keys start with
        /// the same bit: the entry node is far from all of them, every other
        /// node falls into its one far bucket (8 nodes, BEP 5), and the near
        /// nodes are in it before any other is started.
        pub(crate) async fn network_of(host: IpAddr, keys: &[DhtKey]) -> Vec<librqbit_dht::Dht> {
            let first = keys[0];
            assert!(keys.len() <= 2 && keys.iter().all(|key| key[0] >> 7 == first[0] >> 7));
            let mut ids = vec![first];
            ids[0][0] ^= 0xff;
            for key in keys {
                ids.extend((1..=3).map(|near| {
                    let mut id = *key;
                    id[19] ^= near;
                    id
                }));
            }
            let near = ids.len();
            ids.extend((near as u8..NETWORK_NODES).map(|index| {
                let mut id = first;
                id[0] ^= index;
                id
            }));
            let known =
                |entry: &librqbit_dht::Dht| entry.with_routing_tables(|v4, v6| v4.len() + v6.len());
            let mut nodes: Vec<librqbit_dht::Dht> = Vec::new();
            for (index, id) in ids.into_iter().enumerate() {
                if index == near {
                    // The entry node holds every near node: whoever starts
                    // from it reaches the nodes that store a key.
                    let joined = async {
                        while known(&nodes[0]) < near - 1 {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    };
                    tokio::time::timeout(LOOKUP, joined)
                        .await
                        .expect("the near nodes join the entry node");
                }
                // The entry node has no network yet: it retries a dead port.
                let entry = nodes
                    .first()
                    .map_or(SocketAddr::new(host, 1), |node| node.listen_addr());
                let node = librqbit_dht::DhtBuilder::with_config(librqbit_dht::DhtConfig {
                    peer_id: Some(librqbit_dht::Id20::new(id)),
                    listen_addr: Some(SocketAddr::new(host, 0)),
                    bootstrap_addrs: Some(vec![entry.to_string()]),
                    ..Default::default()
                })
                .await
                .unwrap();
                nodes.push(node);
            }
            // The entry node adds the others once they answered its ping: wait
            // until its one far bucket (8 nodes, BEP 5) is full, so early
            // lookups do not end at the entry node alone.
            let joined = async {
                while nodes[0].with_routing_tables(|v4, v6| v4.len() + v6.len()) < 8 {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            };
            tokio::time::timeout(LOOKUP, joined)
                .await
                .expect("network nodes join the entry node");
            nodes
        }

        fn provider_addrs() -> Vec<SocketAddr> {
            vec![
                SocketAddr::new(Ipv4Addr::LOCALHOST.into(), PROVIDER_PORT),
                SocketAddr::new(Ipv6Addr::LOCALHOST.into(), PROVIDER_PORT),
            ]
        }

        /// One KRPC query from a plain socket; `None` when nothing answers.
        fn raw_query(target: SocketAddr, query: &[u8]) -> Option<Vec<u8>> {
            let socket = UdpSocket::bind(SocketAddr::new(target.ip(), 0)).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            socket.send_to(query, target).unwrap();
            let mut buffer = [0u8; 2048];
            let (length, _) = socket.recv_from(&mut buffer).ok()?;
            Some(buffer[..length].to_vec())
        }

        fn ping() -> Vec<u8> {
            [
                b"d1:ad2:id20:".as_slice(),
                &[1; 20],
                b"e1:q4:ping1:t2:aa1:y1:qe",
            ]
            .concat()
        }

        fn get_peers(key: DhtKey) -> Vec<u8> {
            [
                b"d1:ad2:id20:".as_slice(),
                &[1; 20],
                b"9:info_hash20:",
                &key,
                b"e1:q9:get_peers1:t2:bb1:y1:qe",
            ]
            .concat()
        }

        /// Whether a node's `get_peers` answer holds `peer` as a compact value.
        fn stores(node: SocketAddr, key: DhtKey, peer: SocketAddr) -> bool {
            let mut compact = match peer.ip() {
                IpAddr::V4(ip) => ip.octets().to_vec(),
                IpAddr::V6(ip) => ip.octets().to_vec(),
            };
            compact.extend_from_slice(&peer.port().to_be_bytes());
            raw_query(node, &get_peers(key))
                .expect("public node answers get_peers")
                .windows(compact.len())
                .any(|window| window == compact)
        }

        fn in_tables(nodes: &[librqbit_dht::Dht], addr: SocketAddr) -> bool {
            nodes.iter().any(|node| {
                node.with_routing_tables(|v4, v6| {
                    v4.iter().chain(v6.iter()).any(|n| n.addr() == addr)
                })
            })
        }

        /// A public provider announces, an invisible searcher that knows only
        /// the entry node finds it. The entry node never stores the provider,
        /// so the lookup takes at least a second hop.
        async fn multi_hop_lookup(
            host: IpAddr,
        ) -> (
            Vec<librqbit_dht::Dht>,
            SocketAddr,
            MainlineBackend,
            MainlineBackend,
        ) {
            let key = content_key(&[host.is_ipv6() as u8 + 20; 32]);
            let nodes = network(host, key).await;
            let entry = nodes[0].listen_addr();
            let listen = SocketAddr::new(host, 0);

            let whoami = responder(11, provider_addrs());
            let mut provider = MainlineBackend::bind(listen, &[entry], Some(whoami))
                .await
                .unwrap();
            // The provider announces its DHT socket, where whoami is answered.
            let provider_dht = provider.listen_addr();
            provider.announce(key).unwrap();
            let near_key = nodes[1..=3].iter().map(|node| node.listen_addr());
            let stored = async {
                while !near_key.clone().any(|node| stores(node, key, provider_dht)) {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            };
            tokio::time::timeout(LOOKUP, stored)
                .await
                .expect("announce reaches a node near the key");

            let searcher = MainlineBackend::bind(listen, &[entry], None).await.unwrap();
            let started = Instant::now();
            let found = searcher.find_providers(key, LOOKUP, 1).await;
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].endpoint_id(), Some(secret(11).public()));
            assert_eq!(found[0].record.addrs, provider_addrs());
            assert_eq!(found[0].responder, provider_dht);
            assert!(started.elapsed() < LOOKUP);
            assert!(!stores(entry, key, provider_dht));
            (nodes, provider_dht, provider, searcher)
        }

        /// `DGWHO1` shares the DHT socket with KRPC; a remote source is rate
        /// limited, this host is not.
        #[tokio::test(flavor = "multi_thread")]
        async fn whoami_on_dht_socket_keeps_krpc_working() {
            let listen = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0);
            let dead = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 1);
            let whoami = responder(12, vec!["127.0.0.1:4000".parse().unwrap()]);
            let node = MainlineBackend::bind(listen, &[dead], Some(whoami))
                .await
                .unwrap();
            let dht = node.listen_addr();
            assert!(raw_query(dht, &ping()).is_some());
            for _ in 0..2 * WHOAMI_QUERIES_PER_MINUTE {
                let answer = query_whoami(dht, WHOAMI_TIMEOUT).await.unwrap();
                assert_eq!(answer.endpoint_id(), Some(secret(12).public()));
                assert!(raw_query(dht, &ping()).is_some(), "KRPC keeps answering");
            }
            // A request shorter than its padded length gets no answer, even
            // one long enough for it; the earlier magic neither.
            let request = whoami::request(&[1; 16]);
            assert!(raw_query(dht, &request[..64]).is_none());
            assert!(raw_query(dht, &request[..whoami::REQUEST_BYTES - 1]).is_none());
            assert!(raw_query(dht, &[b"GPWHO2".as_slice(), &[0; 1100]].concat()).is_none());
            assert!(raw_query(dht, &ping()).is_some());
        }

        /// A KRPC node on a plain socket: answers every query with its id, a
        /// token and itself as the only node, and counts `announce_peer`.
        fn counting_node(id: [u8; 20]) -> (SocketAddr, Arc<std::sync::atomic::AtomicUsize>) {
            let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let addr = socket.local_addr().unwrap();
            (addr, answering_node(socket, id))
        }

        /// [`counting_node`] on a socket that is bound already: it answers
        /// from now on.
        pub(crate) fn answering_node(
            socket: UdpSocket,
            id: [u8; 20],
        ) -> Arc<std::sync::atomic::AtomicUsize> {
            socket
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let addr = socket.local_addr().unwrap();
            let announces = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let counter = announces.clone();
            std::thread::spawn(move || {
                let mut node = id.to_vec();
                node.extend_from_slice(&Ipv4Addr::LOCALHOST.octets());
                node.extend_from_slice(&addr.port().to_be_bytes());
                let mut buffer = [0u8; 2048];
                while let Ok((length, from)) = socket.recv_from(&mut buffer) {
                    let query = &buffer[..length];
                    if query.windows(13).any(|window| window == b"announce_peer") {
                        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    // "1:t<len>:<tid>" is the last key before "1:y".
                    let Some(at) = query.windows(3).rposition(|window| window == b"1:t") else {
                        continue;
                    };
                    let tid = &query[at + 3..];
                    let colon = tid.iter().position(|byte| *byte == b':').unwrap();
                    let length: usize =
                        std::str::from_utf8(&tid[..colon]).unwrap().parse().unwrap();
                    let tid = &tid[..colon + 1 + length];
                    let reply = [
                        b"d1:rd2:id20:".as_slice(),
                        &id,
                        b"5:nodes26:",
                        &node,
                        b"5:token2:tke1:t",
                        tid,
                        b"1:y1:re",
                    ]
                    .concat();
                    let _ = socket.send_to(&reply, from);
                }
            });
            announces
        }

        /// A KRPC node on a plain loopback socket with the id `id`: it answers
        /// every query with itself as the only node and a token, and
        /// `get_peers` also with `values` as the peers of whatever key is
        /// asked for. With an id near a key
        /// it is the one server that names invented addresses there. (The
        /// nodes of the library keep one announce per IP: on loopback they
        /// cannot hold a hundred.)
        pub(crate) fn poisoning_node(id: [u8; 20], values: &[SocketAddr]) -> SocketAddr {
            let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(120)))
                .unwrap();
            let addr = socket.local_addr().unwrap();
            let compact = |addr: &SocketAddr| match addr {
                SocketAddr::V4(addr) => {
                    [&addr.ip().octets()[..], &addr.port().to_be_bytes()].concat()
                }
                SocketAddr::V6(_) => panic!("an IPv4 network"),
            };
            let mut answer = [b"d1:rd2:id20:".as_slice(), &id, b"5:nodes26:", &id].concat();
            answer.extend(compact(&addr));
            answer.extend_from_slice(b"5:token2:tk");
            let mut peers = [answer.as_slice(), b"6:valuesl"].concat();
            for value in values {
                peers.extend_from_slice(b"6:");
                peers.extend(compact(value));
            }
            peers.extend_from_slice(b"e");
            std::thread::spawn(move || {
                let mut buffer = [0u8; 2048];
                while let Ok((length, from)) = socket.recv_from(&mut buffer) {
                    let query = &buffer[..length];
                    // "1:t<len>:<tid>" is the last key before "1:y".
                    let Some(at) = query.windows(3).rposition(|window| window == b"1:t") else {
                        continue;
                    };
                    let tid = &query[at + 3..];
                    let Some(colon) = tid.iter().position(|byte| *byte == b':') else {
                        continue;
                    };
                    let length = std::str::from_utf8(&tid[..colon]).ok();
                    let Some(length) = length.and_then(|length| length.parse::<usize>().ok())
                    else {
                        continue;
                    };
                    let Some(tid) = tid.get(..colon + 1 + length) else {
                        continue;
                    };
                    let asked_peers = query.windows(9).any(|window| window == b"get_peers");
                    let answer = if asked_peers { &peers } else { &answer };
                    let reply = [answer.as_slice(), b"e1:t", tid, b"1:y1:re"].concat();
                    let _ = socket.send_to(&reply, from);
                }
            });
            addr
        }

        /// Policy §5 on a loopback DHT: one node names a hundred addresses for
        /// a key, and a pass of the search takes eight of them — the vendored
        /// layer tells which node answered with each (`get_peers_from`).
        /// Without that every one was a candidate, asked eight at once.
        #[tokio::test(flavor = "multi_thread")]
        async fn a_hundred_addresses_of_one_responder_do_not_fill_a_pass() {
            use crate::candidates::CANDIDATES_PER_RESPONDER;
            let key = content_key(&[61; 32]);
            // The named addresses: sockets of this host that never answer.
            let silent = (0..100)
                .map(|_| UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap())
                .collect::<Vec<_>>();
            let named = silent.iter().map(|socket| socket.local_addr().unwrap());
            let mut near = key;
            near[19] ^= 0x40;
            // The whole network of the searcher is this one node.
            let node = poisoning_node(near, &named.collect::<Vec<_>>());
            let listen = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0);
            let searcher = MainlineBackend::bind(listen, &[node], None).await.unwrap();
            let _found = searcher.search(key, Vec::new());
            // Who was asked "who are you" so far.
            let mut asked = vec![false; silent.len()];
            let count = |asked: &mut Vec<bool>| {
                for (socket, asked) in silent.iter().zip(asked.iter_mut()) {
                    socket.set_nonblocking(true).unwrap();
                    let mut datagram = [0u8; 2048];
                    while let Ok((length, _)) = socket.recv_from(&mut datagram) {
                        *asked |= datagram[..length].starts_with(whoami::MAGIC);
                    }
                }
                asked.iter().filter(|asked| **asked).count()
            };
            let started = Instant::now();
            while count(&mut asked) == 0 {
                assert!(started.elapsed() < LOOKUP, "the node was never asked");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            // Three more rounds of eight questions would fit in this time.
            tokio::time::sleep(3 * WHOAMI_TIMEOUT + Duration::from_secs(1)).await;
            assert_eq!(count(&mut asked), CANDIDATES_PER_RESPONDER);
        }

        /// The re-announce period comes from `DhtConfig::announce_interval`.
        #[tokio::test(flavor = "multi_thread")]
        async fn announce_interval_comes_from_config() {
            let key = [9u8; 20];
            let mut near = key;
            near[19] ^= 1;
            let start = |interval: Option<Duration>| async move {
                let (node, announces) = counting_node(near);
                let dht = librqbit_dht::DhtBuilder::with_config(librqbit_dht::DhtConfig {
                    listen_addr: Some(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0)),
                    bootstrap_addrs: Some(vec![node.to_string()]),
                    announce_interval: interval,
                    ..Default::default()
                })
                .await
                .unwrap();
                let stream = dht.get_peers(librqbit_dht::Id20::new(key), Some(1));
                (dht, stream, announces)
            };
            // One root node: librqbit waits interval / 8 between rounds.
            let fast = start(Some(Duration::from_millis(800))).await;
            let default = start(None).await;
            tokio::time::sleep(Duration::from_secs(4)).await;
            let fast = fast.2.load(std::sync::atomic::Ordering::SeqCst);
            let default = default.2.load(std::sync::atomic::Ordering::SeqCst);
            assert!(fast >= 8, "configured interval: {fast} announces");
            assert!(default <= 2, "default 60 s interval: {default} announces");
            assert_eq!(ANNOUNCE_INTERVAL, Duration::from_secs(15 * 60));
        }

        /// Vendor patch (BEP 5): a querying node enters the routing table
        /// only after it answers our ping; one that never answers stays out.
        #[tokio::test(flavor = "multi_thread")]
        async fn querying_node_enters_table_only_after_ping() {
            let host = IpAddr::from(Ipv4Addr::LOCALHOST);
            let dead = SocketAddr::new(host, 1);
            let node = librqbit_dht::DhtBuilder::with_config(librqbit_dht::DhtConfig {
                listen_addr: Some(SocketAddr::new(host, 0)),
                bootstrap_addrs: Some(vec![dead.to_string()]),
                ..Default::default()
            })
            .await
            .unwrap();
            let nodes = [node];
            let silent = UdpSocket::bind(SocketAddr::new(host, 0)).unwrap();
            silent
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            silent.send_to(&ping(), nodes[0].listen_addr()).unwrap();
            // The node answers and pings back; the silent socket never answers.
            let mut pinged = false;
            for _ in 0..2 {
                let mut buffer = [0u8; 2048];
                let (length, _) = silent.recv_from(&mut buffer).expect("node replies");
                pinged |= buffer[..length]
                    .windows(6)
                    .any(|window| window == b"4:ping");
            }
            assert!(pinged, "node verifies the sender with a ping");

            let answering = librqbit_dht::DhtBuilder::with_config(librqbit_dht::DhtConfig {
                listen_addr: Some(SocketAddr::new(host, 0)),
                bootstrap_addrs: Some(vec![nodes[0].listen_addr().to_string()]),
                ..Default::default()
            })
            .await
            .unwrap();
            let verified = async {
                while !in_tables(&nodes, answering.listen_addr()) {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(10), verified)
                .await
                .expect("a node that answers the ping is added");
            assert!(!in_tables(&nodes, silent.local_addr().unwrap()));
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn invisible_not_discoverable() {
            let (nodes, provider_dht, mut provider, mut searcher) =
                multi_hop_lookup(Ipv4Addr::LOCALHOST.into()).await;
            let invisible = searcher.listen_addr();
            assert!(raw_query(nodes[0].listen_addr(), &ping()).is_some());
            assert!(raw_query(invisible, &ping()).is_none());
            let short = Duration::from_millis(500);
            assert!(query_whoami(invisible, short).await.is_err());
            assert!(in_tables(&nodes, provider_dht));
            assert!(!in_tables(&nodes, invisible));
            assert!(!searcher.contacts().is_empty(), "a snapshot of contacts");
            // The entry node answered the lookup a moment ago.
            let entry = nodes[0].listen_addr();
            let answers = searcher.answers();
            let answered = answers.iter().find(|(addr, _)| *addr == entry);
            assert!(
                answered.is_some_and(|(_, ago)| ago.is_some_and(|ago| ago < LOOKUP * 4)),
                "{answers:?}"
            );

            let hidden = content_key(&[30; 32]);
            assert!(searcher.announce(hidden).is_err());
            assert!(provider
                .find_providers(hidden, Duration::from_secs(3), 1)
                .await
                .is_empty());
            // `Unannounce`: the announce stops at once.
            let key = content_key(&[20; 32]);
            assert!(provider.announces.contains_key(&key));
            provider.unannounce(key);
            assert!(provider.announces.is_empty());
        }

        /// IPv6 loopback network; the provider record carries both stacks.
        #[tokio::test(flavor = "multi_thread")]
        async fn ipv6_dual_stack_discovery() {
            let (_, provider_dht, _, searcher) = multi_hop_lookup(Ipv6Addr::LOCALHOST.into()).await;
            assert!(provider_dht.is_ipv6() && searcher.listen_addr().is_ipv6());
        }
    }

    /// A single spammer hitting its per-source cap must not consume the
    /// node-wide `WHOAMI_ANSWERS_PER_SECOND` budget, while a spoofed-source
    /// flood stops at `WHOAMI_ANSWERS_PER_SECOND`.
    #[test]
    fn whoami_limiter_single_spammer_does_not_exhaust_node_budget() {
        let mut limiter = WhoamiLimiter::default();
        let now = Instant::now();
        let spammer: IpAddr = "198.51.100.5".parse().unwrap();
        let admitted_spam = (0..(WHOAMI_ANSWERS_PER_SECOND + 500))
            .filter(|_| limiter.admit(spammer, now))
            .count();
        assert_eq!(admitted_spam, WHOAMI_QUERIES_PER_MINUTE as usize);
        let honest: IpAddr = "203.0.113.7".parse().unwrap();
        assert!(
            limiter.admit(honest, now),
            "honest source stays admitted after single-IP spam"
        );
        let remaining = (0..(WHOAMI_ANSWERS_PER_SECOND + 500))
            .filter(|i| limiter.admit(IpAddr::V4((0x0b00_0000 + i).into()), now))
            .count();
        assert_eq!(
            remaining,
            (WHOAMI_ANSWERS_PER_SECOND - WHOAMI_QUERIES_PER_MINUTE - 1) as usize
        );
        assert!(limiter.admit("127.0.0.1".parse().unwrap(), now));
    }
}
