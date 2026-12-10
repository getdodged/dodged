//! Reusable headless public node (`PublicNode`) and one-shot `serve_public`
//! entry point shared by `dodged_net_peer` and `dodged-seed`.
//!
//! Runs the same public session as the launcher's network role without IPC:
//! announces selected release roots in Mainline DHT, answers `DGWHO1` and
//! `peers/1`, serves verified objects from `PackStore`, and downloads missing
//! objects over the swarm from the invisible endpoint.

use std::{
    collections::{BTreeSet, HashMap},
    io::{self, Write},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use anyhow::{bail, ensure, Result};
use dodged_ipc::{Limits, Mode, NetworkOptions, ObjectSize, Reachability};
use iroh::{Endpoint, EndpointId, RelayUrl};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{mpsc, Notify},
    task::JoinHandle,
};

use crate::{
    candidates::{Candidates, FALLBACK_AFTER},
    is_global_unicast,
    pack_swarm::AllProvidersFailed,
    ConnectionPool, MainlineBackend, NoProgress, ObjectId, ObjectState, PackStore,
    PackSwarmDownloader, PeerBudget, PeerHealth, Provider, ServeController, DEFAULT_RELAYS,
    MAX_ROOT_ANNOUNCEMENTS, NO_PROGRESS_AFTER,
};

use super::session::{search_root, PublicPorts, Session};
use super::status::{receive_config, serve_config};

/// Default concurrent upload slots for a headless dedicated public seeder.
pub const DEFAULT_PUBLIC_SLOTS: u16 = 32;
/// How many no-progress intervals a headless fetch waits before failing.
const FETCH_PATIENCE: u32 = 3;

/// Configuration for [`PublicNode::start`].
#[derive(Clone, Debug)]
pub struct PublicNodeConfig {
    pub state_root: PathBuf,
    pub ports: PublicPorts,
    pub slots: u16,
    pub upload_bytes_per_second: u64,
    pub download_bytes_per_second: u64,
    pub tip_wallet: Option<[u8; 32]>,
    pub dht_bootstrap: Vec<String>,
    pub relays: Vec<String>,
    pub mainline: bool,
}

impl PublicNodeConfig {
    pub fn new(state_root: PathBuf, ports: PublicPorts) -> Self {
        Self {
            state_root,
            ports,
            slots: DEFAULT_PUBLIC_SLOTS,
            upload_bytes_per_second: 0,
            download_bytes_per_second: 0,
            tip_wallet: None,
            dht_bootstrap: Vec::new(),
            relays: DEFAULT_RELAYS.map(String::from).to_vec(),
            mainline: true,
        }
    }
}

/// Live status snapshot of a running [`PublicNode`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicNodeStatus {
    pub endpoint_id: String,
    pub addrs: Vec<String>,
    pub dht_addr: Option<String>,
    pub reachability: Reachability,
    pub announced_roots: usize,
    pub dht_announced: usize,
    pub dht_routing_v4: usize,
    pub dht_routing_v6: usize,
    pub peers: u16,
    pub bytes_sent: u64,
    pub objects: usize,
    pub tip_wallet: Option<String>,
}

/// Running headless public DODGED node: serves every object in `PackStore`,
/// announces a dynamic set of release roots, and provides [`PublicFetcher`]
/// handles for background swarm downloads.
pub struct PublicNode {
    session: Session,
    announced: BTreeSet<[u8; 32]>,
    receive: ServeController,
    discovery: Arc<PublicDiscovery>,
    tip_wallet: Option<[u8; 32]>,
}

