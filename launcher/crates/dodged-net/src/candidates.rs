//! Candidate providers (reference launcher policy §5).
//!
//! - **A search** asks the DHT candidates of a release root in random order,
//!   in passes: at most [`MAX_DHT_CANDIDATES`] a pass, two per IPv4 /24 and
//!   IPv6 /48, [`CANDIDATES_PER_RESPONDER`] from the DHT nodes of one such
//!   network, global unicast addresses with a port only ([`CandidateSet`]).
//! - **A download** names the roots of its release, the current one and the
//!   previous ones of the game. Each root is searched once for the downloads
//!   of that release, for [`ROOT_LOOKUP_FRESH`] at a time; what a search
//!   finds serves them at once. A round without verified progress searches
//!   again, without the providers that sent nothing.
//! - **A download fails for its sources by time**: no verified byte for the
//!   patience of the role, however many rounds that took.
//! - **A provider** is reached at the IP that answered `DGWHO1`; the other
//!   addresses of its record are used after it sent verified bytes. The
//!   relay of its record is used only when it is in this client's own list.
//!   A seeder named by an open node ([`crate::peers`]) has no address: it
//!   is reached by its key through that relay.
//! - The providers that sent verified bytes of a release before
//!   (`state/net/providers.json`) are the first a search of its root asks.
//! - Providers of other releases found in the session, and the cached ones
//!   by their saved addresses, are only a fallback for a download that has
//!   nobody after [`FALLBACK_AFTER`]: provider health is shared by the
//!   session, so a provider asked for an object it lacks would be deferred
//!   for the downloads it does serve.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    hash::{BuildHasher, RandomState},
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use iroh::{EndpointAddr, EndpointId, RelayUrl};
use serde::{Deserialize, Serialize};

use crate::{is_global_unicast, DirectPeer, PackVerifiedPiece, Provider};

/// A request naming fewer usable peers looks providers up.
pub(crate) const DHT_WANTED_PEERS: usize = 8;
/// Providers kept for a root; the oldest gives way to a new one.
const ROOT_PROVIDERS: usize = MAX_DHT_CANDIDATES;
/// Relay-only records kept for a root at most: zero-cost relay-only records
/// never evict direct or confirmed providers (R2M-3).
const MAX_RELAY_PROVIDERS: usize = 64;
/// DHT candidates of one pass of a search asked by `DGWHO1` at most.
pub const MAX_DHT_CANDIDATES: usize = 256;
/// Candidates of one IPv4 /24 or IPv6 /48 in one pass.
const CANDIDATES_PER_NETWORK: usize = 2;
/// Candidates one pass takes from the answers of the DHT nodes of one
/// IPv4 /24 or IPv6 /48: filling a pass takes nodes in 32 networks.
pub(crate) const CANDIDATES_PER_RESPONDER: usize = 8;
/// A search of a root lasts this long; a download that still wants sources
/// then starts a new one, which asks the known providers first.
pub(crate) const ROOT_LOOKUP_FRESH: Duration = Duration::from_secs(5 * 60);
/// A download without a source for this long takes the fallback providers.
pub(crate) const FALLBACK_AFTER: Duration = Duration::from_secs(5);
/// Roots and providers per root kept in `state/net/providers.json`.
const CACHED_ROOTS: usize = 200;
const CACHED_PROVIDERS_PER_ROOT: usize = 8;
/// How many consecutive zero-byte rounds a busy (`ERR_LIMIT`) provider may
/// extend patience before the download times out anyway: an honest busy
/// seeder gets extra rounds to free a slot, while a malicious peer answering
/// `ERR_LIMIT` forever cannot pin a download slot indefinitely.
pub(crate) const MAX_BUSY_EXTENSIONS: u32 = 3;

/// DHT candidates of one pass of a search.
pub(crate) struct CandidateSet {
    /// A local test network: its DHT is bound to loopback, and so are its
    /// candidates.
    local: bool,
    seen: HashSet<SocketAddr>,
    per_network: HashMap<IpAddr, usize>,
    /// By [`responder`].
    per_responder: HashMap<SocketAddr, usize>,
    admitted: usize,
    pending: Vec<SocketAddr>,
    random: RandomState,
    taken: u64,
}

impl CandidateSet {
    /// Candidates of a lookup; `local` when its DHT node is bound to
    /// loopback (a local test network).
    pub(crate) fn new(local: bool) -> Self {
        Self {
            local,
            seen: HashSet::new(),
            per_network: HashMap::new(),
            per_responder: HashMap::new(),
            admitted: 0,
            pending: Vec::new(),
            random: RandomState::new(),
            taken: 0,
        }
    }

    /// Whether `peer` may be asked at all: a global unicast address with a
    /// port (an announce must not make the client send `DGWHO1` into a
    /// private network); in a local test network a loopback one instead.
    pub(crate) fn reachable(&self, peer: SocketAddr) -> bool {
        let ip = peer.ip().to_canonical();
        peer.port() != 0
            && match self.local {
                true => ip.is_loopback(),
                false => is_global_unicast(ip),
            }
    }

