//! One `Start` session of the role: the invisible endpoint for downloads, the
//! public endpoint while sharing is on, Mainline DHT (announce, lookup, saved
//! contacts) and the node key. Serving protocols exist only on the public
//! endpoint; an invisible session accepts and announces nothing. A public
//! node announces only while it is open; otherwise it registers at open
//! nodes ([`crate::peers`]).

use std::{
    collections::BTreeSet,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant},
};

use dodged_ipc::{
    FoundOffer, Mode, NetworkOptions, Reachability, FIND_OFFERS_TIME, MAX_ASKED_NODES,
    MAX_FOUND_OFFERS,
};
use dodged_sdk_proto::change::{changes_root, MAX_OFFERS};
use dodged_sdk_proto::{ids::GameKey, whoami};
use iroh::{
    endpoint::{presets, BindOpts, PortmapperConfig, QuicTransportConfig},
    protocol::{IncomingFilterOutcome, Router},
    Endpoint, RelayMode, RelayUrl, SecretKey,
};

use crate::{
    candidates::ROOT_LOOKUP_FRESH,
    content_key,
    discovery::announce_keys,
    is_global_unicast, open_key,
    peers::{self, unix_now, Directory, Lookup, PeersProtocol, Reach, Round},
    serve::Placed,
    server_key, whoami_responder, ConnectionPool, DhtKey, DirectBlobsProtocol, MainlineBackend,
    PackBlobStore, PackStore, PeerBudget, PeerHealth, Provider, ServeController,
    MAINLINE_BOOTSTRAP, MAX_RECORD_ADDRS,
};

use super::bootstrap::{board_nodes, bootstrap_list, shuffled_snapshot};
use super::uptime;

/// A bounded lookup of the public node's upkeep: open nodes to probe with
/// and to register at. A search for a download has no such time.
const DHT_LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
/// Confirmed nodes one search asks for the seeders registered at them, in
/// the order they answered: as many as one `Find` answer holds records.
const NODES_PER_SEARCH: usize = 32;
/// Request streams a peer may have open on one connection (desktop vs
/// dedicated headless `dodged-seed` server).
const DESKTOP_MAX_PEER_STREAMS: u32 = 32;
const DEDICATED_MAX_PEER_STREAMS: u32 = 64;
/// QUIC flow-control windows (high-BDP friendly while DoS-bounded):
/// - Client (`invisible`): never accepts peer-initiated streams; keeps
///   `stream_receive_window` at `768 KiB` so a stalled packet on a high-BDP
///   WAN link can never exceed `noq-proto 1.4`'s `Assembler::MAX_CHUNKS`
///   (1024 uncoalesced full-MTU packets -> `INTERNAL_ERROR: too many gaps in
///   stream buffer`), while `receive_window = 32 MiB` lets up to 16 concurrent
///   streams per peer (`12 MiB`/peer, `24 MiB` across 2 seeders) saturate
///   500+ Mbps at 200-250 ms RTT. Outbound client requests are tiny, so
///   `1 MiB` `send_window` suffices.
/// - Server (`public`): receives only short headers (<= 64 KiB `blobs/1`,
///   <= 2.7 KiB `peers/1`), so inbound stays tiny (128 KiB/stream, 512 KiB/conn).
///   Outbound `send_window` (16 MiB desktop, 32 MiB dedicated) matches 250 ms
///   BDP while `MAX_SERVED_CONNECTIONS = 64` caps worst-case SendBuffer RAM.
const CLIENT_STREAM_RECEIVE_WINDOW: u32 = 768 * 1024;
const CLIENT_RECEIVE_WINDOW: u32 = 32 * 1024 * 1024;
const CLIENT_SEND_WINDOW: u64 = 1024 * 1024;
const SERVER_STREAM_RECEIVE_WINDOW: u32 = 128 * 1024;
const SERVER_RECEIVE_WINDOW: u32 = 512 * 1024;
const DESKTOP_SERVER_SEND_WINDOW: u64 = 16 * 1024 * 1024;
const DEDICATED_SERVER_SEND_WINDOW: u64 = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EndpointProfile {
    Client,
    DesktopSeeder,
    DedicatedSeeder,
}

/// Contacts kept in `dht-contacts.json`; they come first in the bootstrap
/// list ([`bootstrap_list`]).
pub(super) const MAX_CONTACTS: usize = 48;
/// One `get_peers` round for a game's dedicated servers (`FindServers`).
const SERVER_LOOKUP_TIMEOUT: Duration = Duration::from_secs(3);
const DHT_RESOLVE_TIMEOUT: Duration = Duration::from_secs(5);

