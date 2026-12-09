//! The directory of seeders on open nodes — `dodged/peers/1` (protocol
//! §5.4; reference launcher policy §5). A node behind a NAT cannot answer
//! `DGWHO1`, so nobody learns its key from the DHT. It registers a signed
//! record at open nodes instead, over a direct path to them (its own
//! connection out through the NAT); they announce its release roots from
//! themselves and name it to downloaders, who connect to it by its key
//! through its relay.
//!
//! - [`Directory`] and [`PeersProtocol`] are the open node: the records it
//!   keeps, their limits, and the three requests it answers.
//! - [`Round`] is a public node looking after itself: it asks open nodes
//!   whether it is open too (`Probe`) and, unless two of them confirm it,
//!   registers.
//! - [`find`] is the downloader asking open nodes for registered seeders.
//!
//! Formats and acceptance rules are in `dodged_sdk_proto::peers`.

use std::{
    collections::HashMap,
    future::Future,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use dodged_sdk_proto::dht::SourceLimiter;
pub use dodged_sdk_proto::peers::ALPN as PEERS_ALPN;
use dodged_sdk_proto::peers::{
    self as proto, Request, Response, MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES, MAX_ROOTS, RESET_BUSY,
    RESET_REQUEST,
};
use iroh::{
    endpoint::{Connection, RecvStream},
    protocol::{AcceptError, ProtocolHandler},
    Endpoint, EndpointAddr, EndpointId, RelayUrl,
};
use tokio::{task::JoinSet, time::timeout};

use crate::{
    candidates::network,
    direct_ip,
    discovery::shuffled,
    query_whoami,
    serve::{open, reply, Requests, ASK_TIMEOUT},
    Provider,
};

/// An open node keeps a record this long, or until its `expires`; a seeder
/// signs its record for this long.
const KEEP_RECORD: Duration = Duration::from_secs(30 * 60);
/// Records of one release root: from one IPv4 /24 or IPv6 /48, and in all.
/// Beyond a limit a new record is not taken until a held one expires; a
/// node that registers again keeps its place.
const RECORDS_PER_NETWORK: usize = 2;
const RECORDS_PER_ROOT: usize = 64;
/// Release roots of a directory; a new root beyond it is taken only in
/// place of a root of the network with the most roots ([`free_root`]).
pub(crate) const MAX_DIRECTORY_ROOTS: usize = 1000;
/// Release roots the records of one network (a /24 or a /48) stand under;
/// a further root is not taken until earlier records of the network expire.
const ROOTS_PER_NETWORK: usize = 200;
/// Records the network with the most roots loses at most for one new root.
const EVICTED_FOR_A_ROOT: usize = 64;
/// `Probe`: the wait for the `DGWHO1` answer.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// `Probe`s answered per source and minute ([`SourceLimiter`]).
const PROBES_PER_MINUTE: u32 = 1;
/// `Register` and `Probe` on a connection without a direct path wait this
/// long for one, looking every [`PATH_POLL`] ([`direct_path`]); without it
/// the answer is `ok: false`.
const PATH_WAIT: Duration = Duration::from_secs(1);
const PATH_POLL: Duration = Duration::from_millis(250);

/// Confirmed nodes one call of [`find`] asks. A search of the role calls it
/// for each node the moment it is confirmed, without waiting for the rest.
const NODES_PER_FIND: usize = 4;
/// Open nodes one lookup is asked for, and open nodes asked by one `Probe`
/// round, each in a network of its own.
pub(crate) const OPEN_NODES_WANTED: usize = 8;
const PROBE_ATTEMPTS: usize = 3;
/// Two `Probe` answers that agree, from open nodes in different networks
/// ([`agreed`]), make the node open or not for [`PROBE_VALID`]; it asks
/// again every [`PROBE_INTERVAL`].
const PROBE_VALID: Duration = Duration::from_secs(60 * 60);
const PROBE_INTERVAL: Duration = Duration::from_secs(30 * 60);
/// A node that is not confirmed open registers each release root at this
/// many open nodes, every [`REGISTER_INTERVAL`].
const REGISTER_AT: usize = 3;
const REGISTER_INTERVAL: Duration = Duration::from_secs(15 * 60);
/// Of the open nodes a seeder registers at, and of those a downloader asks,
/// this many are the first of the root's order (`proto::order_key`): there
/// the two meet when many nodes announce the root. The other places go to
/// nodes at random, which spreads the records over the open nodes and keeps
/// a node that ground its key to stand first from being the only one asked.
const ORDERED_NODES: usize = 2;
/// A round that reached no open node is tried again after this long; so is
/// a probe that got no two agreeing answers.
const RETRY_AFTER: Duration = Duration::from_secs(2 * 60);
/// Root lookups and registrations of one round at once.
const ROUND_PARALLEL: usize = 8;

pub(crate) fn unix_now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}