impl PublicNode {
    pub async fn start(store: PackStore, config: PublicNodeConfig) -> Result<Self> {
        let limits = Limits {
            slots: config.slots.max(1),
            upload_bytes_per_second: config.upload_bytes_per_second,
            download_bytes_per_second: config.download_bytes_per_second,
        };
        let relays = if config.relays.is_empty() && config.mainline {
            DEFAULT_RELAYS.map(String::from).to_vec()
        } else {
            config.relays
        };
        let network = NetworkOptions {
            mainline: config.mainline,
            dht_bootstrap: config.dht_bootstrap,
            relays,
            ..NetworkOptions::default()
        };
        network.validate().map_err(anyhow::Error::msg)?;
        let controller = ServeController::new(serve_config(limits))?;
        let receive = ServeController::new(receive_config(
            config.download_bytes_per_second,
            false,
            0,
        ))?;
        let mut session = Session::bind(
            store,
            controller,
            network,
            config.state_root.clone(),
            config.ports,
        )
        .await?
        .with_dedicated_seeder();
        if let Some(wallet) = config.tip_wallet {
            if let Ok(mut guard) = session.tip_wallet.write() {
                *guard = Some(wallet);
            }
        }
        session.set_mode(Mode::Public).await?;
        let public = session
            .public
            .as_ref()
            .map(|router| router.endpoint().clone())
            .ok_or_else(|| anyhow::anyhow!("public endpoint is not bound"))?;
        // Wait briefly for a usable address so initial DGWHO1 records carry it.
        if session.public_dht.is_some() {
            for _ in 0..10 {
                let ready = public
                    .addr()
                    .ip_addrs()
                    .any(|addr| !config.mainline || is_global_unicast(addr.ip()));
                if ready {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
        let candidates = Candidates::open(&config.state_root, session.relays.clone());
        let discovery = PublicDiscovery::new(candidates);
        Ok(Self {
            session,
            announced: BTreeSet::new(),
            receive,
            discovery,
            tip_wallet: config.tip_wallet,
        })
    }

    pub fn store(&self) -> &PackStore {
        &self.session.store
    }

    /// Replaces the set of announced release roots (capped at
    /// [`MAX_ROOT_ANNOUNCEMENTS`]) and refreshes DHT announcements at once.
    pub fn set_roots(&mut self, roots: BTreeSet<[u8; 32]>) {
        let next: BTreeSet<[u8; 32]> = roots
            .into_iter()
            .take(MAX_ROOT_ANNOUNCEMENTS)
            .collect();
        for removed in self.announced.difference(&next) {
            self.session.unannounce(*removed);
        }
        for added in next.difference(&self.announced) {
            let _ = self.session.announce(*added);
        }
        self.announced = next;
        self.session.upkeep(&self.announced);
    }

    pub fn upkeep(&mut self) {
        self.session.upkeep(&self.announced);
    }

    pub fn save_contacts(&self) {
        self.session.save_contacts();
        self.discovery.save_candidates();
    }

    /// Cloneable handle for downloading release objects in background tasks
    /// without blocking the node's upkeep or control loop.
    pub fn fetcher(&self) -> PublicFetcher {
        PublicFetcher {
            invisible: self.session.invisible.endpoint().clone(),
            store: self.session.store.clone(),
            health: self.session.health.clone(),
            pool: self.session.pool.clone(),
            budget: self.session.budget.clone(),
            relays: self.session.relays.clone(),
            search: self.session.search.clone(),
            receive: self.receive.clone(),
            discovery: self.discovery.clone(),
        }
    }

    pub async fn status(&self) -> PublicNodeStatus {
        let public = self.session.public.as_ref().map(|r| r.endpoint());
        let endpoint_id = public
            .map(|e| e.id().to_string())
            .unwrap_or_default();
        let addrs = public
            .map(|e| {
                e.addr()
                    .ip_addrs()
                    .map(|addr| addr.to_string())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let dht = self.session.public_dht.as_ref();
        let dht_addr = dht.map(|d| d.listen_addr().to_string());
        let dht_announced = dht.map_or(0, |d| d.announced());
        let (dht_routing_v4, dht_routing_v6) = dht
            .map(|d| {
                let s = d.stats();
                (s.routing_table_size, s.routing_table_size_v6)
            })
            .unwrap_or((0, 0));
        let bytes_sent = self.session.controller.stats().await.bytes_sent;
        PublicNodeStatus {
            endpoint_id,
            addrs,
            dht_addr,
            reachability: self.session.reachability(),
            announced_roots: self.announced.len(),
            dht_announced,
            dht_routing_v4,
            dht_routing_v6,
            peers: self.session.peers(),
            bytes_sent,
            objects: self.session.store.objects().len(),
            tip_wallet: self
                .tip_wallet
                .map(|w| blake3::Hash::from_bytes(w).to_hex().to_string()),
        }
    }

    pub async fn shutdown(self) -> Result<()> {
        self.discovery.shutdown();
        self.session.shutdown().await
    }
}

/// Marker error: no peer in the current round returned a verified object size.
#[derive(Debug)]
struct NoSource;

impl std::fmt::Display for NoSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no provider told the size of the object")
    }
}

/// Fatal error: Bao-verified object size violates the caller's bound.
#[derive(Debug)]
struct SizeBoundExceeded {
    size: u64,
    max: u64,
}

impl std::fmt::Display for SizeBoundExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "object size {} exceeds the bound {}", self.size, self.max)
    }
}