    /// Takes `peer`, named by the DHT node `from`, unless it is not
    /// [`Self::reachable`], it was offered in this pass before, its network
    /// has [`CANDIDATES_PER_NETWORK`] already, the network of `from` gave
    /// [`CANDIDATES_PER_RESPONDER`] already or the pass is full. Loopback
    /// candidates (a local test network) have no network limit, and a
    /// loopback node counts by itself ([`responder`]). A candidate no node
    /// answered with (`None`) has only the other limits.
    pub(crate) fn offer(&mut self, peer: SocketAddr, from: Option<SocketAddr>) -> bool {
        let peer = SocketAddr::new(peer.ip().to_canonical(), peer.port());
        if !self.reachable(peer) || self.full() || self.seen.contains(&peer) {
            return false;
        }
        let from = from.map(responder);
        let given = from.and_then(|from| self.per_responder.get(&from).copied());
        if given.unwrap_or(0) >= CANDIDATES_PER_RESPONDER {
            return false;
        }
        self.seen.insert(peer);
        if !peer.ip().is_loopback() {
            let count = self.per_network.entry(network(peer.ip())).or_default();
            if *count >= CANDIDATES_PER_NETWORK {
                return false;
            }
            *count += 1;
        }
        if let Some(from) = from {
            *self.per_responder.entry(from).or_default() += 1;
        }
        self.admitted += 1;
        self.pending.push(peer);
        true
    }

    /// The next pass: its limits start again; what is still to ask stays.
    pub(crate) fn next_pass(&mut self) {
        self.seen.clear();
        self.per_network.clear();
        self.per_responder.clear();
        self.admitted = 0;
    }

    /// A random candidate not asked yet.
    pub(crate) fn take_random(&mut self) -> Option<SocketAddr> {
        if self.pending.is_empty() {
            return None;
        }
        self.taken += 1;
        let index = self.random.hash_one(self.taken) as usize % self.pending.len();
        Some(self.pending.swap_remove(index))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// [`MAX_DHT_CANDIDATES`] taken in this pass: further announces are
    /// dropped.
    pub(crate) fn full(&self) -> bool {
        self.admitted >= MAX_DHT_CANDIDATES
    }
}

/// Whose answers count together as one responder's: the DHT nodes of one
/// network, whatever their ports. In a local test network every node is
/// this host, so a loopback node counts by its own socket.
fn responder(from: SocketAddr) -> SocketAddr {
    let ip = from.ip().to_canonical();
    match ip.is_loopback() {
        true => SocketAddr::new(ip, from.port()),
        false => SocketAddr::new(network(ip), 0),
    }
}

/// The /24 of an IPv4 address, the /48 of an IPv6 address; an IPv4-mapped
/// IPv6 address is the IPv4 one.
pub(crate) fn network(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V4(ip) => IpAddr::V4((u32::from(ip) & 0xffff_ff00).into()),
        IpAddr::V6(ip) => IpAddr::V6((u128::from(ip) & !((1u128 << 80) - 1)).into()),
    }
}

/// Providers of a root, oldest first, and the start of its last search,
/// the `serial`-th of the session.
#[derive(Debug)]
struct RootLookup {
    at: Instant,
    serial: u64,
    providers: Vec<EndpointId>,
}

/// A provider that sent verified bytes, kept between sessions.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Cached {
    endpoint_id: [u8; 32],
    addrs: Vec<SocketAddr>,
    /// The DHT socket that answered `DGWHO1`: a search asks it first.
    /// Absent in older files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    responder: Option<SocketAddr>,
}

/// Providers of the role session and, per download, the providers excluded
/// after a round without progress.
#[derive(Debug, Default)]
pub(crate) struct Candidates {
    /// The relay list of this client: the relay of a provider's record is
    /// used only when it is one of them.
    relays: Vec<RelayUrl>,
    roots: HashMap<[u8; 32], RootLookup>,
    /// Searches started in the session.
    lookups: u64,
    /// The providers found in the session, each by its latest record; a
    /// record with addresses is not replaced by one without (a registered
    /// record of the same node): the node stays reachable directly.
    seen: HashMap<EndpointId, Provider>,
    /// Providers that sent verified bytes: reached at every address.
    delivered: HashSet<EndpointId>,
    /// Providers found by the session's searches, oldest first.
    known: Vec<EndpointId>,
    downloads: HashMap<u64, Download>,
    cache: BTreeMap<[u8; 32], Vec<Cached>>,
    cache_path: Option<PathBuf>,
    cache_changed: bool,
    last_saved: Option<Instant>,
}

/// What the session keeps about an unfinished download.
#[derive(Debug)]
struct Download {
    /// When it began or last had verified bytes, or a bounded busy extension:
    /// its patience counts from here.
    since: Instant,
    /// Consecutive zero-byte rounds whose patience was extended for `busy`.
    busy_extensions: u32,
    /// Providers of its failed rounds that sent nothing.
    excluded: HashSet<EndpointId>,
    /// Searches started before its last failed round: the next round wants
    /// a later one.
    lookups: u64,
}

/// One provider of a finished download for `Event::Delivered`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeliveredBy {
    pub(crate) endpoint_id: EndpointId,
    pub(crate) bytes: u64,
    pub(crate) tip_wallet: Option<[u8; 32]>,
}

impl Candidates {
    /// A new role session with the relay list `relays`: nothing found yet;
    /// the providers that sent verified bytes before come from
    /// `state_root/providers.json`.
    pub(crate) fn open(state_root: &Path, relays: Vec<RelayUrl>) -> Self {
        let path = state_root.join("providers.json");
        let saved: Vec<([u8; 32], Vec<Cached>)> = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let cache = saved.into_iter().take(CACHED_ROOTS).collect();
        Self {
            relays,
            cache,
            cache_path: Some(path),
            ..Self::default()
        }
    }

    /// Whether download `request_id` looks providers up: always, unless its
    /// object is complete locally or the request names enough usable peers.
    pub(crate) fn wants_lookup(
        &self,
        request_id: u64,
        request: &[DirectPeer],
        local_complete: bool,
    ) -> bool {
        let usable = request
            .iter()
            .filter(|peer| !self.is_excluded(request_id, peer.id))
            .count();
        !local_complete && usable < DHT_WANTED_PEERS
    }