/// One record of a root, in the order of registration.
struct Entry {
    endpoint_id: [u8; 32],
    signed: Arc<[u8]>,
    /// The /24 or /48 the record was registered from.
    network: IpAddr,
    /// The last registration: [`free_root`] takes the oldest first.
    at: Instant,
    until: Instant,
}

/// The records of a directory by release root.
type Roots = HashMap<[u8; 32], Vec<Entry>>;

struct State {
    roots: Roots,
    probes: SourceLimiter,
}

impl Default for State {
    fn default() -> Self {
        Self {
            roots: Roots::default(),
            probes: SourceLimiter::new(PROBES_PER_MINUTE),
        }
    }
}

/// The records an open node keeps, by release root, and the sources of its
/// probes.
#[derive(Default)]
pub(crate) struct Directory(Mutex<State>);

impl std::fmt::Debug for Directory {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Directory")
    }
}

/// Drops the expired records and the roots left without a record.
fn prune(roots: &mut Roots, now: Instant) {
    roots.retain(|_, entries| {
        entries.retain(|entry| entry.until > now);
        !entries.is_empty()
    });
}

/// Makes room for a new root in a full directory: the network whose records
/// stand under the most roots loses its oldest records, oldest first and
/// [`EVICTED_FOR_A_ROOT`] at most, until a root is left without records and
/// is removed. A root with records of other networks stays. False when no
/// root went: the new root is not taken.
fn free_root(roots: &mut Roots, now: Instant) -> bool {
    prune(roots, now);
    if roots.len() < MAX_DIRECTORY_ROOTS {
        return true;
    }
    let mut held = HashMap::<IpAddr, usize>::new();
    let mut networks = Vec::new();
    for entries in roots.values() {
        networks.clear();
        networks.extend(entries.iter().map(|entry| entry.network));
        networks.sort_unstable();
        networks.dedup();
        for &network in &networks {
            *held.entry(network).or_default() += 1;
        }
    }
    let Some((crowded, _)) = held.into_iter().max_by_key(|(_, roots)| *roots) else {
        return false;
    };
    let mut oldest = Vec::new();
    for (root, entries) in roots.iter() {
        let its = entries.iter().filter(|entry| entry.network == crowded);
        oldest.extend(its.map(|entry| (entry.at, *root, entry.endpoint_id)));
    }
    oldest.sort_unstable();
    for (_, root, endpoint_id) in oldest.into_iter().take(EVICTED_FOR_A_ROOT) {
        let entries = roots.get_mut(&root).expect("listed above");
        entries.retain(|entry| entry.endpoint_id != endpoint_id);
        if entries.is_empty() {
            roots.remove(&root);
            return true;
        }
    }
    false
}