/// One `Start` session of the role (policy §5).
///
/// The invisible endpoint lives for the whole session with a one-time key
/// that is never stored. It refuses every incoming connection before TLS and
/// carries all downloads, so mode switches never interrupt them. The public
/// endpoint exists only while sharing is enabled, uses the persistent
/// `state/node.key` and is the only endpoint with serving protocols. Both
/// use the relays of `Start.network`: the direct path first, a relay when
/// hole punching fails.
///
/// Lookups use their own read-only DHT node for the whole session, so they
/// survive mode switches; the public DHT node lives with the public endpoint.
/// Both get a new node id and port in every session; only the addresses of
/// their contacts are kept (`state/net/dht-contacts.json`, policy §5).
pub(super) struct Session {
    pub(super) store: PackStore,
    pub(super) controller: ServeController,
    network: NetworkOptions,
    /// `network.relays` as iroh URLs; empty: relay is off.
    pub(super) relays: Vec<RelayUrl>,
    /// Failures and bans of providers over all downloads of the session (§8).
    pub(super) health: Arc<PeerHealth>,
    /// Pooled QUIC connections to blob providers shared by all downloads.
    pub(super) pool: Arc<ConnectionPool>,
    /// Shared per-peer AIMD concurrency budgets across concurrent downloads.
    pub(super) budget: Arc<PeerBudget>,
    /// True for dedicated headless `dodged-seed` (`PublicNode`), false for
    /// desktop launcher nodes.
    dedicated_seeder: bool,
    state_root: PathBuf,
    pub(super) invisible: Router,
    pub(super) public: Option<Router>,
    /// The bootstrap list ([`bootstrap_list`]) of `network`; empty (nothing
    /// configured, or nothing saved, resolved or in the snapshot) means no
    /// DHT node.
    pub(super) dht_bootstrap: Vec<SocketAddr>,
    /// A loopback DHT network (tests, harness): the DHT socket and the
    /// `DGWHO1` addresses stay on loopback, and the snapshot of the build is
    /// not used. True when every resolved bootstrap address is a loopback
    /// one.
    dht_loopback: bool,
    started: Instant,
    pub(super) search: Option<Arc<MainlineBackend>>,
    pub(super) public_dht: Option<MainlineBackend>,
    pub(super) ports: PublicPorts,
    /// The tip wallet of the public node's `DGWHO1` record.
    pub(super) tip_wallet: Arc<RwLock<Option<[u8; 32]>>>,
    /// The seeders registered at this node while it is public (§5.4).
    directory: Arc<Directory>,
    /// The change offers the public node gives away (§5.5).
    pub(super) changes: Arc<crate::Offers>,
    /// Persistent 5-digit VIP referral directory (`dodged/referrals/1`).
    pub(super) referrals: Arc<crate::Referrals>,
    /// The nodes that gave offers to this session's searches, the latest
    /// last: a later search asks the known ones of them first.
    pub(super) offer_nodes: Arc<Mutex<Vec<Provider>>>,
    /// How the public node is reached: what an open node answered to its
    /// probe, and whether open nodes hold its record.
    pub(super) reach: Arc<Mutex<Reach>>,
    /// The round of [`Self::upkeep`] in flight.
    pub(super) round: Option<tokio::task::JoinHandle<()>>,
    /// Tests: the public node has no address of its own, like a node behind
    /// a NAT; its connections out still find a direct path.
    pub(super) behind_nat: bool,
}

/// Fixed UDP ports of the public side: QUIC of the public endpoint and the
/// DHT socket that answers `DGWHO1`. Zero lets the OS choose (the launcher);
/// a seed behind a firewall fixes both.
#[derive(Clone, Copy, Debug, Default)]
pub struct PublicPorts {
    pub quic: u16,
    pub dht: u16,
}

impl Session {
    pub(super) async fn bind(
        store: PackStore,
        controller: ServeController,
        network: NetworkOptions,
        state_root: PathBuf,
        ports: PublicPorts,
    ) -> anyhow::Result<Self> {
        let relays = network.relays.iter().map(|url| url.parse());
        let relays = relays.collect::<Result<Vec<RelayUrl>, _>>()?;
        let endpoint = bind_endpoint(
            SecretKey::generate(),
            &relays,
            false,
            0,
            EndpointProfile::Client,
        )
        .await?;
        let invisible = Router::builder(endpoint)
            .incoming_filter(Arc::new(|_| IncomingFilterOutcome::Reject))
            .spawn();
        // The public names, the snapshot of the build and the Board are the
        // public Mainline network: a session without it (a private network,
        // the tests) never asks them.
        let mainline = network.mainline;
        let names = match mainline {
            true => MAINLINE_BOOTSTRAP.map(String::from).to_vec(),
            false => Vec::new(),
        };
        let own = &network.dht_bootstrap;
        let (own, names) = tokio::join!(resolve_dht_bootstrap(own), resolve_dht_bootstrap(&names));
        let dht_loopback = !(own.is_empty() && names.is_empty())
            && own.iter().chain(&names).all(|node| node.ip().is_loopback());
        let mut dht_bootstrap = Vec::new();
        // Names that did not resolve (no DNS at start) leave the contacts
        // and the snapshot.
        if network.dht() {
            let contacts = load_contacts(&state_root, dht_loopback);
            // So are the nodes of the Board: an entry into Mainline only.
            let (board, snapshot) = if mainline && !dht_loopback {
                (board_nodes(&network.board_nodes), shuffled_snapshot())
            } else {
                (Vec::new(), Vec::new())
            };
            dht_bootstrap = bootstrap_list(&contacts, &own, &board, &snapshot, &names);
        }
        let referrals = Arc::new(crate::Referrals::open(state_root.join("referrals.json")));
        let mut session = Self {
            store,
            controller,
            network,
            relays,
            health: Arc::default(),
            pool: Arc::default(),
            budget: Arc::default(),
            dedicated_seeder: false,
            state_root,
            invisible,
            public: None,
            dht_bootstrap,
            dht_loopback,
            started: Instant::now(),
            search: None,
            public_dht: None,
            ports,
            tip_wallet: Arc::default(),
            directory: Arc::default(),
            changes: Arc::default(),
            referrals,
            offer_nodes: Arc::default(),
            reach: Arc::default(),
            round: None,
            behind_nat: false,
        };
        session.search = session.bind_dht(None).await?.map(Arc::new);
        eprintln!(
            "net role: started (dht_bootstrap={}, relays={})",
            session.dht_bootstrap.len(),
            session.relays.len()
        );
        Ok(session)
    }