impl std::error::Error for SizeBoundExceeded {}

struct DiscoveryState {
    candidates: Candidates,
    searches: HashMap<[u8; 32], JoinHandle<()>>,
}

/// Shared DHT root-search and candidate hub across all concurrent
/// [`PublicFetcher::fetch_object`] tasks on a [`PublicNode`]. One active
/// search per root serves all sibling fetches without cancelling each other.
struct PublicDiscovery {
    state: Mutex<DiscoveryState>,
    updated: Notify,
    found_tx: mpsc::Sender<([u8; 32], Option<Provider>)>,
    consumer: Mutex<Option<JoinHandle<()>>>,
}

impl PublicDiscovery {
    fn new(candidates: Candidates) -> Arc<Self> {
        let (found_tx, mut found_rx) = mpsc::channel::<([u8; 32], Option<Provider>)>(64);
        let this = Arc::new(Self {
            state: Mutex::new(DiscoveryState {
                candidates,
                searches: HashMap::new(),
            }),
            updated: Notify::new(),
            found_tx,
            consumer: Mutex::new(None),
        });
        let weak = Arc::downgrade(&this);
        let consumer = tokio::spawn(async move {
            while let Some((root, provider)) = found_rx.recv().await {
                let Some(discovery) = weak.upgrade() else {
                    break;
                };
                {
                    let mut st = discovery.state.lock().unwrap_or_else(|e| e.into_inner());
                    match provider {
                        Some(provider) => st.candidates.learn(root, provider),
                        None => {
                            st.searches.remove(&root);
                        }
                    }
                }
                discovery.updated.notify_waiters();
            }
        });
        *this.consumer.lock().unwrap_or_else(|e| e.into_inner()) = Some(consumer);
        this
    }

    fn save_candidates(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let _ = st.candidates.save();
    }

    fn shutdown(&self) {
        if let Some(consumer) = self
            .consumer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            consumer.abort();
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let aborted: Vec<[u8; 32]> = st
            .searches
            .drain()
            .map(|(root, handle)| {
                handle.abort();
                root
            })
            .collect();
        for root in aborted {
            st.candidates.search_stopped(&root);
        }
        let _ = st.candidates.save();
    }
}

impl Drop for PublicDiscovery {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// RAII registration for one `PublicFetcher::fetch_object` invocation:
/// releases its `Candidates` tracking slot on return or cancellation while
/// leaving shared root searches alive for sibling tasks.
struct FetchTicket {
    discovery: Arc<PublicDiscovery>,
    request_id: u64,
}

impl FetchTicket {
    fn new(discovery: Arc<PublicDiscovery>, request_id: u64) -> Self {
        {
            let mut st = discovery.state.lock().unwrap_or_else(|e| e.into_inner());
            st.candidates.begin(request_id);
        }
        Self {
            discovery,
            request_id,
        }
    }
}

impl Drop for FetchTicket {
    fn drop(&mut self) {
        let mut st = self
            .discovery
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.candidates.finish(self.request_id);
    }
}

/// Background downloader handle created by [`PublicNode::fetcher`].
#[derive(Clone)]
pub struct PublicFetcher {
    invisible: Endpoint,
    store: PackStore,
    health: Arc<PeerHealth>,
    pool: Arc<ConnectionPool>,
    budget: Arc<PeerBudget>,
    relays: Vec<RelayUrl>,
    search: Option<Arc<MainlineBackend>>,
    receive: ServeController,
    discovery: Arc<PublicDiscovery>,
}

impl PublicFetcher {
    pub fn store(&self) -> &PackStore {
        &self.store
    }