impl Directory {
    /// Keeps the accepted record `signed` of `endpoint_id` for each of
    /// `roots` for `keep`, in the place of its earlier record. `ip` is the
    /// direct path it came over. A record beyond the limits of a root
    /// ([`RECORDS_PER_ROOT`] and those of its network) is not taken while
    /// the records there live. A root where its network has no live record
    /// is not taken beyond [`ROOTS_PER_NETWORK`], nor when the directory is
    /// full and no root gives way ([`free_root`]). True when a root was
    /// taken or refreshed.
    fn register(
        &self,
        roots: &[[u8; 32]],
        endpoint_id: [u8; 32],
        signed: &[u8],
        ip: IpAddr,
        keep: Duration,
        now: Instant,
    ) -> bool {
        let network = network(ip);
        let signed: Arc<[u8]> = signed.into();
        let state = &mut *self.0.lock().expect("directory lock");
        let holds = |entries: &Vec<Entry>| {
            let mut live = entries.iter().filter(|entry| entry.until > now);
            live.any(|entry| entry.network == network)
        };
        // The roots of this network: counted once, kept current below.
        let mut held = state
            .roots
            .values()
            .filter(|entries| holds(entries))
            .count();
        let mut taken = false;
        let mut full = false;
        for root in roots {
            let new_root = !state.roots.get(root).is_some_and(holds);
            if new_root {
                if held >= ROOTS_PER_NETWORK {
                    continue;
                }
                if !state.roots.contains_key(root) && state.roots.len() >= MAX_DIRECTORY_ROOTS {
                    if full {
                        continue;
                    }
                    let freed = free_root(&mut state.roots, now);
                    held = state
                        .roots
                        .values()
                        .filter(|entries| holds(entries))
                        .count();
                    if !freed {
                        full = true;
                        continue;
                    }
                }
            }
            let entries = state.roots.entry(*root).or_default();
            entries.retain(|entry| entry.until > now);
            let others = entries
                .iter()
                .filter(|entry| entry.endpoint_id != endpoint_id);
            let (all, of_network) = others.fold((0, 0), |(all, of_network), entry| {
                (all + 1, of_network + usize::from(entry.network == network))
            });
            if all >= RECORDS_PER_ROOT || of_network >= RECORDS_PER_NETWORK {
                continue;
            }
            let until = now + keep;
            match entries
                .iter_mut()
                .find(|entry| entry.endpoint_id == endpoint_id)
            {
                Some(entry) => {
                    (entry.signed, entry.network, entry.at, entry.until) =
                        (signed.clone(), network, now, until)
                }
                None => entries.push(Entry {
                    endpoint_id,
                    signed: signed.clone(),
                    network,
                    at: now,
                    until,
                }),
            }
            held += usize::from(new_root);
            taken = true;
        }
        taken
    }

    /// Up to [`proto::MAX_RECORDS`] live records of `root`, chosen at random.
    fn find(&self, root: &[u8; 32], now: Instant) -> Vec<Vec<u8>> {
        let state = self.0.lock().expect("directory lock");
        let entries = state.roots.get(root).into_iter().flatten();
        let mut live = entries
            .filter(|entry| entry.until > now)
            .collect::<Vec<_>>();
        let random = std::hash::RandomState::new();
        live.sort_by_cached_key(|entry| {
            std::hash::BuildHasher::hash_one(&random, entry.endpoint_id)
        });
        live.truncate(proto::MAX_RECORDS);
        live.iter().map(|entry| entry.signed.to_vec()).collect()
    }

    /// The roots with a live record: the open node announces them.
    pub(crate) fn roots(&self, now: Instant) -> Vec<[u8; 32]> {
        let mut state = self.0.lock().expect("directory lock");
        prune(&mut state.roots, now);
        state.roots.keys().copied().collect()
    }

    /// Whether `ip` gets a probe now: [`PROBES_PER_MINUTE`] per source.
    fn admit_probe(&self, ip: IpAddr, now: Instant) -> bool {
        let state = &mut *self.0.lock().expect("directory lock");
        state.probes.admit(ip, now)
    }
}

/// Serves `peers/1` from a [`Directory`], within the limits of [`Requests`].
#[derive(Clone, Debug)]
pub(crate) struct PeersProtocol {
    directory: Arc<Directory>,
    controller: Option<crate::ServeController>,
}

impl PeersProtocol {
    pub(crate) fn new(directory: Arc<Directory>) -> Self {
        Self {
            directory,
            controller: None,
        }
    }

    pub(crate) fn with_controller(mut self, controller: crate::ServeController) -> Self {
        self.controller = Some(controller);
        self
    }