    /// Roots of `roots` without a fresh search. A round after a failed one
    /// wants a search started after it.
    pub(crate) fn roots_to_look_up(&self, request_id: u64, roots: &[[u8; 32]]) -> Vec<[u8; 32]> {
        let before = self
            .downloads
            .get(&request_id)
            .map_or(0, |download| download.lookups);
        let mut wanted = Vec::new();
        for root in roots {
            let fresh = self.roots.get(root).is_some_and(|lookup| {
                lookup.at.elapsed() < ROOT_LOOKUP_FRESH && lookup.serial > before
            });
            if !fresh && !wanted.contains(root) {
                wanted.push(*root);
            }
        }
        wanted
    }

    /// A search of `root` starts: the root is fresh from now on, and what
    /// its earlier searches found stays.
    pub(crate) fn search_started(&mut self, root: [u8; 32]) {
        self.lookups += 1;
        let providers = self.roots.remove(&root).map(|lookup| lookup.providers);
        let lookup = RootLookup {
            at: Instant::now(),
            serial: self.lookups,
            providers: providers.unwrap_or_default(),
        };
        self.roots.insert(root, lookup);
    }

    /// The search of `root` was stopped before its time, when no download
    /// wanted it: the next download of the root searches again.
    pub(crate) fn search_stopped(&mut self, root: &[u8; 32]) {
        if let Some(lookup) = self.roots.get_mut(root) {
            lookup.serial = 0;
        }
    }

    /// The DHT sockets a search of `root` asks first: of the providers that
    /// sent verified bytes of the release in earlier sessions, and of the
    /// ones its earlier searches found.
    pub(crate) fn known_responders(&self, root: &[u8; 32]) -> Vec<SocketAddr> {
        let cached = self.cache.get(root).into_iter().flatten();
        let cached = cached.filter_map(|cached| cached.responder);
        let found = self.roots.get(root).into_iter();
        let found = found
            .flat_map(|lookup| lookup.providers.iter())
            .filter_map(|id| self.seen.get(id))
            .filter(|provider| !provider.record.addrs.is_empty())
            .map(|provider| provider.responder);
        let mut responders = Vec::new();
        for responder in cached.chain(found) {
            if !responders.contains(&responder) {
                responders.push(responder);
            }
        }
        responders
    }

    /// Remembers a provider a search of `root` found; of more than
    /// [`ROOT_PROVIDERS`] the oldest gives way to a new one, except that
    /// relay-only records stay within [`MAX_RELAY_PROVIDERS`] and never evict
    /// direct or confirmed providers.
    pub(crate) fn learn(&mut self, root: [u8; 32], provider: Provider) {
        let Some(id) = provider.endpoint_id() else {
            return;
        };
        let incoming_direct = !provider.record.addrs.is_empty();
        let seen_direct =
            self.delivered.contains(&id) || self.seen.get(&id).is_some_and(|p| !p.record.addrs.is_empty());
        let is_direct = |seen: &HashMap<EndpointId, Provider>, delivered: &HashSet<EndpointId>, peer: &EndpointId| {
            delivered.contains(peer)
                || seen.get(peer).is_some_and(|p| !p.record.addrs.is_empty())
        };
        let serial = self.lookups;
        let lookup = self.roots.entry(root).or_insert_with(|| RootLookup {
            at: Instant::now(),
            serial,
            providers: Vec::new(),
        });
        if !lookup.providers.contains(&id) {
            let direct = incoming_direct || seen_direct;
            let relay_pos = lookup
                .providers
                .iter()
                .position(|peer| !is_direct(&self.seen, &self.delivered, peer));
            if !direct {
                let relay_count = lookup
                    .providers
                    .iter()
                    .filter(|peer| !is_direct(&self.seen, &self.delivered, peer))
                    .count();
                if relay_count >= MAX_RELAY_PROVIDERS || lookup.providers.len() >= ROOT_PROVIDERS {
                    if let Some(pos) = relay_pos {
                        lookup.providers.remove(pos);
                    } else {
                        return;
                    }
                }
            } else if lookup.providers.len() >= ROOT_PROVIDERS {
                let victim = relay_pos
                    .or_else(|| {
                        lookup
                            .providers
                            .iter()
                            .position(|peer| !self.delivered.contains(peer))
                    })
                    .unwrap_or(0);
                lookup.providers.remove(victim);
            }
            lookup.providers.push(id);
        }
        let Some(seen) = self.seen.get_mut(&id) else {
            self.seen.insert(id, provider);
            self.known.push(id);
            return;
        };
        if incoming_direct || seen.record.addrs.is_empty() {
            *seen = provider;
        }
    }

    /// How `id` is reached: at the responder's IP, or at every address of
    /// its record once it sent verified bytes.
    fn peer(&self, id: EndpointId) -> Option<DirectPeer> {
        let provider = self.seen.get(&id)?;
        let addr = if self.delivered.contains(&id) {
            provider.full_addr(&self.relays)
        } else {
            provider.responder_addr(&self.relays)
        };
        addr.map(DirectPeer::new)
    }