    /// A DHT node: read-only for lookups without `public`, otherwise the
    /// public node on the fixed DHT port answering `DGWHO1` for `public`.
    async fn bind_dht(&self, public: Option<&Endpoint>) -> anyhow::Result<Option<MainlineBackend>> {
        let Some(first) = self.dht_bootstrap.first() else {
            return Ok(None);
        };
        let loopback = self.dht_loopback;
        let port = public.map_or(0, |_| self.ports.dht);
        let make_whoami = || {
            public.map(|endpoint| {
                let (endpoint, tip_wallet) = (endpoint.clone(), self.tip_wallet.clone());
                let addrs = Refreshed::new(RECORD_ADDRS_FRESH);
                whoami_responder(move |nonce| {
                    let tip_wallet = *tip_wallet.read().ok()?;
                    let addrs = addrs.get(Instant::now(), || record_addrs(&endpoint, loopback));
                    whoami_answer(&endpoint, addrs, tip_wallet, nonce)
                })
            })
        };
        if loopback {
            let listen = SocketAddr::new(first.ip(), port);
            return Ok(Some(
                MainlineBackend::bind(listen, &self.dht_bootstrap, make_whoami()).await?,
            ));
        }
        let v6 = SocketAddr::new(Ipv6Addr::UNSPECIFIED.into(), port);
        match MainlineBackend::bind(v6, &self.dht_bootstrap, make_whoami()).await {
            Ok(backend) => Ok(Some(backend)),
            Err(v6_error) => {
                let addr_in_use = v6_error
                    .chain()
                    .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
                    .any(|io| io.kind() == std::io::ErrorKind::AddrInUse);
                if addr_in_use {
                    return Err(v6_error);
                }
                let v4 = SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), port);
                MainlineBackend::bind(v4, &self.dht_bootstrap, make_whoami())
                    .await
                    .map(Some)
                    .map_err(|_| v6_error)
            }
        }
    }

    /// Whether the public endpoint has an address its `DGWHO1` record can
    /// carry: a global address of an own interface. Until an open node
    /// answers a probe this alone says whether the node is open.
    fn has_own_address(&self) -> bool {
        let public = self.public.as_ref().filter(|_| !self.behind_nat);
        public.is_some_and(|public| !record_addrs(public.endpoint(), self.dht_loopback).is_empty())
    }

    /// Whether the public node is open ([`Reach::open`]): it announces in
    /// the DHT only then.
    pub(super) fn is_open(&self) -> bool {
        let reach = self.reach.lock().expect("reach lock");
        reach.open(self.has_own_address(), Instant::now())
    }

    /// `Status.reachability`: open by the answer of an open node, or by the
    /// own address alone; registered at open nodes; or closed.
    pub(super) fn reachability(&self) -> Reachability {
        let (now, reach) = (Instant::now(), self.reach.lock().expect("reach lock"));
        if reach.confirmed(now) {
            Reachability::Open
        } else if reach.open(self.has_own_address(), now) {
            Reachability::Unknown
        } else if self.public.is_some() && reach.registered(now) {
            Reachability::Registered
        } else {
            Reachability::Closed
        }
    }

    /// The public node looks after itself, on the tick of the role and when
    /// its roots or its mode change; `own` are the release roots it seeds.
    /// - An open node announces the keys of [`announce_keys`]: `own` (the
    ///   `changesRoot` of its offers among them: main announces it as a
    ///   release root) and the roots of its directory; any other node
    ///   announces nothing.
    /// - When due and no round is in flight, a round starts off the loop:
    ///   it probes, and registers `own` at open nodes unless the node is
    ///   confirmed open ([`Round`]).
    pub(super) fn upkeep(&mut self, own: &BTreeSet<[u8; 32]>) {
        let (now, open) = (Instant::now(), self.is_open());
        let (Some(public), Some(dht)) = (self.public.as_ref(), self.public_dht.as_mut()) else {
            return;
        };
        let keys = if open {
            let mut extra = self.directory.roots(now);
            extra.extend(self.referrals.roots(unix_now()));
            announce_keys(own.iter().copied(), extra)
        } else {
            Vec::new()
        };
        dht.announce_only(keys);
        let dht_port = dht.listen_addr().port();

        let Some(search) = self.search.as_ref() else {
            return;
        };
        if self
            .round
            .as_ref()
            .is_some_and(|round| !round.is_finished())
        {
            return;
        }
        let roots = own.iter().copied().collect::<Vec<_>>();
        let (probe, register) = {
            let reach = self.reach.lock().expect("reach lock");
            let probe = reach.probe_due(now);
            // A node registers unless it is confirmed open; a probe may end
            // that: its round registers too.
            let register = probe || !reach.confirmed(now);
            (probe, register && reach.register_due(&roots, now))
        };
        if !probe && !register {
            return;
        }
        let lookup = |key: DhtKey| -> Lookup {
            Box::pin(search.find_providers(key, DHT_LOOKUP_TIMEOUT, peers::OPEN_NODES_WANTED))
        };
        let roots = roots.iter().filter(|_| register);
        let round = Round {
            endpoint: public.endpoint().clone(),
            relays: self.relays.clone(),
            reach: self.reach.clone(),
            open_nodes: lookup(open_key()),
            probe: probe.then_some(dht_port),
            tip_wallet: self.tip_wallet.read().ok().and_then(|wallet| *wallet),
            roots: roots
                .map(|root| (*root, lookup(content_key(root))))
                .collect(),
        };
        self.round = Some(tokio::spawn(round.run()));
    }

    /// Announces a release root at once while the node is open (protocol
    /// §5.2); a no-op otherwise: the IP is not published for nothing.
    /// [`Self::upkeep`] keeps the announces right afterwards.
    pub(super) fn announce(&mut self, root: [u8; 32]) -> anyhow::Result<()> {
        if !self.is_open() {
            return Ok(());
        }
        match self.public_dht.as_mut() {
            Some(dht) => dht.announce(content_key(&root)),
            None => Ok(()),
        }
    }

    pub(super) fn unannounce(&mut self, root: [u8; 32]) {
        if let Some(dht) = self.public_dht.as_mut() {
            dht.unannounce(content_key(&root));
        }
    }

    /// Searches the providers of release `root` in the background for
    /// [`ROOT_LOOKUP_FRESH`] and sends each to `found` the moment it is
    /// known; `None` after the last one. None without a DHT node.
    /// - The sockets of `first` (providers known before) are asked first,
    ///   then the candidates the DHT names, each confirmed by `DGWHO1`
    ///   ([`MainlineBackend::search`]).
    /// - Each confirmed node, the first [`NODES_PER_SEARCH`] of the search, is
    ///   asked from the invisible endpoint for the seeders registered for
    ///   the root at it ([`peers::find`]): an open node is asked as soon as
    ///   it is known, not after the candidates.
    pub(super) fn search(
        &self,
        root: [u8; 32],
        first: Vec<SocketAddr>,
        found: tokio::sync::mpsc::Sender<([u8; 32], Option<Provider>)>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        search_root(
            self.search.as_ref()?,
            self.invisible.endpoint().clone(),
            self.relays.clone(),
            root,
            first,
            found,
        )
    }

    /// What a search of `root` finds within [`DHT_LOOKUP_TIMEOUT`], up to
    /// `wanted` providers, each once: tests, and the count of seeders of a
    /// release (`CountSeeders`).
    pub(super) fn find_providers(
        &self,
        root: [u8; 32],
        wanted: usize,
    ) -> Option<impl std::future::Future<Output = Vec<Provider>> + Send + 'static> {
        let (found, mut providers) = tokio::sync::mpsc::channel(32);
        let search = self.search(root, Vec::new(), found)?;
        Some(async move {
            let mut all = Vec::<Provider>::new();
            let _ = tokio::time::timeout(DHT_LOOKUP_TIMEOUT, async {
                while all.len() < wanted {
                    let Some((_, Some(provider))) = providers.recv().await else {
                        break;
                    };
                    let id = provider.record.endpoint_id;
                    if all.iter().all(|known| known.record.endpoint_id != id) {
                        all.push(provider);
                    }
                }
            })
            .await;
            search.abort();
            all
        })
    }

    /// Sockets announced for the servers of `game`, from the lookup node.
    pub(super) fn find_servers(
        &self,
        game: GameKey,
    ) -> Option<impl std::future::Future<Output = Vec<SocketAddr>> + Send + 'static> {
        Some(
            self.search
                .as_ref()?
                .find_peers(server_key(&game), SERVER_LOOKUP_TIMEOUT),
        )
    }

    /// The offers to `game` of at most [`MAX_ASKED_NODES`] nodes, asked by
    /// `changes/1` from the invisible endpoint (design §9а.8): first the
    /// nodes of `known` this session met, then the providers of
    /// `changesRoot(game)` a search finds ([`Self::search`]). It ends after
    /// [`FIND_OFFERS_TIME`], or once every asked node answered and nothing
    /// new came for [`OFFERS_QUIET`]. This node's own public endpoint and a
    /// node that does not answer give nothing. Without a DHT node only the
    /// known ones are asked. Nodes known only by their relay are asked
    /// within [`RELAY_ASKED_NODES`], one network gives at most
    /// [`MAX_OFFERS`] offers and one of them its relay share
    /// ([`take_offers`]).
    pub(super) fn find_offers(
        &self,
        game: [u8; 32],
        known: &[[u8; 32]],
    ) -> impl std::future::Future<Output = Vec<FoundOffer>> + Send + 'static {
        let met = self.offer_nodes.clone();
        let known: Vec<Provider> = {
            let met = met.lock().expect("offer nodes lock");
            let of = |id: &[u8; 32]| met.iter().find(|node| node.record.endpoint_id == *id);
            known.iter().filter_map(of).cloned().collect()
        };
        let (tx, mut providers) = tokio::sync::mpsc::channel(64);
        let search = self.search(changes_root(&game), Vec::new(), tx);
        let (endpoint, relays) = (self.invisible.endpoint().clone(), self.relays.clone());
        let own = self
            .public
            .as_ref()
            .map(|public| *public.endpoint().id().as_bytes());
        async move {
            let ask = |node: Provider| {
                let (endpoint, addr) = (endpoint.clone(), node.responder_addr(&relays));
                async move {
                    let offers = match addr {
                        Some(addr) => crate::changes::ask(&endpoint, addr, game).await,
                        None => Ok(Vec::new()),
                    };
                    (node, offers.unwrap_or_default())
                }
            };
            let mut asked = Asked::new(own);
            let mut asks = tokio::task::JoinSet::new();
            for node in known {
                if asked.admit(&node) {
                    asks.spawn(ask(node));
                }
            }
            let mut found = Vec::new();
            let mut searching = true;
            let ends = tokio::time::sleep(FIND_OFFERS_TIME);
            // Armed by the first node of the search: until then the search
            // may take its whole time.
            let quiet = tokio::time::sleep(FIND_OFFERS_TIME);
            let mut armed = false;
            tokio::pin!(ends, quiet);
            loop {
                searching &= asked.ids.len() < MAX_ASKED_NODES;
                if !searching && asks.is_empty() {
                    break;
                }
                tokio::select! {
                    _ = &mut ends => break,
                    _ = &mut quiet, if armed && asks.is_empty() => break,
                    next = providers.recv(), if searching => {
                        match next {
                            Some((_, Some(node))) if asked.admit(&node) => {
                                asks.spawn(ask(node));
                                armed = true;
                                quiet.as_mut().reset(tokio::time::Instant::now() + OFFERS_QUIET);
                            }
                            Some(_) => {}
                            None => searching = false,
                        }
                    }
                    Some(Ok((node, offers))) = asks.join_next(), if !asks.is_empty() => {
                        if armed {
                            quiet.as_mut().reset(tokio::time::Instant::now() + OFFERS_QUIET);
                        }
                        if !offers.is_empty() {
                            remember(&met, &node);
                        }
                        take_offers(&mut found, &node, offers);
                    }
                }
            }
            if let Some(search) = search {
                search.abort();
            }
            found
        }
    }

    /// Stores `signed` locally (and announces its topic if public) and pushes
    /// it over iroh `dodged/referrals/1` to open DODGED nodes discovered via DHT.
    pub(super) fn publish_referral(
        &self,
        code: String,
        signed: Vec<u8>,
    ) -> impl std::future::Future<Output = u32> + Send + 'static {
        let local_ok = self.referrals.put(&signed, unix_now());
        let local_bonus = u32::from(local_ok && self.public.is_some());
        let search = self.search.clone();
        let endpoint = self.invisible.endpoint().clone();
        let relays = self.relays.clone();
        let own = self
            .public
            .as_ref()
            .map(|p| *p.endpoint().id().as_bytes());
        async move {
            let Some(search) = search else {
                return local_bonus;
            };
            let lookup_time = Duration::from_secs(2);
            let mut nodes = search
                .find_providers(open_key(), lookup_time, 16)
                .await;
            if let Some(own_id) = own {
                nodes.retain(|n| n.record.endpoint_id != own_id);
            }
            let remote = crate::referrals::publish_to(&endpoint, &relays, nodes, &code, signed).await;
            local_bonus.saturating_add(remote)
        }
    }

    /// Resolves signed records for 5-digit `code` from local storage, direct
    /// DHT announcers of `referral_root(code)`, and open DODGED nodes over iroh.
    pub(super) fn find_referral(
        &self,
        code: String,
    ) -> impl std::future::Future<Output = Vec<Vec<u8>>> + Send + 'static {
        let local = self.referrals.get(&code, unix_now());
        let search = self.search.clone();
        let endpoint = self.invisible.endpoint().clone();
        let relays = self.relays.clone();
        let own = self
            .public
            .as_ref()
            .map(|p| *p.endpoint().id().as_bytes());
        async move {
            let mut seen = BTreeSet::new();
            let mut out = Vec::new();
            for rec in local {
                if seen.insert(rec.clone()) {
                    out.push(rec);
                }
            }
            let Some(search) = search else {
                return out;
            };
            let root = dodged_sdk_proto::referral::referral_root(&code);
            let lookup_time = Duration::from_secs(2);
            let (mut direct, mut open_nodes) = tokio::join!(
                search.find_providers(content_key(&root), lookup_time, 8),
                search.find_providers(open_key(), lookup_time, 16),
            );
            if let Some(own_id) = own {
                direct.retain(|n| n.record.endpoint_id != own_id);
                open_nodes.retain(|n| n.record.endpoint_id != own_id);
            }
            let remote = crate::referrals::find_at(
                &endpoint,
                &relays,
                direct,
                open_nodes,
                &code,
                dodged_ipc::MAX_REFERRAL_RECORDS,
            )
            .await;
            for rec in remote {
                if seen.insert(rec.clone()) {
                    out.push(rec);
                    if out.len() >= dodged_ipc::MAX_REFERRAL_RECORDS {
                        break;
                    }
                }
            }
            out
        }
    }

    /// `Status.dht_unreachable`: the DHT is on, the session is older than
    /// `after` and its lookup node knows no other node — or there is no
    /// lookup node, because nothing was there to start it from.
    pub(super) fn dht_unreachable(&self, after: Duration) -> bool {
        if !self.network.dht() || self.started.elapsed() < after {
            return false;
        }
        self.search.as_ref().is_none_or(|search| {
            let stats = search.stats();
            stats.routing_table_size + stats.routing_table_size_v6 == 0
        })
    }

    /// Writes the contacts of the lookup node to `state/net` and what they
    /// show of their uptime to its book (best effort).
    pub(super) fn save_contacts(&self) {
        let Some(search) = self.search.as_ref() else {
            return;
        };
        let answers = search.answers();
        let mut contacts: Vec<SocketAddr> = answers.iter().map(|(addr, _)| *addr).collect();
        contacts.retain(|addr| self.dht_loopback || is_global_unicast(addr.ip()));
        contacts.truncate(MAX_CONTACTS);
        if contacts.is_empty() {
            return;
        }
        let path = self.state_root.join("dht-contacts.json");
        let written = std::fs::create_dir_all(&self.state_root)
            .map_err(anyhow::Error::from)
            .and_then(|()| dodged_package::replace_file(&path, &serde_json::to_vec(&contacts)?));
        if let Err(error) = written {
            eprintln!("net role: DHT contacts not saved: {error}");
        }
        let now = unix_now();
        let answers: Vec<(SocketAddr, Option<u64>)> = (answers.into_iter())
            .map(|(addr, ago)| (addr, ago.map(|ago| now.saturating_sub(ago.as_secs()))))
            .collect();
        let mut book = uptime::load(&self.state_root);
        uptime::observe(&mut book, &answers, now);
        uptime::remember_own(&mut book, &self.own_ips());
        if let Err(error) = uptime::save(&self.state_root, &book) {
            eprintln!("net role: DHT uptime not saved: {error}");
        }
    }

    /// The addresses of this session's endpoints: of its interfaces and the
    /// ones the relays see.
    fn own_ips(&self) -> Vec<IpAddr> {
        (std::iter::once(&self.invisible).chain(self.public.as_ref()))
            .flat_map(|router| {
                router
                    .endpoint()
                    .addr()
                    .ip_addrs()
                    .copied()
                    .collect::<Vec<_>>()
            })
            .map(|addr| addr.ip())
            .collect()
    }

    /// The nodes for a place on the Board (`BoardNodes`, policy §5): the
    /// candidates of the uptime book — never an address of this host or of
    /// a network it had in any session, none while this session knows no
    /// public address of its own — and how many of `written` stayed silent
    /// for an hour.
    pub(super) fn board_nodes(&self, written: &[SocketAddr]) -> (Vec<SocketAddr>, usize) {
        let mut book = uptime::load(&self.state_root);
        let now = unix_now();
        let mine = self.own_ips();
        let max = dodged_ipc::MAX_PLACE_NODES;
        let candidates = uptime::candidates(&mut book, now, &mine, is_own_address, max);
        if let Err(error) = uptime::save(&self.state_root, &book) {
            eprintln!("net role: DHT uptime not saved: {error}");
        }
        (candidates, uptime::silent(&book, written, now))
    }

    /// Marks this session as a dedicated headless seeder (`dodged-seed`) so
    /// its public endpoint binds with `EndpointProfile::DedicatedSeeder`.
    pub(super) fn with_dedicated_seeder(mut self) -> Self {
        self.dedicated_seeder = true;
        self
    }

    pub(super) fn mode(&self) -> Mode {
        if self.public.is_some() {
            Mode::Public
        } else {
            Mode::Invisible
        }
    }

    /// The public side is built completely before it is installed, so a
    /// failed switch leaves the session invisible; a failed shutdown is logged.
    pub(super) async fn set_mode(&mut self, mode: Mode) -> anyhow::Result<()> {
        match (mode, self.public.take()) {
            (Mode::Public, None) => {
                let key = load_or_create_node_key(&self.state_root)?;
                let (portmapper, port) = (self.network.portmapper, self.ports.quic);
                let profile = if self.dedicated_seeder {
                    EndpointProfile::DedicatedSeeder
                } else {
                    EndpointProfile::DesktopSeeder
                };
                let endpoint = bind_endpoint(key, &self.relays, portmapper, port, profile).await?;
                if !self.relays.is_empty() {
                    // Let iroh pick a home relay quickly so the first DGWHO1
                    // and open-node registration carry a reachable relay URL.
                    let _ = tokio::time::timeout(
                        Duration::from_millis(1500),
                        endpoint.online(),
                    )
                    .await;
                }
                let dht = match self.bind_dht(Some(&endpoint)).await {
                    Ok(dht) => dht,
                    Err(error) => {
                        endpoint.close().await;
                        return Err(error);
                    }
                };
                (self.directory, self.reach) = Default::default();
                let (directory, changes, referrals) = (
                    self.directory.clone(),
                    self.changes.clone(),
                    self.referrals.clone(),
                );
                let router = serving_router(
                    endpoint,
                    &self.store,
                    &self.controller,
                    directory,
                    changes,
                    referrals,
                );
                self.public = Some(router);
                self.public_dht = dht;
            }
            (Mode::Invisible, Some(public)) => {
                self.public_dht = None;
                if let Some(round) = self.round.take() {
                    round.abort();
                }
                (self.directory, self.reach) = Default::default();
                if let Err(error) = public.shutdown().await {
                    eprintln!("net role: public endpoint shutdown failed: {error:#}");
                }
            }
            (_, public) => self.public = public,
        }
        Ok(())
    }

    /// Open connections with peers on both endpoints, from iroh's own
    /// per-endpoint connection counters.
    pub(super) fn peers(&self) -> u16 {
        let open = |router: &Router| {
            let socket = &router.endpoint().metrics().socket;
            socket
                .num_conns_opened
                .get()
                .saturating_sub(socket.num_conns_closed.get())
        };
        let total = open(&self.invisible) + self.public.as_ref().map_or(0, open);
        u16::try_from(total).unwrap_or(u16::MAX)
    }

    pub(super) async fn shutdown(mut self) -> anyhow::Result<()> {
        self.save_contacts();
        self.pool.close_all();
        if let Some(search) = &self.search {
            search.cancel();
        }
        self.set_mode(Mode::Invisible).await?;
        self.invisible.shutdown().await?;
        Ok(())
    }
}