    /// The answer to the request on `recv`, or the code its stream is reset
    /// with.
    async fn answer(
        &self,
        connection: &Connection,
        recv: &mut RecvStream,
    ) -> Result<Response, u32> {
        let message = timeout(ASK_TIMEOUT, read_message(recv, MAX_REQUEST_BYTES)).await;
        let message = message.ok().flatten().ok_or(RESET_REQUEST)?;
        let request = Request::decode(&message).ok_or(RESET_REQUEST)?;
        let asker = *connection.remote_id().as_bytes();
        Ok(match request {
            Request::Register { roots, record } => {
                // Only the record of the asking node itself: nobody
                // registers, or replaces, the record of another key.
                let unix = unix_now();
                let accepted = proto::accept(&record, unix).ok();
                let accepted = accepted.filter(|accepted| accepted.endpoint_id == asker);
                let Some(accepted) = accepted else {
                    return Ok(Response::Registered { ok: false });
                };
                // Only over a direct path: its network bounds the records.
                let Some(ip) = direct_path(connection).await else {
                    return Ok(Response::Registered { ok: false });
                };
                let keep = Duration::from_secs(accepted.expires - unix).min(KEEP_RECORD);
                let (directory, now) = (&self.directory, Instant::now());
                Response::Registered {
                    ok: directory.register(&roots, asker, &record, ip, keep, now),
                }
            }
            Request::Find { root } => Response::Peers {
                records: self.directory.find(&root, Instant::now()),
            },
            Request::Probe { dht_port } => {
                // The datagram goes to the address this connection comes
                // from, never to one the asker names.
                let Some(ip) = direct_path(connection).await else {
                    return Ok(Response::Probed { ok: false });
                };
                if !self.directory.admit_probe(ip, Instant::now()) {
                    return Err(RESET_BUSY);
                }
                let answer = query_whoami(SocketAddr::new(ip, dht_port), PROBE_TIMEOUT).await;
                Response::Probed {
                    ok: answer.is_ok_and(|found| found.record.endpoint_id == asker),
                }
            }
        })
    }
}

impl ProtocolHandler for PeersProtocol {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let mut requests =
            Requests::new(&connection, RESET_BUSY).with_controller(self.controller.clone());
        while let Some((send, mut recv)) = requests.next().await {
            let answer = self.answer(&connection, &mut recv).await;
            let answer = answer.map(|response| proto::frame(&response.encode()));
            reply(send, answer).await;
        }
        Ok(())
    }
}

/// The direct path of `connection` at the moment of a `Register` or a
/// `Probe`. A connection that began through a relay gets [`PATH_WAIT`] to
/// move to a direct path before it counts as one without.
async fn direct_path(connection: &Connection) -> Option<IpAddr> {
    let mut waited = Duration::ZERO;
    loop {
        let ip = direct_ip(connection).map(|ip| ip.to_canonical());
        if ip.is_some() || waited >= PATH_WAIT {
            return ip;
        }
        tokio::time::sleep(PATH_POLL).await;
        waited += PATH_POLL;
    }
}

/// A message of at most `max` bytes after its length prefix.
async fn read_message(recv: &mut RecvStream, max: usize) -> Option<Vec<u8>> {
    let mut len = [0; 2];
    recv.read_exact(&mut len).await.ok()?;
    let len = usize::from(u16::from_le_bytes(len));
    if len > max {
        return None;
    }
    let mut message = vec![0; len];
    recv.read_exact(&mut message).await.ok()?;
    Some(message)
}

/// One request on its own stream of `connection`.
async fn exchange(connection: &Connection, request: &Request) -> Result<Response> {
    let exchange = async {
        let (mut send, mut recv) = connection.open_bi().await?;
        send.write_all(&proto::frame(&request.encode())).await?;
        send.finish()?;
        let message = read_message(&mut recv, MAX_RESPONSE_BYTES).await;
        Response::decode(&message.context("no response")?).context("not a response")
    };
    timeout(ASK_TIMEOUT, exchange).await.context("timed out")?
}