    /// Providers of one round of `request_id`: the request's and the ones
    /// found for its roots, or, when that leaves nobody and `fallback` is
    /// set, the session's and the cached ones. None twice, none banned or
    /// excluded from this download.
    pub(crate) fn select(
        &self,
        request_id: u64,
        roots: &[[u8; 32]],
        request: Vec<DirectPeer>,
        fallback: bool,
        banned: impl Fn(EndpointId) -> bool,
    ) -> Vec<DirectPeer> {
        let usable = |peer: &DirectPeer| !banned(peer.id) && !self.is_excluded(request_id, peer.id);
        let found = roots
            .iter()
            .filter_map(|root| self.roots.get(root))
            .flat_map(|lookup| lookup.providers.iter())
            .filter_map(|id| self.peer(*id));
        let mut peers = Vec::<DirectPeer>::new();
        let add = |peers: &mut Vec<DirectPeer>, peer: DirectPeer| {
            if usable(&peer) && !peers.iter().any(|chosen| chosen.id == peer.id) {
                peers.push(peer);
            }
        };
        for peer in request.into_iter().chain(found) {
            add(&mut peers, peer);
        }
        if peers.is_empty() && fallback {
            let session = self.known.iter().filter_map(|id| self.peer(*id));
            let cached = roots
                .iter()
                .filter_map(|root| self.cache.get(root))
                .flatten()
                .filter_map(Cached::peer);
            for peer in session.chain(cached) {
                add(&mut peers, peer);
            }
        }
        // Prefer directly reachable peers ahead of relay-only peers while
        // preserving the relative order within each group.
        peers.sort_by_key(|peer| peer.addr.ip_addrs().next().is_none());
        peers
    }

    /// Download `request_id` is asked for: its patience counts from now,
    /// unless the session knows it already.
    pub(crate) fn begin(&mut self, request_id: u64) {
        self.downloads
            .entry(request_id)
            .or_insert_with(|| Download {
                since: Instant::now(),
                busy_extensions: 0,
                excluded: HashSet::new(),
                lookups: 0,
            });
    }

    /// How long `request_id` has been without verified bytes.
    pub(crate) fn waited(&self, request_id: u64) -> Duration {
        self.downloads
            .get(&request_id)
            .map_or(Duration::ZERO, |download| download.since.elapsed())
    }

    /// `request_id` received verified bytes: its patience and busy budget
    /// start again.
    pub(crate) fn progressed(&mut self, request_id: u64) {
        if let Some(download) = self.downloads.get_mut(&request_id) {
            download.since = Instant::now();
            download.busy_extensions = 0;
        }
    }

    /// A zero-byte round hit a busy (`ERR_LIMIT`) provider: extend patience
    /// at most [`MAX_BUSY_EXTENSIONS`] consecutive times so a malicious peer
    /// cannot hang a download forever.
    pub(crate) fn busy_waited(&mut self, request_id: u64) {
        if let Some(download) = self.downloads.get_mut(&request_id) {
            if download.busy_extensions < MAX_BUSY_EXTENSIONS {
                download.busy_extensions += 1;
                download.since = Instant::now();
            }
        }
    }

    /// A round of `request_id` ended without the object for its sources:
    /// the ones that sent nothing (`silent`) are excluded from the download
    /// and forgotten by the session, and its next round wants a new search.
    pub(crate) fn round_failed(&mut self, request_id: u64, silent: &[EndpointId]) {
        self.known.retain(|id| !silent.contains(id));
        self.begin(request_id);
        let lookups = self.lookups;
        if let Some(download) = self.downloads.get_mut(&request_id) {
            download.excluded.extend(silent.iter().copied());
            download.lookups = lookups;
        }
    }

    /// The end of a round of a download: the providers that sent its
    /// verified `pieces` are reached at every address from now on and kept
    /// for later sessions under the release root. Returns them for
    /// `Event::Delivered`.
    pub(crate) fn delivered(
        &mut self,
        roots: &[[u8; 32]],
        pieces: &[PackVerifiedPiece],
    ) -> Vec<DeliveredBy> {
        let mut bytes = BTreeMap::<EndpointId, u64>::new();
        for piece in pieces {
            *bytes.entry(piece.peer_id).or_default() += piece.end - piece.start;
        }
        let prev_root_cache = roots
            .first()
            .and_then(|root| self.cache.get(root).cloned());
        let mut delivered = Vec::new();
        for (id, bytes) in bytes {
            self.delivered.insert(id);
            let provider = self.seen.get(&id);
            delivered.push(DeliveredBy {
                endpoint_id: id,
                bytes,
                tip_wallet: provider.and_then(|provider| provider.record.tip_wallet),
            });
            // A seeder known only by its relay has no address to keep.
            let provider = provider.filter(|provider| !provider.record.addrs.is_empty());
            let (Some(root), Some(provider)) = (roots.first(), provider) else {
                continue;
            };
            let cached = Cached {
                endpoint_id: *id.as_bytes(),
                addrs: provider.record.addrs.clone(),
                responder: Some(provider.responder),
            };
            let list = self.cache.entry(*root).or_default();
            list.retain(|other| other.endpoint_id != cached.endpoint_id);
            list.insert(0, cached);
            list.truncate(CACHED_PROVIDERS_PER_ROOT);
        }
        if let Some(root) = roots.first() {
            if self.cache.get(root) != prev_root_cache.as_ref() {
                self.cache_changed = true;
            }
        }
        // Beyond the bound a root other than this one is dropped.
        while self.cache.len() > CACHED_ROOTS {
            let Some(other) = self.cache.keys().find(|root| Some(*root) != roots.first()) else {
                break;
            };
            let other = *other;
            self.cache.remove(&other);
            self.cache_changed = true;
        }
        delivered
    }

    /// Writes `state/net/providers.json` if it changed
    /// ([`dodged_package::replace_file`]).
    pub(crate) fn save(&mut self) -> anyhow::Result<()> {
        let (true, Some(path)) = (self.cache_changed, self.cache_path.as_ref()) else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let entries = self.cache.iter().collect::<Vec<_>>();
        dodged_package::replace_file(path, &serde_json::to_vec(&entries)?)?;
        self.cache_changed = false;
        self.last_saved = Some(Instant::now());
        Ok(())
    }