/// Shared background DHT + open-node directory search for `root`.
pub(super) fn search_root(
    dht: &MainlineBackend,
    endpoint: Endpoint,
    relays: Vec<RelayUrl>,
    root: [u8; 32],
    first: Vec<SocketAddr>,
    found: tokio::sync::mpsc::Sender<([u8; 32], Option<Provider>)>,
) -> Option<tokio::task::JoinHandle<()>> {
    let mut confirmed = dht.search(content_key(&root), first);
    Some(tokio::spawn(async move {
        let mut finds = tokio::task::JoinSet::new();
        let mut asked = BTreeSet::new();
        let ends = tokio::time::sleep(ROOT_LOOKUP_FRESH);
        tokio::pin!(ends);
        loop {
            let providers = tokio::select! {
                _ = &mut ends => break,
                _ = found.closed() => break,
                provider = confirmed.recv() => {
                    let Some(provider) = provider else {
                        break;
                    };
                    if asked.len() < NODES_PER_SEARCH && asked.insert(provider.record.endpoint_id) {
                        let (endpoint, relays) = (endpoint.clone(), relays.clone());
                        let node = [provider.clone()];
                        finds.spawn(async move {
                            peers::find(&endpoint, &relays, &node, root).await
                        });
                    }
                    vec![provider]
                }
                Some(seeders) = finds.join_next(), if !finds.is_empty() => {
                    seeders.unwrap_or_default()
                }
            };
            for provider in providers {
                if found.send((root, Some(provider))).await.is_err() {
                    return;
                }
            }
        }
        let _ = found.send((root, None)).await;
    }))
}