/// One request to an open node over a connection of its own.
async fn ask(endpoint: &Endpoint, addr: EndpointAddr, request: Request) -> Result<Response> {
    let connection = open(endpoint, addr, PEERS_ALPN).await?;
    let response = exchange(&connection, &request).await;
    connection.close(0u32.into(), b"done");
    response
}

/// Up to `count` of the open `nodes` for `root`: the first [`ORDERED_NODES`]
/// of the root's order, then the others as they come (in random order).
fn choose(root: &[u8; 32], nodes: Vec<Provider>, count: usize) -> Vec<Provider> {
    let key = |node: &Provider| proto::order_key(root, &node.record.endpoint_id);
    let mut keys = nodes.iter().map(key).collect::<Vec<_>>();
    keys.sort_unstable();
    let last = keys.get(ORDERED_NODES - 1).or(keys.last()).copied();
    let (first, others): (Vec<_>, Vec<_>) = nodes
        .into_iter()
        .partition(|node| last.is_some_and(|last| key(node) <= last));
    first.into_iter().chain(others).take(count).collect()
}

/// The seeders registered for `root` at up to [`NODES_PER_FIND`] of `confirmed`
/// ([`choose`]), the providers a lookup of the root found: every record that verifies,
/// names a relay of `relays` (this client's own list; without it the seeder
/// cannot be reached) and is not one of `confirmed`, once, in random order.
/// An open node may answer with anything: for a download the cost is
/// connections that deliver nothing, the bytes are verified by the root;
/// a search of offers bounds what such seeders take
/// (`net_role::session::take_offers`).
pub(crate) async fn find(
    endpoint: &Endpoint,
    relays: &[RelayUrl],
    confirmed: &[Provider],
    root: [u8; 32],
) -> Vec<Provider> {
    let mut asks = JoinSet::new();
    let reached = |node: &&Provider| node.responder_addr(relays).is_some();
    let nodes = confirmed.iter().filter(reached).cloned().collect();
    let nodes = choose(&root, nodes, NODES_PER_FIND);
    for addr in nodes.iter().filter_map(|node| node.responder_addr(relays)) {
        let endpoint = endpoint.clone();
        asks.spawn(timeout(ASK_TIMEOUT, async move {
            ask(&endpoint, addr, Request::Find { root }).await
        }));
    }
    let mut found = HashMap::new();
    while let Some(answer) = asks.join_next().await {
        let Ok(Ok(Ok(Response::Peers { records }))) = answer else {
            continue;
        };
        for signed in records {
            let Ok(record) = proto::accept(&signed, unix_now()) else {
                continue;
            };
            let id = record.endpoint_id;
            let seeder = Provider::registered(record);
            let known = confirmed.iter().any(|node| node.record.endpoint_id == id);
            if !known && seeder.full_addr(relays).is_some() {
                found.entry(id).or_insert(seeder);
            }
        }
    }
    shuffled(found.into_values().collect())
}

/// What a public node knows about how it is reached.
#[derive(Debug, Default)]
pub(crate) struct Reach {
    /// What open nodes last agreed on about our `Probe` ([`agreed`]).
    probed: Option<(bool, Instant)>,
    /// No probe and no registration before these times.
    next_probe: Option<Instant>,
    next_register: Option<Instant>,
    /// The roots of the last registration: a new root registers at once.
    roots: Vec<[u8; 32]>,
    /// Until when an open node keeps our record.
    registered: Option<Instant>,
}

impl Reach {
    /// What open nodes agreed on, while it is fresh.
    fn probed(&self, now: Instant) -> Option<bool> {
        let (open, at) = self.probed?;
        (now.saturating_duration_since(at) < PROBE_VALID).then_some(open)
    }

    /// Whether the node is open: two open nodes in different networks
    /// reached its `DGWHO1` port within [`PROBE_VALID`] ([`agreed`]).
    /// Without their fresh agreement (no two such nodes answered: the first
    /// nodes of a network) the earlier rule stands in: `own_address`, a
    /// global address on an interface of this host.
    pub(crate) fn open(&self, own_address: bool, now: Instant) -> bool {
        self.probed(now).unwrap_or(own_address)
    }