    /// Coalesces `providers.json` flushes during rapid multi-object downloads
    /// so sequential pack completions do not trigger per-pack fsyncs.
    pub(crate) fn save_if_due(&mut self, min_interval: Duration) -> anyhow::Result<()> {
        if !self.cache_changed {
            return Ok(());
        }
        if self
            .last_saved
            .is_some_and(|at| at.elapsed() < min_interval)
        {
            return Ok(());
        }
        self.save()
    }

    /// `request_id` ended: completed, failed or cancelled.
    pub(crate) fn finish(&mut self, request_id: u64) {
        self.downloads.remove(&request_id);
    }

    fn is_excluded(&self, request_id: u64, peer: EndpointId) -> bool {
        self.downloads
            .get(&request_id)
            .is_some_and(|download| download.excluded.contains(&peer))
    }
}

impl Cached {
    fn peer(&self) -> Option<DirectPeer> {
        let id = EndpointId::from_bytes(&self.endpoint_id).ok()?;
        let addrs = self.addrs.iter().copied().map(iroh::TransportAddr::Ip);
        Some(DirectPeer::new(EndpointAddr::from_parts(id, addrs)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::WhoamiRecord;
    use iroh::SecretKey;

    fn id(seed: u8) -> EndpointId {
        SecretKey::from_bytes(&[seed; 32]).public()
    }

    /// An IPv4-mapped address is in the network of its IPv4 address,
    /// whoever calls: the rule is in `network` alone.
    #[test]
    fn a_mapped_address_is_in_its_ipv4_network() {
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        assert_eq!(network(ip("::ffff:203.0.113.7")), ip("203.0.113.0"));
        assert_eq!(network(ip("203.0.113.200")), ip("203.0.113.0"));
        assert_eq!(network(ip("2001:db8:1:2::1")), ip("2001:db8:1::"));
    }

    fn provider(seed: u8) -> Provider {
        let responder = SocketAddr::from(([127, 0, 0, 1], 6000 + u16::from(seed)));
        Provider {
            record: WhoamiRecord {
                endpoint_id: *id(seed).as_bytes(),
                nonce: [0; 16],
                addrs: vec![
                    SocketAddr::from(([127, 0, 0, 1], 4000 + u16::from(seed))),
                    SocketAddr::from(([127, 0, 0, 2], 4000 + u16::from(seed))),
                ],
                tip_wallet: Some([seed; 32]),
                relay_url: Some("https://relay.example./".into()),
            },
            responder,
        }
    }

    fn peer(seed: u8) -> DirectPeer {
        let addr = SocketAddr::from(([127, 0, 0, 1], 4000 + u16::from(seed)));
        DirectPeer::new(EndpointAddr::new(id(seed)).with_ip_addr(addr))
    }

    fn ids(peers: &[DirectPeer]) -> Vec<EndpointId> {
        peers.iter().map(|peer| peer.id).collect()
    }

    const NOT_BANNED: fn(EndpointId) -> bool = |_| false;
    const R1: [u8; 32] = [1; 32];
    const R2: [u8; 32] = [2; 32];

    /// N5: only a global unicast address with a port is asked; an announce of
    /// a private, loopback or link-local address would make the client send
    /// datagrams into its own network. A local test network asks loopback only.
    #[test]
    fn candidate_set_takes_only_public_addresses() {
        let mut set = CandidateSet::new(false);
        for refused in [
            "127.0.0.1:6881",
            "10.0.0.1:6881",
            "192.168.1.1:6881",
            "172.16.0.1:6881",
            "169.254.1.1:6881",
            "100.64.0.1:6881",
            "0.0.0.0:6881",
            "224.0.0.1:6881",
            "255.255.255.255:6881",
            "[::1]:6881",
            "[fe80::1]:6881",
            "[fc00::1]:6881",
            "[::ffff:192.168.1.1]:6881",
            "8.8.8.8:0",
        ] {
            assert!(!set.offer(refused.parse().unwrap(), None), "{refused}");
        }
        assert!(set.is_empty());
        assert!(set.offer("8.8.8.8:6881".parse().unwrap(), None));
        let mut local = CandidateSet::new(true);
        assert!(local.offer("127.0.0.1:6881".parse().unwrap(), None));
        assert!(!local.offer("127.0.0.1:0".parse().unwrap(), None));
        assert!(!local.offer("192.168.1.1:6881".parse().unwrap(), None));
        assert!(!local.offer("8.8.8.8:6881".parse().unwrap(), None));
    }

    /// Policy §5: two candidates per IPv4 /24 and IPv6 /48, 256 in a pass,
    /// none twice; loopback test networks are not limited.
    #[test]
    fn candidate_set_limits_networks_and_size() {
        let mut set = CandidateSet::new(false);
        assert!(set.offer("8.8.8.1:1".parse().unwrap(), None));
        assert!(!set.offer("8.8.8.1:1".parse().unwrap(), None), "twice");
        assert!(
            set.offer("[::ffff:8.8.8.2]:1".parse().unwrap(), None),
            "mapped IPv4"
        );
        assert!(
            !set.offer("8.8.8.3:1".parse().unwrap(), None),
            "third of a /24"
        );
        assert!(set.offer("8.8.9.1:1".parse().unwrap(), None));
        assert!(set.offer("[2a00:1450:1::1]:1".parse().unwrap(), None));
        assert!(set.offer("[2a00:1450:1:ffff::1]:1".parse().unwrap(), None));
        assert!(
            !set.offer("[2a00:1450:1:1::2]:1".parse().unwrap(), None),
            "third of a /48"
        );
        assert!(set.offer("[2a00:1450:2::1]:1".parse().unwrap(), None));
        let mut taken = HashSet::new();
        while let Some(peer) = set.take_random() {
            assert!(taken.insert(peer));
        }
        assert_eq!(taken.len(), 6);
        let mut local = CandidateSet::new(true);
        for port in 1..=10 {
            assert!(local.offer(SocketAddr::from(([127, 0, 0, 1], port)), None));
        }
        let mut set = CandidateSet::new(false);
        for index in 0..MAX_DHT_CANDIDATES as u32 + 10 {
            let network = 0x0800_0000 + (index << 8);
            set.offer(SocketAddr::from((network.to_be_bytes(), 1)), None);
        }
        assert!(set.full());
        assert_eq!(set.pending.len(), MAX_DHT_CANDIDATES);
        // The next pass takes as many again, the same addresses too.
        set.next_pass();
        assert!(!set.full());
        assert!(set.offer(SocketAddr::from(([8, 0, 0, 0], 1)), None));
    }

    /// Policy §5: the DHT nodes of one network name at most eight
    /// candidates of a pass, however many addresses they answer with and
    /// from however many ports; the candidates other nodes name are taken.
    #[test]
    fn candidate_set_limits_what_one_responder_names() {
        let invented =
            |index: u32| SocketAddr::from(((0x0900_0000 + (index << 8)).to_be_bytes(), 1));
        let mut set = CandidateSet::new(false);
        let taken = (0..300u32)
            .filter(|index| {
                // One server, many DHT nodes: the ports and the hosts of a /24.
                let host = [203, 0, 113, (index % 200) as u8 + 1];
                let node = SocketAddr::from((host, 6881 + (index % 7) as u16));
                set.offer(invented(*index), Some(node))
            })
            .count();
        assert_eq!(taken, CANDIDATES_PER_RESPONDER);
        let honest: SocketAddr = "198.51.100.7:6881".parse().unwrap();
        let real: SocketAddr = "8.8.4.4:6881".parse().unwrap();
        assert!(set.offer(real, Some(honest)));
        // An address refused for its responder is not spent: another node
        // may name it.
        assert!(set.offer(invented(299), Some(honest)));
        let other_net: SocketAddr = "[2001:db8:1::1]:6881".parse().unwrap();
        for index in 400..400 + 2 * CANDIDATES_PER_RESPONDER as u32 {
            let sibling = SocketAddr::new(other_net.ip(), 1 + index as u16);
            set.offer(invented(index), Some(sibling));
        }
        assert_eq!(set.pending.len(), 2 * CANDIDATES_PER_RESPONDER + 2);
        // The limit is of a pass.
        set.next_pass();
        assert!(set.offer(invented(1000), Some("203.0.113.9:1".parse().unwrap())));
        // In a local test network every node is this host: each counts by
        // its own socket.
        let mut local = CandidateSet::new(true);
        let candidate = |port: u16| SocketAddr::from(([127, 0, 0, 1], 1000 + port));
        let node = SocketAddr::from(([127, 0, 0, 1], 9));
        let taken = (1..=100).filter(|port| local.offer(candidate(*port), Some(node)));
        assert_eq!(taken.count(), CANDIDATES_PER_RESPONDER);
        let other = SocketAddr::from(([127, 0, 0, 1], 10));
        assert!(local.offer(candidate(100), Some(other)));
    }

    /// What a search of `root` found, in the order given.
    fn found(candidates: &mut Candidates, root: [u8; 32], providers: Vec<Provider>) {
        candidates.search_started(root);
        for provider in providers {
            candidates.learn(root, provider);
        }
    }

    /// Downloads of one release share the search of its root; a download of
    /// an update also takes the providers of the previous root.
    #[test]
    fn a_root_is_searched_once_for_its_release() {
        let mut candidates = Candidates::default();
        assert_eq!(candidates.roots_to_look_up(1, &[R2, R1]), vec![R2, R1]);
        // A search is fresh from its start, before it found anybody.
        candidates.search_started(R1);
        assert_eq!(candidates.roots_to_look_up(1, &[R2, R1]), vec![R2]);
        candidates.learn(R1, provider(1));
        found(&mut candidates, R2, vec![provider(2)]);
        assert!(
            candidates.roots_to_look_up(2, &[R2, R1]).is_empty(),
            "fresh"
        );
        let peers = candidates.select(2, &[R2, R1], Vec::new(), false, NOT_BANNED);
        assert_eq!(ids(&peers), vec![id(2), id(1)]);
        // A session without a relay list does not take the relay of a record.
        assert!(peers.iter().all(|peer| peer.addr.relay_urls().count() == 0));
        let only_new = candidates.select(3, &[R2], Vec::new(), false, NOT_BANNED);
        assert_eq!(ids(&only_new), vec![id(2)]);
        let lookup = candidates.roots.get_mut(&R1).unwrap();
        lookup.at = lookup
            .at
            .checked_sub(ROOT_LOOKUP_FRESH)
            .expect("uptime above 5 min");
        assert_eq!(candidates.roots_to_look_up(4, &[R2, R1]), vec![R1], "stale");
        // A search stopped early leaves its root to be searched again.
        candidates.search_stopped(&R2);
        assert_eq!(candidates.roots_to_look_up(4, &[R2, R1]), vec![R2, R1]);
        // The next search keeps what the last one found and asks it first.
        candidates.search_started(R1);
        assert_eq!(candidates.known_responders(&R1), [provider(1).responder]);
        let kept = candidates.select(4, &[R1], Vec::new(), false, NOT_BANNED);
        assert_eq!(ids(&kept), vec![id(1)]);
        // A provider found again is listed once.
        candidates.learn(R1, provider(1));
        assert_eq!(candidates.roots[&R1].providers, [id(1)]);
    }

    /// K1-05: providers of another release do not stop a download from
    /// searching its own roots; they are used only as a fallback, when
    /// nobody is found.
    #[test]
    fn session_providers_are_a_fallback() {
        let mut candidates = Candidates::default();
        assert!(candidates.wants_lookup(1, &[], false));
        found(&mut candidates, R1, vec![provider(1)]);
        assert!(candidates.wants_lookup(2, &[], false), "second download");
        assert!(!candidates.wants_lookup(2, &[], true), "complete locally");
        let request = (10..10 + DHT_WANTED_PEERS as u8)
            .map(peer)
            .collect::<Vec<_>>();
        assert!(!candidates.wants_lookup(2, &request, false));
        found(&mut candidates, R2, Vec::new());
        let early = candidates.select(2, &[R2], Vec::new(), false, NOT_BANNED);
        assert!(early.is_empty(), "the search of R2 has its first seconds");
        let fallback = candidates.select(2, &[R2], Vec::new(), true, NOT_BANNED);
        assert_eq!(ids(&fallback), vec![id(1)]);
        let merged = candidates.select(2, &[R1], vec![peer(3), peer(1)], true, NOT_BANNED);
        assert_eq!(ids(&merged), vec![id(3), id(1)], "no duplicates");
        let banned = id(3);
        let only_banned = candidates.select(2, &[R2], vec![peer(3)], true, |peer| peer == banned);
        assert_eq!(ids(&only_banned), vec![id(1)], "banned is nobody");
    }

    /// A failed round excludes its silent providers from this download only
    /// and drops them from the session; its roots are searched again.
    #[test]
    fn failed_round_excludes_silent_providers_and_searches_again() {
        let mut candidates = Candidates::default();
        found(&mut candidates, R1, vec![provider(1), provider(2)]);
        candidates.round_failed(7, &[id(1)]);
        assert_eq!(candidates.roots_to_look_up(7, &[R1]), vec![R1], "again");
        assert!(
            candidates.roots_to_look_up(8, &[R1]).is_empty(),
            "other downloads"
        );
        found(&mut candidates, R1, vec![provider(1), provider(3)]);
        assert!(
            candidates.roots_to_look_up(7, &[R1]).is_empty(),
            "searched after the failed round"
        );
        let again = candidates.select(7, &[R1], vec![peer(1)], true, NOT_BANNED);
        assert_eq!(ids(&again), vec![id(2), id(3)]);
        found(&mut candidates, R2, Vec::new());
        let other = candidates.select(8, &[R2], Vec::new(), true, NOT_BANNED);
        assert_eq!(
            ids(&other),
            vec![id(2), id(3)],
            "the silent one is forgotten"
        );
        candidates.finish(7);
        let anew = candidates.select(7, &[R1], Vec::new(), false, NOT_BANNED);
        assert_eq!(ids(&anew), vec![id(1), id(2), id(3)], "a new download");
    }

    /// A node found by `DGWHO1` and again as a registered seeder (an open
    /// node that also registers) keeps the record with its addresses; a
    /// later record with addresses replaces it.
    #[test]
    fn a_record_without_addresses_does_not_replace_one_with() {
        let relay: RelayUrl = "https://relay.example.".parse().unwrap();
        let mut candidates = Candidates {
            relays: vec![relay],
            ..Default::default()
        };
        let registered = |seed: u8| {
            let mut registered = provider(seed);
            registered.record.addrs.clear();
            registered
        };
        let direct = |candidates: &Candidates, root: [u8; 32], place: usize| {
            let peers = candidates.select(1, &[root], Vec::new(), false, NOT_BANNED);
            peers[place].addr.ip_addrs().count()
        };
        candidates.learn(R1, provider(1));
        candidates.learn(R2, registered(1));
        assert_eq!(direct(&candidates, R2, 0), 1, "the addresses stay");
        let mut moved = provider(1);
        moved.responder = SocketAddr::from(([127, 0, 0, 2], 6001));
        candidates.learn(R2, moved.clone());
        assert_eq!(
            candidates.seen[&id(1)],
            moved,
            "the later one with addresses"
        );
        // Without an earlier record the registered one is all there is; it
        // has no socket for a search to ask first.
        candidates.learn(R1, registered(2));
        assert_eq!(direct(&candidates, R1, 1), 0);
        assert_eq!(candidates.known_responders(&R1), [moved.responder]);
        candidates.learn(R1, provider(2));
        assert_eq!(direct(&candidates, R1, 1), 1);
        assert_eq!(candidates.known, [id(1), id(2)]);
    }

    /// A download fails for its sources by time, not by the count of its
    /// rounds: its patience counts from its start, and again from verified
    /// bytes or a busy provider.
    #[test]
    fn patience_counts_from_the_last_verified_bytes() {
        let mut candidates = Candidates::default();
        assert_eq!(candidates.waited(1), Duration::ZERO, "not begun");
        candidates.begin(1);
        let back = |candidates: &mut Candidates, by: Duration| {
            let download = candidates.downloads.get_mut(&1).unwrap();
            download.since = download.since.checked_sub(by).expect("uptime above 10 min");
        };
        back(&mut candidates, Duration::from_secs(600));
        assert!(candidates.waited(1) >= Duration::from_secs(600));
        // Asked for again (a new round) and failed rounds: the clock goes on.
        candidates.begin(1);
        for _ in 0..10 {
            candidates.round_failed(1, &[id(1)]);
        }
        assert!(candidates.waited(1) >= Duration::from_secs(600));
        candidates.progressed(1);
        assert!(candidates.waited(1) < Duration::from_secs(60));
        assert!(candidates.is_excluded(1, id(1)), "still excluded");
        candidates.finish(1);
        assert_eq!(candidates.waited(1), Duration::ZERO);
    }

    /// A provider is asked at the responder's IP until it sent verified
    /// bytes; then at every address. A later session asks its DHT socket
    /// first and, when nobody is found, connects by the saved addresses.
    #[test]
    fn delivered_providers_get_every_address_and_are_cached() {
        let root = tempfile::tempdir().unwrap();
        let relay: RelayUrl = "https://relay.example.".parse().unwrap();
        let mut candidates = Candidates::open(root.path(), vec![relay.clone()]);
        found(&mut candidates, R1, vec![provider(1)]);
        found(&mut candidates, R1, vec![provider(1), provider(2)]);
        let first = candidates.select(1, &[R1], Vec::new(), false, NOT_BANNED);
        assert_eq!(first[0].addr.ip_addrs().count(), 1, "the responder's IP");
        // The relay of the record is in the list of this session.
        assert_eq!(first[0].addr.relay_urls().collect::<Vec<_>>(), [&relay]);
        let pieces = [
            PackVerifiedPiece {
                peer_id: id(1),
                start: 0,
                end: 60,
            },
            PackVerifiedPiece {
                peer_id: id(1),
                start: 80,
                end: 100,
            },
        ];
        let delivered = candidates.delivered(&[R1], &pieces);
        assert_eq!(
            delivered,
            vec![DeliveredBy {
                endpoint_id: id(1),
                bytes: 80,
                tip_wallet: Some([1; 32]),
            }]
        );
        let after = candidates.select(1, &[R1], Vec::new(), false, NOT_BANNED);
        assert_eq!(after[0].addr.ip_addrs().count(), 2, "every address");
        candidates.save().unwrap();

        let mut later = Candidates::open(root.path(), Vec::new());
        assert_eq!(later.known_responders(&R1), [provider(1).responder]);
        assert!(later.known_responders(&R2).is_empty());
        later.search_started(R1);
        assert!(later
            .select(1, &[R1], Vec::new(), false, NOT_BANNED)
            .is_empty());
        let cached = later.select(1, &[R1], Vec::new(), true, NOT_BANNED);
        assert_eq!(ids(&cached), vec![id(1)]);
        assert!(later
            .select(1, &[R2], Vec::new(), true, NOT_BANNED)
            .is_empty());
        // A file of an earlier version has no socket to ask: the saved
        // addresses still serve as the fallback.
        let old = serde_json::json!([[R2, [{ "endpoint_id": id(3).as_bytes(), "addrs": ["127.0.0.1:4003"] }]]]);
        std::fs::write(root.path().join("providers.json"), old.to_string()).unwrap();
        let older = Candidates::open(root.path(), Vec::new());
        assert!(older.known_responders(&R2).is_empty());
        assert_eq!(
            ids(&older.select(1, &[R2], Vec::new(), true, NOT_BANNED)),
            vec![id(3)]
        );
    }

    /// R2M-3: zero-cost relay-only records stay capped at `MAX_RELAY_PROVIDERS`
    /// and never evict direct providers of a root.
    #[test]
    fn relay_only_records_never_evict_direct_providers() {
        let root = tempfile::tempdir().unwrap();
        let relay: RelayUrl = "https://relay.example.".parse().unwrap();
        let mut candidates = Candidates::open(root.path(), vec![relay]);
        let direct = provider(1);
        candidates.learn(R1, direct);
        for n in 0u32..(ROOT_PROVIDERS as u32 + 100) {
            let mut key = [0u8; 32];
            key[..4].copy_from_slice(&(n + 1000).to_le_bytes());
            let endpoint = SecretKey::from_bytes(&key).public();
            candidates.learn(
                R1,
                Provider {
                    record: WhoamiRecord {
                        endpoint_id: *endpoint.as_bytes(),
                        nonce: [0; 16],
                        addrs: Vec::new(),
                        tip_wallet: None,
                        relay_url: Some("https://relay.example./".into()),
                    },
                    responder: SocketAddr::from(([127, 0, 0, 1], 6000)),
                },
            );
        }
        let lookup = &candidates.roots[&R1].providers;
        assert!(lookup.contains(&id(1)), "direct provider kept");
        assert_eq!(lookup.len(), 1 + MAX_RELAY_PROVIDERS);
    }

    /// A malicious peer answering `ERR_LIMIT` forever only extends patience
    /// `MAX_BUSY_EXTENSIONS` times without verified bytes; real verified
    /// progress resets the extension counter.
    #[test]
    fn busy_extensions_are_bounded_and_reset_on_verified_progress() {
        let mut candidates = Candidates::default();
        candidates.begin(7);
        for _ in 0..MAX_BUSY_EXTENSIONS {
            candidates.downloads.get_mut(&7).unwrap().since =
                Instant::now() - Duration::from_secs(120);
            candidates.busy_waited(7);
            assert!(candidates.waited(7) < Duration::from_secs(5));
        }
        // Further zero-byte busy rounds no longer reset `since`.
        candidates.downloads.get_mut(&7).unwrap().since =
            Instant::now() - Duration::from_secs(120);
        candidates.busy_waited(7);
        assert!(
            candidates.waited(7) >= Duration::from_secs(120),
            "bounded busy extensions prevent infinite retry loop"
        );
        // Real verified progress resets both `since` and `busy_extensions`.
        candidates.progressed(7);
        assert!(candidates.waited(7) < Duration::from_secs(5));
        candidates.downloads.get_mut(&7).unwrap().since =
            Instant::now() - Duration::from_secs(120);
        candidates.busy_waited(7);
        assert!(candidates.waited(7) < Duration::from_secs(5));
    }
}