/// After the first node of its search, [`Session::find_offers`] ends once
/// every asked node answered and no new node came for this long: a search
/// of the DHT does not end by itself.
const OFFERS_QUIET: Duration = Duration::from_secs(3);

/// Nodes that gave offers a session keeps (in memory only: a new session of
/// the role starts without them, design §10).
const MET_OFFER_NODES: usize = 4 * MAX_ASKED_NODES;

/// `node` gave offers: it is the latest of `met`, the oldest beyond
/// [`MET_OFFER_NODES`] goes.
fn remember(met: &Mutex<Vec<Provider>>, node: &Provider) {
    let mut met = met.lock().expect("offer nodes lock");
    met.retain(|known| known.record.endpoint_id != node.record.endpoint_id);
    met.push(node.clone());
    if met.len() > MET_OFFER_NODES {
        met.remove(0);
    }
}

/// The network of a node that gave offers (design §9а.3): the /24 or /48 of
/// the address it confirmed by `DGWHO1`, `relay` for a seeder known only by
/// its relay.
fn offers_net(node: &Provider) -> String {
    match node.record.addrs.is_empty() {
        true => RELAY_NET.to_owned(),
        false => crate::candidates::network(node.responder.ip()).to_string(),
    }
}

/// The network of every node known only by its relay ([`offers_net`]).
const RELAY_NET: &str = "relay";