    /// Whether open nodes confirmed that the node is open. A node that is
    /// not confirmed registers, also when its own address makes it open.
    pub(crate) fn confirmed(&self, now: Instant) -> bool {
        self.probed(now) == Some(true)
    }

    /// Whether an open node holds the record of this node now.
    pub(crate) fn registered(&self, now: Instant) -> bool {
        self.registered.is_some_and(|until| now < until)
    }

    pub(crate) fn probe_due(&self, now: Instant) -> bool {
        self.next_probe.is_none_or(|at| now >= at)
    }

    pub(crate) fn register_due(&self, roots: &[[u8; 32]], now: Instant) -> bool {
        let due = self.next_register.is_none_or(|at| now >= at);
        !roots.is_empty() && (due || self.roots != roots)
    }
}

/// What the `Probe` answers of open nodes, each with the network of its
/// node, say together: open or not when two nodes in different networks
/// agree and no two such nodes say the opposite; nothing otherwise, so one
/// lying node decides nothing.
fn agreed(answers: &[(bool, IpAddr)]) -> Option<bool> {
    let pair = |open: bool| {
        let mut networks = answers.iter().filter(|answer| answer.0 == open);
        let first = networks.next().map(|answer| answer.1);
        networks.any(|answer| Some(answer.1) != first)
    };
    match (pair(true), pair(false)) {
        (true, false) => Some(true),
        (false, true) => Some(false),
        _ => None,
    }
}

/// A lookup of the session's DHT node.
pub(crate) type Lookup = Pin<Box<dyn Future<Output = Vec<Provider>> + Send>>;

/// One round of a public node looking after itself, off the role loop.
pub(crate) struct Round {
    /// The public endpoint: the open node sees its key and its address.
    pub(crate) endpoint: Endpoint,
    pub(crate) relays: Vec<RelayUrl>,
    pub(crate) reach: Arc<Mutex<Reach>>,
    /// The lookup of [`crate::open_key`].
    pub(crate) open_nodes: Lookup,
    /// The DHT port to probe, when a probe is due.
    pub(crate) probe: Option<u16>,
    pub(crate) tip_wallet: Option<[u8; 32]>,
    /// The release roots to register unless the node is confirmed open,
    /// each with its lookup; empty when no registration is due.
    pub(crate) roots: Vec<([u8; 32], Lookup)>,
}

impl Round {
    pub(crate) async fn run(self) {
        let Self {
            endpoint,
            relays,
            reach,
            open_nodes,
            probe,
            tip_wallet,
            roots,
        } = self;
        let me = endpoint.id();
        let others = move |mut found: Vec<Provider>| {
            found.retain(|node| node.endpoint_id() != Some(me));
            found
        };
        let open_nodes = others(open_nodes.await);
        if let Some(dht_port) = probe {
            // One answer per network, dialed at an IP address: only such
            // answers can agree ([`agreed`]). Count answered probes separately
            // from timed-out/unreachable nodes so dead peers do not exhaust
            // `PROBE_ATTEMPTS`.
            let (mut attempts, mut answers) = (0usize, Vec::new());
            for node in &open_nodes {
                if answers.len() >= PROBE_ATTEMPTS
                    || agreed(&answers).is_some()
                    || attempts >= OPEN_NODES_WANTED
                {
                    break;
                }
                let addr = node.responder_addr(&relays);
                let Some(addr) = addr.filter(|addr| addr.ip_addrs().next().is_some()) else {
                    continue;
                };
                let network = network(node.responder.ip());
                if answers.iter().any(|(_, net)| *net == network) {
                    continue;
                }
                attempts += 1;
                let answer = ask(&endpoint, addr, Request::Probe { dht_port }).await;
                if let Ok(Response::Probed { ok }) = answer {
                    answers.push((ok, network));
                }
            }
            let (now, agreed) = (Instant::now(), agreed(&answers));
            let mut reach = reach.lock().expect("reach lock");
            reach.next_probe = Some(now + agreed.map_or(RETRY_AFTER, |_| PROBE_INTERVAL));
            reach.probed = agreed.map(|open| (open, now)).or(reach.probed);
        }
        let confirmed = (reach.lock().expect("reach lock")).confirmed(Instant::now());
        if confirmed || roots.is_empty() {
            return;
        }
        let registered = roots.iter().map(|(root, _)| *root).collect();
        let held = register(&endpoint, &relays, tip_wallet, open_nodes, roots, others).await;
        let now = Instant::now();
        let mut reach = reach.lock().expect("reach lock");
        reach.roots = registered;
        reach.next_register = Some(now + if held { REGISTER_INTERVAL } else { RETRY_AFTER });
        if held {
            reach.registered = Some(now + KEEP_RECORD);
        }
    }
}