    /// Downloads and verifies object `hash` under release roots `roots` into
    /// `PackStore`, returning its verified byte size. Already-complete objects
    /// matching `size` return immediately without touching the network.
    pub async fn fetch_object(
        &self,
        roots: &[[u8; 32]],
        hash: [u8; 32],
        size: ObjectSize,
    ) -> Result<u64> {
        let bound = match size {
            ObjectSize::Exact(n) | ObjectSize::Bounded(n) => n,
        };
        ensure!(
            bound > 0 && bound <= dodged_package::MAX_OBJECT_BYTES,
            "invalid object size bound: {bound}"
        );
        let id = ObjectId::from_bytes(hash);
        if let Some(exact) = local_complete_size(&self.store, id, size) {
            return Ok(exact);
        }
        ensure!(!roots.is_empty(), "fetch_object requires at least one root");

        let ticket = FetchTicket::new(self.discovery.clone(), next_fetch_id());
        let patience = NO_PROGRESS_AFTER * FETCH_PATIENCE;

        loop {
            let notified = self.discovery.updated.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            let (peers, waited) = {
                let mut st = self
                    .discovery
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some(dht) = &self.search {
                    let wanted = st.candidates.roots_to_look_up(ticket.request_id, roots);
                    for root in wanted {
                        if st.searches.contains_key(&root) {
                            continue;
                        }
                        let first = st.candidates.known_responders(&root);
                        if let Some(handle) = search_root(
                            dht,
                            self.invisible.clone(),
                            self.relays.clone(),
                            root,
                            first,
                            self.discovery.found_tx.clone(),
                        ) {
                            st.candidates.search_started(root);
                            st.searches.insert(root, handle);
                        }
                    }
                }
                let searching = roots.iter().any(|root| st.searches.contains_key(root));
                let waited = st.candidates.waited(ticket.request_id);
                let fallback = !searching || waited >= FALLBACK_AFTER;
                let peers = st.candidates.select(
                    ticket.request_id,
                    roots,
                    Vec::new(),
                    fallback,
                    |peer| self.health.is_banned(peer),
                );
                (peers, waited)
            };
            if waited >= patience {
                bail!(
                    "no verified data from providers for {} s",
                    waited.as_secs()
                );
            }
            if peers.is_empty() {
                if self.search.is_none() {
                    bail!("no providers available and DHT is disabled");
                }
                tokio::select! {
                    _ = &mut notified => {}
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                }
                continue;
            }

            let sources: Vec<EndpointId> = peers.iter().map(|p| p.id).collect();
            let probe_peers = peers.clone();
            let downloader =
                PackSwarmDownloader::new(self.invisible.clone(), self.store.clone(), peers)?
                    .with_peer_health(self.health.clone())
                    .with_connection_pool(self.pool.clone())
                    .with_peer_budget(self.budget.clone())
                    .with_receive_limit(self.receive.clone())
                    .with_no_progress_after(NO_PROGRESS_AFTER);
            let credit = downloader.credit();
            let outcome = async {
                let exact =
                    resolve_object_size(&self.invisible, &self.store, &probe_peers, id, size)
                        .await?;
                downloader.download(id, exact).await
            }
            .await;

            let pieces = std::mem::take(&mut *credit.lock().unwrap_or_else(|e| e.into_inner()));
            let had_credit = !pieces.is_empty();
            if had_credit {
                let mut st = self
                    .discovery
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let _ = st.candidates.delivered(roots, &pieces);
                let _ = st.candidates.save_if_due(Duration::from_secs(10));
            }

            match outcome {
                Ok(report) => return Ok(report.size),
                Err(error) => {
                    if let Some((silent, busy)) = classify_source_failure(&error, &sources) {
                        {
                            let mut st = self
                                .discovery
                                .state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            if had_credit {
                                st.candidates.progressed(ticket.request_id);
                            } else if busy {
                                st.candidates.busy_waited(ticket.request_id);
                            }
                            st.candidates.round_failed(ticket.request_id, &silent);
                        }
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        continue;
                    }
                    return Err(error);
                }
            }
        }
    }
}

fn local_complete_size(store: &PackStore, id: ObjectId, size: ObjectSize) -> Option<u64> {
    let status = store.status(id).ok()?;
    let matches = status.state == ObjectState::Complete
        && match size {
            ObjectSize::Exact(exact) => status.size == exact,
            ObjectSize::Bounded(max) => status.size > 0 && status.size <= max,
        };
    matches.then_some(status.size)
}

/// Resolves an object's exact verified byte size, distinguishing unreachable /
/// non-seeding peers (`NoSource`, retriable on other peers) from an actual
/// Bao-verified size bound violation (`SizeBoundExceeded`, fatal).
async fn resolve_object_size(
    endpoint: &Endpoint,
    store: &PackStore,
    peers: &[crate::DirectPeer],
    id: ObjectId,
    size: ObjectSize,
) -> Result<u64> {
    let max = match size {
        ObjectSize::Exact(exact) => return Ok(exact),
        ObjectSize::Bounded(max) => max,
    };
    if id.0 == dodged_package::empty_hash() {
        return Err(anyhow::Error::new(SizeBoundExceeded { size: 0, max }));
    }
    let probed = crate::object_size(endpoint, store, peers, id, ObjectSize::Bounded(u64::MAX))
        .await
        .map_err(|error| error.context(NoSource))?;
    if probed == 0 || probed > max {
        return Err(anyhow::Error::new(SizeBoundExceeded { size: probed, max }));
    }
    Ok(probed)
}

fn classify_source_failure(
    error: &anyhow::Error,
    sources: &[EndpointId],
) -> Option<(Vec<EndpointId>, bool)> {
    if let Some(stall) = error.downcast_ref::<NoProgress>() {
        Some((stall.silent.clone(), stall.busy))
    } else if error.is::<NoSource>() || error.is::<AllProvidersFailed>() {
        Some((sources.to_vec(), false))
    } else {
        None
    }
}

fn next_fetch_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Headless public seed (`dodged_net_peer`): the role's public session
/// without IPC. The release roots of `store` (v3 manifests, at most
/// [`MAX_ROOT_ANNOUNCEMENTS`]) are announced in Mainline and every object
/// served until Ctrl+C; `state_root` holds the persistent `node.key`.
pub async fn serve_public(
    store: PackStore,
    state_root: PathBuf,
    ports: PublicPorts,
) -> Result<()> {
    let mut node = PublicNode::start(store, PublicNodeConfig::new(state_root, ports)).await?;
    let roots = node
        .store()
        .objects()
        .into_iter()
        .filter(|id| is_release_root(node.store(), *id))
        .take(MAX_ROOT_ANNOUNCEMENTS)
        .map(|id| id.0)
        .collect::<BTreeSet<_>>();
    node.set_roots(roots);
    let status = node.status().await;
    println!("endpoint_id={}", status.endpoint_id);
    println!("endpoint_addrs={:?}", status.addrs);
    println!("dht={:?} announced={}", status.dht_addr, status.dht_announced);
    io::stdout().flush()?;
    let mut report = tokio::time::interval(Duration::from_secs(300));
    let mut upkeep = tokio::time::interval(super::UPKEEP_INTERVAL);
    loop {
        tokio::select! {
            _ = upkeep.tick() => node.upkeep(),
            _ = report.tick() => {
                let status = node.status().await;
                println!(
                    "dht routing_table v4={} v6={} announced={} peers={} sent={}",
                    status.dht_routing_v4,
                    status.dht_routing_v6,
                    status.dht_announced,
                    status.peers,
                    status.bytes_sent,
                );
                io::stdout().flush()?;
            }
            signal = tokio::signal::ctrl_c() => {
                signal?;
                break;
            }
        }
    }
    node.shutdown().await
}

/// Whether a complete object of `store` is the root of a release: a v3
/// manifest of any kind (a game, a curator list, the launcher).
pub fn is_release_root(store: &PackStore, id: ObjectId) -> bool {
    let Ok(status) = store.status(id) else {
        return false;
    };
    let size = status.size;
    status.state == ObjectState::Complete
        && size > 0
        && size <= dodged_package::MAX_MANIFEST_BYTES
        && store
            .read_range(id, crate::ByteRange::new(0, size).unwrap())
            .is_ok_and(|bytes| dodged_package::Manifest::decode_verified(&id.0, &bytes).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_source_failure_distinguishes_peer_errors_from_bound_and_disk_errors() {
        let peer = iroh::SecretKey::from_bytes(&[1; 32]).public();
        let sources = [peer];

        // Peer probe failures (wrapped in NoSource) are retriable.
        let probe_err = anyhow::anyhow!("connection refused").context(NoSource);
        assert_eq!(
            classify_source_failure(&probe_err, &sources),
            Some((vec![peer], false))
        );

        // Verified size-bound violations and disk errors mentioning "size" fail fast.
        let bound_err = anyhow::Error::new(SizeBoundExceeded {
            size: 200_000,
            max: 128 * 1024,
        });
        assert!(classify_source_failure(&bound_err, &sources).is_none());
        let disk_err = anyhow::anyhow!("disk error: file size mismatch");
        assert!(classify_source_failure(&disk_err, &sources).is_none());
    }

    #[tokio::test]
    async fn public_node_start_validates_network_options() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = PackStore::open(dir.path().join("packs"))?.with_free_space_reserve(0);
        let mut cfg = PublicNodeConfig::new(dir.path().to_path_buf(), PublicPorts::default());
        cfg.mainline = false;
        cfg.relays = vec!["ftp://invalid.relay".into()];
        assert!(PublicNode::start(store.clone(), cfg).await.is_err());

        let mut cfg2 = PublicNodeConfig::new(dir.path().to_path_buf(), PublicPorts::default());
        cfg2.mainline = false;
        cfg2.relays = Vec::new();
        cfg2.dht_bootstrap = vec!["not-host-port".into()];
        assert!(PublicNode::start(store, cfg2).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn fetch_object_rejects_invalid_size_bounds() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = PackStore::open(dir.path().join("packs"))?.with_free_space_reserve(0);
        let mut cfg = PublicNodeConfig::new(dir.path().to_path_buf(), PublicPorts::default());
        cfg.mainline = false;
        cfg.relays = Vec::new();
        let node = PublicNode::start(store, cfg).await?;
        let fetcher = node.fetcher();
        let root = [7u8; 32];
        for bad in [
            ObjectSize::Exact(0),
            ObjectSize::Bounded(0),
            ObjectSize::Exact(dodged_package::MAX_OBJECT_BYTES + 1),
            ObjectSize::Bounded(dodged_package::MAX_OBJECT_BYTES + 1),
        ] {
            assert!(fetcher.fetch_object(&[root], root, bad).await.is_err());
        }
        node.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn public_discovery_shares_searches_across_tickets_and_aborts_on_shutdown() {
        let discovery = PublicDiscovery::new(Candidates::default());
        let root = [9u8; 32];
        let request_id = 42;
        let abort_handle = {
            let _ticket1 = FetchTicket::new(discovery.clone(), request_id);
            let ticket2 = FetchTicket::new(discovery.clone(), request_id + 1);
            let task = tokio::spawn(std::future::pending::<()>());
            let abort_handle = task.abort_handle();
            {
                let mut st = discovery.state.lock().unwrap();
                st.candidates.search_started(root);
                st.searches.insert(root, task);
            }
            // Dropping one ticket must NOT kill the shared search while siblings run.
            drop(ticket2);
            tokio::task::yield_now().await;
            assert!(
                !abort_handle.is_finished(),
                "shared search must stay alive when one fetch finishes"
            );
            abort_handle
        };
        discovery.shutdown();
        tokio::task::yield_now().await;
        assert!(
            abort_handle.is_finished(),
            "search task must be aborted on shutdown"
        );
        let st = discovery.state.lock().unwrap();
        assert_eq!(
            st.candidates.roots_to_look_up(request_id + 2, &[root]),
            vec![root],
            "aborted search must be marked search_stopped"
        );
    }
}