/// Nodes known only by their relay that one [`Session::find_offers`] asks:
/// an open node may name any number of them, their keys cost nothing and
/// they are all of one network, so they never take all the places.
const RELAY_ASKED_NODES: usize = 8;

/// The nodes one [`Session::find_offers`] asks.
pub(super) struct Asked {
    pub(super) ids: BTreeSet<[u8; 32]>,
    relay: usize,
}

impl Asked {
    /// Nothing asked yet; `own` (this node's public key) is never asked.
    pub(super) fn new(own: Option<[u8; 32]>) -> Self {
        Self {
            ids: BTreeSet::from_iter(own),
            relay: 0,
        }
    }

    /// Whether `node` is asked: once, and one known only by its relay
    /// within [`RELAY_ASKED_NODES`].
    pub(super) fn admit(&mut self, node: &Provider) -> bool {
        let relay = offers_net(node) == RELAY_NET;
        if (relay && self.relay >= RELAY_ASKED_NODES) || !self.ids.insert(node.record.endpoint_id) {
            return false;
        }
        self.relay += usize::from(relay);
        true
    }
}

/// Takes the `offers` of `node` into `found`: at most [`MAX_OFFERS`]
/// of one network (relay is one, design §9а.3), [`MAX_FOUND_OFFERS`] in
/// all. A node known only by its relay gives its share of the relay
/// network, so the order of answers does not matter: neither the first
/// network nor the first relay nodes push out the others.
pub(super) fn take_offers(found: &mut Vec<FoundOffer>, node: &Provider, offers: Vec<Vec<u8>>) {
    let net = offers_net(node);
    let of_net = found.iter().filter(|found| found.net == net).count();
    let per_node = match net == RELAY_NET {
        true => MAX_OFFERS / RELAY_ASKED_NODES,
        false => MAX_OFFERS,
    };
    let room = (MAX_FOUND_OFFERS - found.len())
        .min(MAX_OFFERS.saturating_sub(of_net))
        .min(per_node);
    found.extend(offers.into_iter().take(room).map(|offer| FoundOffer {
        offer,
        node: node.record.endpoint_id,
        net: net.clone(),
    }));
}