/// Registers the record of `endpoint` for each of `roots` at up to
/// [`REGISTER_AT`] open nodes: the ones its lookup found, or else the first
/// of `open_nodes`; both come in random order. One connection per open
/// node, its roots in requests of [`MAX_ROOTS`]. True when a node took it.
async fn register(
    endpoint: &Endpoint,
    relays: &[RelayUrl],
    tip_wallet: Option<[u8; 32]>,
    open_nodes: Vec<Provider>,
    roots: Vec<([u8; 32], Lookup)>,
    others: impl Fn(Vec<Provider>) -> Vec<Provider>,
) -> bool {
    // Without a relay nobody reaches this node by its key.
    let relay = endpoint.addr().relay_urls().next().map(RelayUrl::to_string);
    let Some(relay) = relay.filter(|url| dodged_sdk_proto::whoami::is_relay_url(url)) else {
        return false;
    };
    let record = proto::Record {
        endpoint_id: *endpoint.id().as_bytes(),
        expires: unix_now() + KEEP_RECORD.as_secs(),
        tip_wallet,
        relay_url: Some(relay),
    }
    .encode();
    let signature = endpoint.secret_key().sign(&proto::signed_message(&record));
    let signed = proto::signed(&record, &signature.to_bytes());

    let parallel = Arc::new(tokio::sync::Semaphore::new(ROUND_PARALLEL));
    let mut lookups = JoinSet::new();
    for (root, lookup) in roots {
        let parallel = parallel.clone();
        lookups.spawn(async move {
            let _permit = parallel.acquire_owned().await;
            (root, lookup.await)
        });
    }
    let mut at = HashMap::<EndpointId, (EndpointAddr, Vec<[u8; 32]>)>::new();
    while let Some(Ok((root, found))) = lookups.join_next().await {
        let mut nodes = others(found);
        if nodes.is_empty() {
            nodes = open_nodes.clone();
        }
        nodes.retain(|node| node.responder_addr(relays).is_some());
        let nodes = choose(&root, nodes, REGISTER_AT);
        for addr in nodes.iter().filter_map(|node| node.responder_addr(relays)) {
            let roots = &mut at.entry(addr.id).or_insert((addr, Vec::new())).1;
            roots.push(root);
        }
    }
    let mut asks = JoinSet::new();
    for (addr, roots) in at.into_values() {
        let (endpoint, signed, parallel) = (endpoint.clone(), signed.clone(), parallel.clone());
        asks.spawn(async move {
            let _permit = parallel.acquire_owned().await;
            let Ok(connection) = open(&endpoint, addr, PEERS_ALPN).await else {
                return false;
            };
            let mut held = false;
            for roots in roots.chunks(MAX_ROOTS) {
                let (roots, record) = (roots.to_vec(), signed.clone());
                let asked = exchange(&connection, &Request::Register { roots, record }).await;
                held |= matches!(asked, Ok(Response::Registered { ok: true }));
            }
            connection.close(0u32.into(), b"done");
            held
        });
    }
    let mut held = false;
    while let Some(answer) = asks.join_next().await {
        held |= answer.unwrap_or(false);
    }
    held
}

#[cfg(test)]
mod tests;