/// The contacts a previous session saved: global unicast addresses only (or
/// loopback ones on a loopback network), at most [`MAX_CONTACTS`].
fn load_contacts(state_root: &Path, loopback: bool) -> Vec<SocketAddr> {
    let saved: Vec<SocketAddr> = std::fs::read(state_root.join("dht-contacts.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let usable = |addr: &SocketAddr| {
        addr.port() != 0 && (is_global_unicast(addr.ip()) || loopback && addr.ip().is_loopback())
    };
    let mut contacts = saved.into_iter().filter(usable).collect::<Vec<_>>();
    contacts.truncate(MAX_CONTACTS);
    contacts
}

/// An endpoint with the relays `relays` (none: relay is off), with port
/// mapping only when `portmapper` is set and bounded QUIC stream/window limits.
async fn bind_endpoint(
    key: SecretKey,
    relays: &[RelayUrl],
    portmapper: bool,
    port: u16,
    profile: EndpointProfile,
) -> anyhow::Result<Endpoint> {
    let relay_mode = if relays.is_empty() {
        RelayMode::Disabled
    } else {
        RelayMode::custom(relays.iter().cloned())
    };
    let portmapper = if portmapper {
        PortmapperConfig::default()
    } else {
        PortmapperConfig::Disabled
    };
    let mut transport = QuicTransportConfig::builder()
        .max_concurrent_uni_streams(0u32.into())
        .datagram_receive_buffer_size(None)
        .datagram_send_buffer_size(0)
        .keep_alive_interval(Duration::from_secs(15));
    transport = match profile {
        EndpointProfile::Client => transport
            .max_concurrent_bidi_streams(0u32.into())
            .stream_receive_window(CLIENT_STREAM_RECEIVE_WINDOW.into())
            .receive_window(CLIENT_RECEIVE_WINDOW.into())
            .send_window(CLIENT_SEND_WINDOW),
        EndpointProfile::DesktopSeeder => transport
            .max_concurrent_bidi_streams(DESKTOP_MAX_PEER_STREAMS.into())
            .stream_receive_window(SERVER_STREAM_RECEIVE_WINDOW.into())
            .receive_window(SERVER_RECEIVE_WINDOW.into())
            .send_window(DESKTOP_SERVER_SEND_WINDOW),
        EndpointProfile::DedicatedSeeder => transport
            .max_concurrent_bidi_streams(DEDICATED_MAX_PEER_STREAMS.into())
            .stream_receive_window(SERVER_STREAM_RECEIVE_WINDOW.into())
            .receive_window(SERVER_RECEIVE_WINDOW.into())
            .send_window(DEDICATED_SERVER_SEND_WINDOW),
    };
    let transport = transport.build();
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(key)
        .relay_mode(relay_mode)
        .transport_config(transport)
        .portmapper_config(portmapper);
    if port != 0 {
        builder = builder
            .bind_addr(SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), port))?
            .bind_addr_with_opts(
                SocketAddr::new(Ipv6Addr::UNSPECIFIED.into(), port),
                BindOpts::default().set_is_required(false),
            )?;
    }
    // The local relay of the tests has a self-signed certificate.
    #[cfg(test)]
    let builder = builder.ca_tls_config(iroh::tls::CaTlsConfig::insecure_skip_verify());
    Ok(builder.bind().await?)
}

/// The only place that registers serving ALPNs (protocol §5.1, §5.4, §5.5); used
/// for the public endpoint. The data protocols share the slots and limits of
/// `controller`, and the connections of all of them share its places: the
/// filter validates the address of an incoming connection and refuses one
/// beyond the limits before its handshake, and each accepted connection
/// holds a place.
fn serving_router(
    endpoint: Endpoint,
    store: &PackStore,
    controller: &ServeController,
    directory: Arc<Directory>,
    changes: Arc<crate::Offers>,
    referrals: Arc<crate::Referrals>,
) -> Router {
    let blobs = DirectBlobsProtocol::with_controller(
        &PackBlobStore::new(store.clone()),
        controller.clone(),
    );
    let outboard = crate::OutboardProtocol::new(store.clone(), controller.clone());
    Router::builder(endpoint)
        .incoming_filter(controller.incoming_filter())
        .accept(crate::BLOBS_ALPN, Placed::new(blobs, controller))
        .accept(crate::OUTBOARD_ALPN, Placed::new(outboard, controller))
        .accept(
            crate::PEERS_ALPN,
            Placed::new(
                PeersProtocol::new(directory).with_controller(controller.clone()),
                controller,
            ),
        )
        .accept(
            crate::CHANGES_ALPN,
            Placed::new(
                crate::ChangesProtocol::new(changes).with_controller(controller.clone()),
                controller,
            ),
        )
        .accept(
            crate::REFERRALS_ALPN,
            Placed::new(
                crate::ReferralsProtocol::new(referrals).with_controller(controller.clone()),
                controller,
            ),
        )
        .spawn()
}

/// Resolves "host:port" DHT bootstrap entries at session start, all at once,
/// each within [`DHT_RESOLVE_TIMEOUT`]: the addresses in the order of the
/// entries, of each entry its first IPv4 and its first IPv6 address.
/// Unresolved names are skipped.
async fn resolve_dht_bootstrap(entries: &[String]) -> Vec<SocketAddr> {
    let lookups = entries.iter().cloned().map(|entry| {
        tokio::spawn(tokio::time::timeout(
            DHT_RESOLVE_TIMEOUT,
            tokio::net::lookup_host(entry),
        ))
    });
    let mut nodes = Vec::new();
    for lookup in lookups.collect::<Vec<_>>() {
        if let Ok(Ok(Ok(addrs))) = lookup.await {
            let addrs = addrs.collect::<Vec<_>>();
            let first = |v4: bool| addrs.iter().find(|addr| addr.is_ipv4() == v4);
            nodes.extend(first(true).into_iter().chain(first(false)));
        }
    }
    nodes
}

/// The `DGWHO1` record of the public endpoint for request `nonce` and its
/// signature (protocol §5.3). It carries `addrs` (of [`record_addrs`]), the
/// tip wallet and the home relay of the endpoint, when it has one; without
/// an address there is no answer.
pub(super) fn whoami_answer(
    endpoint: &Endpoint,
    addrs: Vec<SocketAddr>,
    tip_wallet: Option<[u8; 32]>,
    nonce: &[u8; 16],
) -> Option<(Vec<u8>, [u8; 64])> {
    if addrs.is_empty() {
        return None;
    }
    let record = whoami::Record {
        endpoint_id: *endpoint.id().as_bytes(),
        nonce: *nonce,
        addrs,
        tip_wallet,
        relay_url: (endpoint.addr().relay_urls().next())
            .map(|url| url.to_string())
            .filter(|url| whoami::is_relay_url(url)),
    }
    .encode();
    let signature = endpoint.secret_key().sign(&whoami::signed_message(&record));
    Some((record, signature.to_bytes()))
}

/// [`record_addrs`] are worked out again at most this often for `DGWHO1`
/// answers: a flood of requests costs a signature each, not a socket bound
/// per address ([`is_own_address`]).
const RECORD_ADDRS_FRESH: Duration = Duration::from_secs(1);

/// A value worked out again at most once per `period`.
pub(super) struct Refreshed<T> {
    period: Duration,
    last: Mutex<Option<(Instant, T)>>,
}

impl<T: Clone> Refreshed<T> {
    pub(super) fn new(period: Duration) -> Self {
        Self {
            period,
            last: Mutex::new(None),
        }
    }

    /// The value of `work` at most `period` old at `now`.
    pub(super) fn get(&self, now: Instant, work: impl FnOnce() -> T) -> T {
        let mut last = self.last.lock().expect("refreshed lock");
        match last.as_ref() {
            Some((at, value)) if now.saturating_duration_since(*at) < self.period => value.clone(),
            _ => {
                let value = work();
                *last = Some((now, value.clone()));
                value
            }
        }
    }
}

/// Addresses of a `DGWHO1` record: global unicast addresses of this host's
/// own network interfaces, at most [`MAX_RECORD_ADDRS`]; the bound loopback
/// sockets on a loopback network. With a relay iroh also learns the address
/// a NAT shows to the outside: nobody reaches the `DGWHO1` port there, so it
/// is neither announced nor answered with.
pub(super) fn record_addrs(endpoint: &Endpoint, loopback: bool) -> Vec<SocketAddr> {
    if loopback {
        let host = |addr: &SocketAddr| match addr {
            SocketAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
            SocketAddr::V6(_) => Ipv6Addr::LOCALHOST.into(),
        };
        let bound = endpoint.bound_sockets();
        bound
            .iter()
            .map(|addr| SocketAddr::new(host(addr), addr.port()))
            .take(MAX_RECORD_ADDRS)
            .collect::<Vec<_>>()
    } else {
        endpoint
            .addr()
            .ip_addrs()
            .copied()
            .filter(|addr| is_global_unicast(addr.ip()) && is_own_address(addr.ip()))
            .take(MAX_RECORD_ADDRS)
            .collect()
    }
}

/// Whether `ip` is assigned to a network interface of this host: the OS
/// binds a socket to no other address.
pub(super) fn is_own_address(ip: IpAddr) -> bool {
    std::net::UdpSocket::bind((ip, 0)).is_ok()
}

/// Persistent key of the public endpoint. Only the role reads it; the invisible
/// endpoint never uses it. A new key is written to a temporary file and
/// renamed, so a crash never leaves a short `node.key`. A link at `node.key`
/// is refused before it is read or written.
pub(super) fn load_or_create_node_key(root: &Path) -> anyhow::Result<SecretKey> {
    std::fs::create_dir_all(root)?;
    let path = root.join("node.key");
    dodged_package::link_free(&path)?;
    match std::fs::read(&path) {
        Ok(bytes) => {
            anyhow::ensure!(bytes.len() == 32, "stored node key has an invalid length");
            let mut raw = [0u8; 32];
            raw.copy_from_slice(&bytes);
            anyhow::ensure!(raw.iter().any(|byte| *byte != 0), "stored node key is zero");
            Ok(SecretKey::from_bytes(&raw))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let key = SecretKey::generate();
            dodged_package::replace_file(&path, &key.to_bytes())?;
            Ok(key)
        }
        Err(error) => Err(error.into()),
    }
}
