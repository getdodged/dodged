//! Foreground daemon for `dodged-seed serve`: runs [`PublicNode`], serves the
//! local control socket, periodically syncs tracked TON records, downloads
//! missing objects in background tasks, and garbage-collects removed releases.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use anyhow::{bail, ensure, Context, Result};
use dodged_ipc::ObjectSize;
use dodged_net::{
    ByteRange, ObjectId, ObjectState, PackStore, PublicFetcher, PublicNode, PublicNodeConfig,
    PublicPorts, DEFAULT_PUBLIC_SLOTS, STAGING_DIR,
};
use dodged_package::{Hash, Manifest, Package, MAX_MANIFEST_BYTES, MAX_OBJECT_BYTES};
use dodged_ton::lite::config::Network;
use tokio::{
    sync::{mpsc, oneshot, Mutex, Semaphore},
    task::JoinHandle,
};

use crate::{
    control::{ControlRequest, ControlResponse, ControlServer, DaemonStatus},
    state::{
        decode_hex32, store_total_bytes, unix_now, PinEntry, RecordEntry, ReleaseProgress,
        SeedState, SeedStatus,
    },
    ton::TonClient,
};

const UPKEEP_INTERVAL: Duration = Duration::from_secs(30);
const CONTACTS_INTERVAL: Duration = Duration::from_secs(5 * 60);
const MAX_CONTROL_CONNS: usize = 32;
/// Concurrent object fetches shared across all release download jobs in the daemon.
const PARALLEL_FETCH: usize = 4;

#[derive(Clone, Debug)]
pub struct ServeConfig {
    pub state_dir: PathBuf,
    pub network: Network,
    pub ports: PublicPorts,
    pub slots: u16,
    pub upload_bytes_per_second: u64,
    pub download_bytes_per_second: u64,
    pub max_bytes: u64,
    pub tip_wallet: Option<[u8; 32]>,
    pub sync_interval: Duration,
    pub liteservers: Option<PathBuf>,
    pub dht_bootstrap: Vec<String>,
    pub relays: Vec<String>,
    pub mainline: bool,
}

impl ServeConfig {
    /// Renders canonical CLI flags (suitable for `cron`/`systemd`) capturing
    /// every active CLI and `DODGED_SEED_*` environment setting.
    pub fn to_cli_args(&self) -> Vec<String> {
        let mut args = vec![
            "--state".to_owned(),
            self.state_dir.to_string_lossy().into_owned(),
        ];
        if self.network == Network::Testnet {
            args.push("--testnet".to_owned());
        }
        if self.ports.quic != 0 {
            args.push("--quic-port".to_owned());
            args.push(self.ports.quic.to_string());
        }
        if self.ports.dht != 0 {
            args.push("--dht-port".to_owned());
            args.push(self.ports.dht.to_string());
        }
        if self.slots != DEFAULT_PUBLIC_SLOTS {
            args.push("--slots".to_owned());
            args.push(self.slots.to_string());
        }
        if self.upload_bytes_per_second != 0 {
            args.push("--upload-limit".to_owned());
            args.push(self.upload_bytes_per_second.to_string());
        }
        if self.download_bytes_per_second != 0 {
            args.push("--download-limit".to_owned());
            args.push(self.download_bytes_per_second.to_string());
        }
        if self.max_bytes != 0 {
            args.push("--max-bytes".to_owned());
            args.push(self.max_bytes.to_string());
        }
        if let Some(wallet) = self.tip_wallet {
            args.push("--wallet".to_owned());
            args.push(format!("0:{}", hex::encode(wallet)));
        }
        if self.sync_interval.as_secs() != 900 {
            args.push("--sync-interval".to_owned());
            args.push(self.sync_interval.as_secs().to_string());
        }
        if let Some(ref path) = self.liteservers {
            args.push("--liteservers".to_owned());
            args.push(path.to_string_lossy().into_owned());
        }
        for node in &self.dht_bootstrap {
            args.push("--dht-bootstrap".to_owned());
            args.push(node.clone());
        }
        for relay in &self.relays {
            args.push("--relay".to_owned());
            args.push(relay.clone());
        }
        if !self.mainline {
            args.push("--no-mainline".to_owned());
        }
        args
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum JobKey {
    Record(Hash),
    Pin(Hash),
}

struct ActiveJob {
    id: u64,
    manifest: Option<Hash>,
    handle: JoinHandle<()>,
}

enum JobEvent {
    Resolved {
        job_id: u64,
        key: JobKey,
        title: String,
        release_id: Option<u32>,
        manifest: Hash,
        objects: Vec<(String, u64)>,
        bytes_done: u64,
        bytes_total: u64,
    },
    Progress {
        job_id: u64,
        key: JobKey,
        bytes_done: u64,
        bytes_total: u64,
    },
    Completed {
        job_id: u64,
        key: JobKey,
        title: String,
        release_id: Option<u32>,
        manifest: Hash,
        objects: Vec<(String, u64)>,
        bytes_total: u64,
    },
    Failed {
        job_id: u64,
        key: JobKey,
        error: String,
        frozen: bool,
    },
}

impl JobEvent {
    fn id_and_key(&self) -> (u64, JobKey) {
        match *self {
            Self::Resolved { job_id, key, .. }
            | Self::Progress { job_id, key, .. }
            | Self::Completed { job_id, key, .. }
            | Self::Failed { job_id, key, .. } => (job_id, key),
        }
    }
}

/// Typed error marking an on-chain frozen record (which must stop seeding).
#[derive(Debug)]
struct RecordFrozen;

impl std::fmt::Display for RecordFrozen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("record is frozen on chain")
    }
}

impl std::error::Error for RecordFrozen {}

/// Per-job protected in-flight object hashes registered *before* every
/// `fetch_object` / `adopt` so concurrent GC never deletes active downloads.
#[derive(Clone, Default)]
struct ProtectedObjects(Arc<std::sync::Mutex<HashMap<u64, BTreeSet<Hash>>>>);

impl ProtectedObjects {
    fn add(&self, job_id: u64, hash: Hash) {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(job_id).or_default().insert(hash);
    }

    fn add_all(&self, job_id: u64, hashes: impl IntoIterator<Item = Hash>) {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(job_id).or_default().extend(hashes);
    }

    fn release(&self, job_id: u64) {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&job_id);
    }

    fn union(&self) -> BTreeSet<Hash> {
        let map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.values().flatten().copied().collect()
    }
}

/// Shared disk-quota reservation across all concurrent download jobs and
/// live `adopt_staged` operations. Tracks planned `(hash -> size)` per job so
/// concurrent jobs cannot bypass `max_bytes`, shared packs are deduplicated,
/// and already-preallocated `Partial` objects are never double-counted.
#[derive(Clone, Default)]
struct QuotaTracker(Arc<std::sync::Mutex<HashMap<u64, BTreeMap<Hash, u64>>>>);

impl QuotaTracker {
    fn reserve(
        &self,
        job_id: u64,
        max_bytes: u64,
        store: &PackStore,
        wanted: &[(Hash, u64)],
    ) -> Result<()> {
        if max_bytes == 0 {
            return Ok(());
        }
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut planned = BTreeMap::<Hash, u64>::new();
        for objects in all.values() {
            for (&hash, &size) in objects {
                planned
                    .entry(hash)
                    .and_modify(|prev| *prev = (*prev).max(size))
                    .or_insert(size);
            }
        }
        for &(hash, size) in wanted {
            planned
                .entry(hash)
                .and_modify(|prev| *prev = (*prev).max(size))
                .or_insert(size);
        }
        let current = store_total_bytes(store);
        let additional = planned
            .iter()
            .map(|(&hash, &expected)| match store.status(ObjectId::from_bytes(hash)) {
                // Both Complete and preallocated Partial objects are already counted in `current`.
                Ok(status) => expected.saturating_sub(status.size),
                Err(_) => expected,
            })
            .fold(0u64, u64::saturating_add);
        let projected = current.saturating_add(additional);
        if projected > max_bytes {
            bail!(
                "disk quota exceeded: store uses {} bytes, planned downloads need {} more bytes (limit {})",
                current,
                additional,
                max_bytes
            );
        }
        let entry = all.entry(job_id).or_default();
        for &(hash, size) in wanted {
            entry
                .entry(hash)
                .and_modify(|prev| *prev = (*prev).max(size))
                .or_insert(size);
        }
        Ok(())
    }

    fn release(&self, job_id: u64) {
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        all.remove(&job_id);
    }
}

/// RAII cleanup ensuring an aborted or finished job releases its protected
/// hashes and quota reservation even on cancellation/panic.
struct JobCleanup {
    job_id: u64,
    protected: ProtectedObjects,
    quota: QuotaTracker,
}

impl Drop for JobCleanup {
    fn drop(&mut self) {
        self.protected.release(self.job_id);
        self.quota.release(self.job_id);
    }
}

struct Daemon {
    config: ServeConfig,
    state: SeedState,
    node: PublicNode,
    ton: Arc<Mutex<TonClient>>,
    jobs: HashMap<JobKey, ActiveJob>,
    job_tx: mpsc::Sender<JobEvent>,
    next_job_id: u64,
    protected: ProtectedObjects,
    quota: QuotaTracker,
    fetch_slots: Arc<Semaphore>,
    stop: bool,
}

type ControlEnvelope = (
    ControlRequest,
    oneshot::Sender<(ControlResponse, Option<oneshot::Sender<()>>)>,
);

/// Runs the headless seeder daemon until `SIGINT`, `SIGTERM`, or `dodged-seed stop`.
pub async fn run(config: ServeConfig) -> Result<()> {
    // Acquire exclusive `daemon.lock` and lock down `state_dir` permissions BEFORE
    // reading/writing state or opening network sockets.
    let control = ControlServer::bind(&config.state_dir).await?;
    let ton = Arc::new(Mutex::new(TonClient::open(
        config.network,
        &config.state_dir,
        config.liteservers.as_deref(),
    )?));
    let mut state = SeedState::load(&config.state_dir, Some(config.network))?;
    state.save(&config.state_dir)?;

    let store = PackStore::open(config.state_dir.join("packs"))?;
    let mut node_cfg = PublicNodeConfig::new(config.state_dir.clone(), config.ports);
    node_cfg.slots = config.slots.max(1);
    node_cfg.upload_bytes_per_second = config.upload_bytes_per_second;
    node_cfg.download_bytes_per_second = config.download_bytes_per_second;
    node_cfg.tip_wallet = config.tip_wallet;
    node_cfg.dht_bootstrap = config.dht_bootstrap.clone();
    node_cfg.relays = config.relays.clone();
    node_cfg.mainline = config.mainline;

    let mut node = PublicNode::start(store, node_cfg).await?;
    refresh_local_entries(&mut state, node.store());
    state.save(&config.state_dir)?;
    // Clean any crash-orphaned objects from a previous hard stop.
    let _ = state.gc(node.store(), &BTreeSet::new());
    node.set_roots(state.announced_roots());

    let startup = node.status().await;
    eprintln!(
        "dodged-seed serving ({}) endpoint={} addrs=[{}] dht={:?} reachability={:?} roots={}",
        config.network.name(),
        startup.endpoint_id,
        crate::summarize_addrs(&startup.addrs),
        startup.dht_addr,
        startup.reachability,
        startup.announced_roots,
    );

    let (job_tx, mut job_rx) = mpsc::channel::<JobEvent>(128);
    let mut daemon = Daemon {
        config,
        state,
        node,
        ton,
        jobs: HashMap::new(),
        job_tx,
        next_job_id: 1,
        protected: ProtectedObjects::default(),
        quota: QuotaTracker::default(),
        fetch_slots: Arc::new(Semaphore::new(PARALLEL_FETCH)),
        stop: false,
    };

    // Queue sync/download for every tracked entry at startup.
    daemon.queue_all_entries();

    let mut upkeep_tick = tokio::time::interval(UPKEEP_INTERVAL);
    upkeep_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut contacts_tick = tokio::time::interval(CONTACTS_INTERVAL);
    contacts_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut sync_tick =
        tokio::time::interval(daemon.config.sync_interval.max(Duration::from_secs(30)));
    sync_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // First tick fires immediately; we already queued startup sync above.
    sync_tick.tick().await;

    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<ControlEnvelope>(MAX_CONTROL_CONNS);
    let ctrl_slots = Arc::new(Semaphore::new(MAX_CONTROL_CONNS));
    let mut shutdown_signal = Box::pin(wait_shutdown_signal());
    let mut stop_ack: Option<oneshot::Receiver<()>> = None;

    loop {
        if daemon.stop {
            break;
        }
        tokio::select! {
            _ = &mut shutdown_signal => {
                eprintln!("dodged-seed: shutdown signal received");
                break;
            }
            _ = upkeep_tick.tick() => {
                daemon.node.upkeep();
            }
            _ = contacts_tick.tick() => {
                daemon.node.save_contacts();
            }
            _ = sync_tick.tick() => {
                daemon.queue_all_entries();
            }
            Some(event) = job_rx.recv() => {
                daemon.handle_job_event(event);
            }
            // Offload control socket read/write to bounded tasks with I/O timeouts
            // so a stalled client can never freeze the main loop.
            accepted = control.accept() => {
                match accepted {
                    Ok(mut conn) => {
                        let Ok(permit) = ctrl_slots.clone().try_acquire_owned() else {
                            continue;
                        };
                        let ctrl_tx = ctrl_tx.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            let req = match conn.read_request().await {
                                Ok(req) => req,
                                Err(error) => {
                                    let _ = conn
                                        .write_response(&ControlResponse::Error {
                                            error: format!("{error:#}"),
                                        })
                                        .await;
                                    return;
                                }
                            };
                            let (reply_tx, reply_rx) = oneshot::channel();
                            if ctrl_tx.send((req, reply_tx)).await.is_err() {
                                return;
                            }
                            if let Ok((resp, ack)) = reply_rx.await {
                                let _ = conn.write_response(&resp).await;
                                if let Some(ack) = ack {
                                    let _ = ack.send(());
                                }
                            }
                        });
                    }
                    Err(error) => {
                        eprintln!("dodged-seed control accept error: {error:#}");
                    }
                }
            }
            Some((req, reply_tx)) = ctrl_rx.recv() => {
                let resp = daemon.handle_control(req).await;
                let ack = if daemon.stop {
                    let (tx, rx) = oneshot::channel();
                    stop_ack = Some(rx);
                    Some(tx)
                } else {
                    None
                };
                let _ = reply_tx.send((resp, ack));
            }
        }
    }

    // Abort and await every background job before shutting down `PublicNode` so
    // all `PublicFetcher` clones, `FetchGuard`s, and PackStore writers exit cleanly.
    let handles: Vec<JoinHandle<()>> = daemon
        .jobs
        .drain()
        .map(|(_, job)| {
            job.handle.abort();
            job.handle
        })
        .collect();
    for handle in handles {
        let _ = handle.await;
    }
    let _ = daemon.state.save(&daemon.config.state_dir);
    if let Some(rx) = stop_ack {
        let _ = tokio::time::timeout(Duration::from_secs(1), rx).await;
    }
    drop(control);
    daemon.node.shutdown().await
}

async fn wait_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = term {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

impl Daemon {
    fn next_id(&mut self) -> u64 {
        let id = self.next_job_id;
        self.next_job_id = self.next_job_id.wrapping_add(1).max(1);
        id
    }

    fn check_network(&self, expected: Option<&str>) -> Result<()> {
        if let Some(net) = expected {
            ensure!(
                net == self.config.network.name(),
                "daemon runs on {}, not {net}",
                self.config.network.name()
            );
        }
        Ok(())
    }

    fn progress_mut(&mut self, key: JobKey) -> Option<&mut ReleaseProgress> {
        match key {
            JobKey::Record(gk) => self
                .state
                .records
                .get_mut(&hex::encode(gk))
                .map(|e| &mut e.progress),
            JobKey::Pin(mh) => self
                .state
                .pins
                .get_mut(&hex::encode(mh))
                .map(|e| &mut e.progress),
        }
    }

    async fn handle_control(&mut self, req: ControlRequest) -> ControlResponse {
        match req {
            ControlRequest::Status => {
                let node_status = self.node.status().await;
                let stored_bytes = store_total_bytes(self.node.store());
                ControlResponse::Status {
                    status: DaemonStatus {
                        network: self.config.network.name().to_owned(),
                        state_dir: self.config.state_dir.display().to_string(),
                        max_bytes: self.config.max_bytes,
                        stored_bytes,
                        active_downloads: self.jobs.len(),
                        tracked_records: self.state.records.len(),
                        pinned_manifests: self.state.pins.len(),
                        node: node_status,
                    },
                }
            }
            ControlRequest::List => ControlResponse::List {
                snapshot: self.state.snapshot(Some(self.node.store())),
            },
            ControlRequest::AddRecord { game_key, network } => {
                if let Err(error) = self.check_network(network.as_deref()) {
                    return ControlResponse::Error {
                        error: format!("{error:#}"),
                    };
                }
                match decode_hex32(&game_key) {
                    Err(error) => ControlResponse::Error {
                        error: format!("{error:#}"),
                    },
                    Ok(key) => {
                        let hex_key = hex::encode(key);
                        let existed = self.state.records.contains_key(&hex_key);
                        self.state.records.entry(hex_key.clone()).or_insert(RecordEntry {
                            game_key: hex_key.clone(),
                            release_id: 0,
                            manifest: None,
                            progress: ReleaseProgress::pending_now(),
                        });
                        if let Err(error) = self.state.save(&self.config.state_dir) {
                            return ControlResponse::Error {
                                error: format!("save seeds.json: {error:#}"),
                            };
                        }
                        self.spawn_record_job(key);
                        ControlResponse::Ok {
                            message: if existed {
                                format!("record {hex_key} already tracked; sync triggered")
                            } else {
                                format!("added record {hex_key}; syncing from TON")
                            },
                        }
                    }
                }
            }
            ControlRequest::AddPin { manifest, network } => {
                if let Err(error) = self.check_network(network.as_deref()) {
                    return ControlResponse::Error {
                        error: format!("{error:#}"),
                    };
                }
                match decode_hex32(&manifest) {
                    Err(error) => ControlResponse::Error {
                        error: format!("{error:#}"),
                    },
                    Ok(hash) => {
                        let hex_hash = hex::encode(hash);
                        let existed = self.state.pins.contains_key(&hex_hash);
                        self.state.pins.entry(hex_hash.clone()).or_insert(PinEntry {
                            manifest: hex_hash.clone(),
                            progress: ReleaseProgress::pending_now(),
                        });
                        if let Err(error) = self.state.save(&self.config.state_dir) {
                            return ControlResponse::Error {
                                error: format!("save seeds.json: {error:#}"),
                            };
                        }
                        self.spawn_pin_job(hash);
                        ControlResponse::Ok {
                            message: if existed {
                                format!("manifest {hex_hash} already pinned; verifying")
                            } else {
                                format!("pinned manifest {hex_hash}; fetching")
                            },
                        }
                    }
                }
            }
            ControlRequest::Remove {
                target,
                pin_only,
                network,
            } => {
                if let Err(error) = self.check_network(network.as_deref()) {
                    return ControlResponse::Error {
                        error: format!("{error:#}"),
                    };
                }
                match decode_hex32(&target) {
                    Err(error) => ControlResponse::Error {
                        error: format!("{error:#}"),
                    },
                    Ok(hash) => {
                        let target_hex = hex::encode(hash);
                        let to_cancel: Vec<JobKey> = self
                            .jobs
                            .iter()
                            .filter(|(k, job)| match k {
                                JobKey::Pin(mh) => *mh == hash || (!pin_only && job.manifest == Some(hash)),
                                JobKey::Record(gk) if !pin_only => {
                                    *gk == hash
                                        || job.manifest == Some(hash)
                                        || self
                                            .state
                                            .records
                                            .get(&hex::encode(gk))
                                            .and_then(|e| e.manifest.as_deref())
                                            == Some(target_hex.as_str())
                                }
                                JobKey::Record(_) => false,
                            })
                            .map(|(k, _)| *k)
                            .collect();
                        let handles: Vec<JoinHandle<()>> = to_cancel
                            .into_iter()
                            .filter_map(|k| self.jobs.remove(&k))
                            .map(|job| {
                                job.handle.abort();
                                job.handle
                            })
                            .collect();
                        // Await cancelled tasks before GC so dying writers cannot leak files after GC.
                        for handle in handles {
                            let _ = handle.await;
                        }
                        let removed_entries = self.state.remove_target(&hash, pin_only);
                        if let Err(error) = self.state.save(&self.config.state_dir) {
                            return ControlResponse::Error {
                                error: format!("save seeds.json: {error:#}"),
                            };
                        }
                        self.node.set_roots(self.state.announced_roots());
                        let keep = self.protected.union();
                        let (removed_objects, freed_bytes) =
                            self.state.gc(self.node.store(), &keep);
                        ControlResponse::Removed {
                            removed_entries,
                            removed_objects,
                            freed_bytes,
                            message: if removed_entries == 0 {
                                format!("target {target_hex} was not tracked")
                            } else {
                                format!(
                                    "removed {removed_entries} entry(ies), GC'd {removed_objects} object(s) ({freed_bytes} bytes)"
                                )
                            },
                        }
                    }
                }
            }
            ControlRequest::Sync => {
                self.queue_all_entries();
                ControlResponse::Ok {
                    message: format!(
                        "sync started ({} record(s), {} pin(s))",
                        self.state.records.len(),
                        self.state.pins.len()
                    ),
                }
            }
            ControlRequest::Adopt {
                manifest,
                objects,
                network,
            } => {
                if let Err(error) = self.check_network(network.as_deref()) {
                    return ControlResponse::Error {
                        error: format!("{error:#}"),
                    };
                }
                match self.adopt_staged(&manifest, &objects).await {
                    Ok(message) => ControlResponse::Ok { message },
                    Err(error) => ControlResponse::Error {
                        error: format!("{error:#}"),
                    },
                }
            }
            ControlRequest::Stop => {
                self.stop = true;
                ControlResponse::Ok {
                    message: "stopping dodged-seed daemon".to_owned(),
                }
            }
        }
    }

    async fn adopt_staged(
        &mut self,
        manifest_hex: &str,
        objects: &[(String, u64)],
    ) -> Result<String> {
        let manifest_hash = decode_hex32(manifest_hex)?;
        let mut adopt_refs = Vec::with_capacity(objects.len());
        for (hex_id, size) in objects {
            ensure!(
                *size > 0 && *size <= MAX_OBJECT_BYTES,
                "invalid staged object size {size} for {hex_id}"
            );
            adopt_refs.push((decode_hex32(hex_id)?, *size));
        }

        // Cancel and await any active pin download for this same manifest first.
        if let Some(job) = self.jobs.remove(&JobKey::Pin(manifest_hash)) {
            job.handle.abort();
            let _ = job.handle.await;
        }

        let adopt_id = self.next_id();
        let cleanup = JobCleanup {
            job_id: adopt_id,
            protected: self.protected.clone(),
            quota: self.quota.clone(),
        };
        // Enforce shared disk quota across concurrent downloads BEFORE adopting any object.
        self.quota.reserve(
            adopt_id,
            self.config.max_bytes,
            self.node.store(),
            &adopt_refs,
        )?;
        self.protected.add(adopt_id, manifest_hash);
        self.protected
            .add_all(adopt_id, adopt_refs.iter().map(|(h, _)| *h));

        let adopt_result = (|| -> Result<(String, Vec<(String, u64)>)> {
            let store = self.node.store();
            for &(hash, size) in &adopt_refs {
                store
                    .adopt(ObjectId::from_bytes(hash), size)
                    .map_err(|reason| {
                        anyhow::anyhow!("adopt {} failed: {reason:?}", hex::encode(hash))
                    })?;
            }
            inspect_complete_manifest(store, manifest_hash)
        })();

        let (title, full_objects) = match adopt_result {
            Ok(ok) => ok,
            Err(error) => {
                drop(cleanup);
                let _ = self.state.gc(self.node.store(), &self.protected.union());
                clean_staging_dir(&self.config.state_dir.join("packs").join(STAGING_DIR));
                return Err(error);
            }
        };

        let total_bytes: u64 = full_objects.iter().map(|(_, sz)| *sz).sum();
        let hex_root = hex::encode(manifest_hash);
        self.state.pins.insert(
            hex_root.clone(),
            PinEntry {
                manifest: hex_root.clone(),
                progress: ReleaseProgress::seeding_now(title.clone(), full_objects),
            },
        );
        self.state.save(&self.config.state_dir)?;
        self.node.set_roots(self.state.announced_roots());
        drop(cleanup);
        clean_staging_dir(&self.config.state_dir.join("packs").join(STAGING_DIR));
        Ok(format!(
            "adopted and seeding {hex_root} ({title:?}, {total_bytes} bytes)"
        ))
    }

    fn handle_job_event(&mut self, event: JobEvent) {
        let (job_id, key) = event.id_and_key();
        // Ignore stale buffered events from already cancelled or replaced jobs.
        if !self.jobs.get(&key).is_some_and(|job| job.id == job_id) {
            return;
        }
        match event {
            JobEvent::Resolved {
                title,
                release_id,
                manifest,
                objects,
                bytes_done,
                bytes_total,
                ..
            } => {
                if let Some(job) = self.jobs.get_mut(&key) {
                    job.manifest = Some(manifest);
                }
                let manifest_hex = hex::encode(manifest);
                let mut roots_changed = false;
                match key {
                    JobKey::Record(gk) => {
                        if let Some(entry) = self.state.records.get_mut(&hex::encode(gk)) {
                            // Keep a healthy active v1 seeding & GC-protected until v2 completes!
                            let keep_v1 = entry.progress.status == SeedStatus::Seeding
                                && entry.manifest.is_some()
                                && all_objects_complete(
                                    self.node.store(),
                                    &entry.progress.objects,
                                );
                            if keep_v1 {
                                entry.progress.last_error = None;
                                entry.progress.updated_at = unix_now();
                            } else {
                                if let Some(id) = release_id {
                                    entry.release_id = id;
                                }
                                entry.manifest = Some(manifest_hex);
                                apply_resolved(
                                    &mut entry.progress,
                                    title,
                                    objects,
                                    bytes_done,
                                    bytes_total,
                                );
                                roots_changed = true;
                            }
                        }
                    }
                    JobKey::Pin(mh) => {
                        if let Some(entry) = self.state.pins.get_mut(&hex::encode(mh)) {
                            apply_resolved(
                                &mut entry.progress,
                                title,
                                objects,
                                bytes_done,
                                bytes_total,
                            );
                            roots_changed = true;
                        }
                    }
                }
                let _ = self.state.save(&self.config.state_dir);
                if roots_changed {
                    self.node.set_roots(self.state.announced_roots());
                }
            }
            JobEvent::Progress {
                bytes_done,
                bytes_total,
                ..
            } => {
                if let Some(progress) = self.progress_mut(key) {
                    if progress.status != SeedStatus::Seeding {
                        progress.bytes_done = bytes_done;
                        progress.bytes_total = bytes_total;
                    }
                    progress.updated_at = unix_now();
                }
                let _ = self.state.save(&self.config.state_dir);
            }
            JobEvent::Completed {
                title,
                release_id,
                manifest,
                objects,
                bytes_total,
                ..
            } => {
                self.jobs.remove(&key);
                self.protected.release(job_id);
                self.quota.release(job_id);
                let manifest_hex = hex::encode(manifest);
                match key {
                    JobKey::Record(gk) => {
                        if let Some(entry) = self.state.records.get_mut(&hex::encode(gk)) {
                            if let Some(id) = release_id {
                                entry.release_id = id;
                            }
                            entry.manifest = Some(manifest_hex);
                            apply_completed(&mut entry.progress, title, objects, bytes_total);
                        }
                    }
                    JobKey::Pin(mh) => {
                        if let Some(entry) = self.state.pins.get_mut(&hex::encode(mh)) {
                            apply_completed(&mut entry.progress, title, objects, bytes_total);
                        }
                    }
                }
                let _ = self.state.save(&self.config.state_dir);
                self.node.set_roots(self.state.announced_roots());
                // GC any superseded v1-only packs no longer referenced.
                let _ = self.state.gc(self.node.store(), &self.protected.union());
            }
            JobEvent::Failed { error, frozen, .. } => {
                self.jobs.remove(&key);
                self.protected.release(job_id);
                self.quota.release(job_id);
                eprintln!("dodged-seed job {key:?} failed: {error}");
                let store = self.node.store().clone();
                if let Some(progress) = self.progress_mut(key) {
                    // Keep healthy active v1 seeding on transient TON or v2 update errors
                    // unless the record was frozen on chain or lost local objects.
                    let keep_seeding = !frozen
                        && progress.status == SeedStatus::Seeding
                        && all_objects_complete(&store, &progress.objects);
                    if !keep_seeding {
                        progress.status = SeedStatus::Error;
                    }
                    progress.last_error = Some(error);
                    progress.updated_at = unix_now();
                }
                let _ = self.state.save(&self.config.state_dir);
                self.node.set_roots(self.state.announced_roots());
                // GC any partially downloaded v2 packs or pre-quota descriptors.
                let _ = self.state.gc(self.node.store(), &self.protected.union());
            }
        }
    }

    fn queue_all_entries(&mut self) {
        let record_keys: Vec<Hash> = self
            .state
            .records
            .keys()
            .filter_map(|k| decode_hex32(k).ok())
            .collect();
        for key in record_keys {
            self.spawn_record_job(key);
        }
        let pin_hashes: Vec<Hash> = self
            .state
            .pins
            .iter()
            .filter(|(_, entry)| entry.progress.status != SeedStatus::Seeding)
            .filter_map(|(k, _)| decode_hex32(k).ok())
            .collect();
        for hash in pin_hashes {
            self.spawn_pin_job(hash);
        }
    }

    fn spawn_record_job(&mut self, game_key: Hash) {
        let key = JobKey::Record(game_key);
        if self.jobs.contains_key(&key) {
            return;
        }
        let job_id = self.next_id();
        let existing = self.state.records.get(&hex::encode(game_key)).cloned();
        let initial_manifest = existing
            .as_ref()
            .and_then(|e| e.manifest.as_deref())
            .and_then(|h| decode_hex32(h).ok());
        let fetcher = self.node.fetcher();
        let ton = self.ton.clone();
        let cfg = self.config.clone();
        let tx = self.job_tx.clone();
        let protected = self.protected.clone();
        let quota = self.quota.clone();
        let fetch_slots = self.fetch_slots.clone();
        let handle = tokio::spawn(async move {
            let _cleanup = JobCleanup {
                job_id,
                protected: protected.clone(),
                quota: quota.clone(),
            };
            let res = sync_record(
                &cfg,
                ton,
                fetcher,
                fetch_slots,
                job_id,
                game_key,
                existing,
                &protected,
                &quota,
                &tx,
            )
            .await;
            if let Err(error) = res {
                let frozen = error.is::<RecordFrozen>();
                let _ = tx
                    .send(JobEvent::Failed {
                        job_id,
                        key,
                        error: format!("{error:#}"),
                        frozen,
                    })
                    .await;
            }
        });
        self.jobs.insert(
            key,
            ActiveJob {
                id: job_id,
                manifest: initial_manifest,
                handle,
            },
        );
    }

    fn spawn_pin_job(&mut self, manifest: Hash) {
        let key = JobKey::Pin(manifest);
        if self.jobs.contains_key(&key) {
            return;
        }
        let job_id = self.next_id();
        let fetcher = self.node.fetcher();
        let cfg = self.config.clone();
        let tx = self.job_tx.clone();
        let protected = self.protected.clone();
        let quota = self.quota.clone();
        let fetch_slots = self.fetch_slots.clone();
        // Register root hash before spawning so GC cannot touch it even before the task polls.
        protected.add(job_id, manifest);
        let handle = tokio::spawn(async move {
            let _cleanup = JobCleanup {
                job_id,
                protected: protected.clone(),
                quota: quota.clone(),
            };
            let res = fetch_release(
                &cfg,
                &fetcher,
                &fetch_slots,
                job_id,
                key,
                None,
                None,
                manifest,
                &[manifest],
                &protected,
                &quota,
                &tx,
            )
            .await;
            if let Err(error) = res {
                let _ = tx
                    .send(JobEvent::Failed {
                        job_id,
                        key,
                        error: format!("{error:#}"),
                        frozen: false,
                    })
                    .await;
            }
        });
        self.jobs.insert(
            key,
            ActiveJob {
                id: job_id,
                manifest: Some(manifest),
                handle,
            },
        );
    }
}

fn apply_resolved(
    progress: &mut ReleaseProgress,
    title: String,
    objects: Vec<(String, u64)>,
    bytes_done: u64,
    bytes_total: u64,
) {
    progress.title = title;
    progress.status = SeedStatus::Downloading;
    progress.objects = objects;
    progress.bytes_done = bytes_done;
    progress.bytes_total = bytes_total;
    progress.last_error = None;
    progress.updated_at = unix_now();
}

fn apply_completed(
    progress: &mut ReleaseProgress,
    title: String,
    objects: Vec<(String, u64)>,
    bytes_total: u64,
) {
    progress.title = title;
    progress.status = SeedStatus::Seeding;
    progress.objects = objects;
    progress.bytes_done = bytes_total;
    progress.bytes_total = bytes_total;
    progress.last_error = None;
    progress.updated_at = unix_now();
}

#[allow(clippy::too_many_arguments)]
async fn sync_record(
    config: &ServeConfig,
    ton: Arc<Mutex<TonClient>>,
    fetcher: PublicFetcher,
    fetch_slots: Arc<Semaphore>,
    job_id: u64,
    game_key: Hash,
    existing: Option<RecordEntry>,
    protected: &ProtectedObjects,
    quota: &QuotaTracker,
    tx: &mpsc::Sender<JobEvent>,
) -> Result<()> {
    let on_chain = {
        let mut client = ton.lock().await;
        client.read_release(game_key).await?
    };
    if on_chain.frozen {
        return Err(anyhow::Error::new(RecordFrozen));
    }

    let mut roots = vec![on_chain.manifest];
    if let Some(prev) = existing
        .as_ref()
        .and_then(|e| e.manifest.as_deref())
        .and_then(|hex| decode_hex32(hex).ok())
    {
        if prev != on_chain.manifest {
            roots.push(prev);
        }
    }

    // If already seeding this exact manifest and every object is present, complete immediately.
    if let Some(ref entry) = existing {
        if entry.release_id == on_chain.release_id
            && entry.manifest.as_deref() == Some(hex::encode(on_chain.manifest).as_str())
            && entry.progress.status == SeedStatus::Seeding
            && all_objects_complete(fetcher.store(), &entry.progress.objects)
        {
            let _ = tx
                .send(JobEvent::Completed {
                    job_id,
                    key: JobKey::Record(game_key),
                    title: entry.progress.title.clone(),
                    release_id: Some(on_chain.release_id),
                    manifest: on_chain.manifest,
                    objects: entry.progress.objects.clone(),
                    bytes_total: entry.progress.bytes_total,
                })
                .await;
            return Ok(());
        }
    }

    fetch_release(
        config,
        &fetcher,
        &fetch_slots,
        job_id,
        JobKey::Record(game_key),
        Some(game_key),
        Some(on_chain.release_id),
        on_chain.manifest,
        &roots,
        protected,
        quota,
        tx,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn fetch_release(
    config: &ServeConfig,
    fetcher: &PublicFetcher,
    fetch_slots: &Arc<Semaphore>,
    job_id: u64,
    key: JobKey,
    expected_game_key: Option<Hash>,
    release_id: Option<u32>,
    manifest_hash: Hash,
    roots: &[Hash],
    protected: &ProtectedObjects,
    quota: &QuotaTracker,
    tx: &mpsc::Sender<JobEvent>,
) -> Result<()> {
    let store = fetcher.store();

    // Protect & quota-check the manifest root BEFORE fetching.
    protected.add(job_id, manifest_hash);
    quota.reserve(
        job_id,
        config.max_bytes,
        store,
        &[(manifest_hash, MAX_MANIFEST_BYTES)],
    )?;
    let manifest_len = fetcher
        .fetch_object(roots, manifest_hash, ObjectSize::Bounded(MAX_MANIFEST_BYTES))
        .await
        .context("fetch manifest")?;
    let manifest_bytes = read_complete_object(store, manifest_hash, manifest_len)?;
    let manifest = Manifest::decode_verified(&manifest_hash, &manifest_bytes)?;
    if let Some(gk) = expected_game_key {
        manifest.check_record(&gk)?;
    }
    let title = manifest.page.title.clone();

    // Protect & quota-check descriptor objects BEFORE fetching them.
    let descriptors = manifest_descriptors(&manifest);
    protected.add_all(job_id, descriptors.iter().map(|(h, _)| *h));
    quota.reserve(job_id, config.max_bytes, store, &descriptors)?;
    for &(hash, size) in &descriptors {
        fetcher
            .fetch_object(roots, hash, ObjectSize::Exact(size))
            .await?;
    }

    let objects = collect_manifest_objects(store, manifest_hash, manifest_len, &manifest)?;
    let object_refs: Vec<(Hash, u64)> = objects
        .iter()
        .map(|(h, sz)| Ok((decode_hex32(h)?, *sz)))
        .collect::<Result<_>>()?;
    let bytes_total: u64 = object_refs
        .iter()
        .map(|(_, sz)| *sz)
        .fold(0u64, u64::saturating_add);

    // Protect & reserve quota for every payload object BEFORE downloading.
    protected.add_all(job_id, object_refs.iter().map(|(h, _)| *h));
    quota.reserve(job_id, config.max_bytes, store, &object_refs)?;

    let mut bytes_done = completed_bytes(store, &objects);
    let _ = tx
        .send(JobEvent::Resolved {
            job_id,
            key,
            title: title.clone(),
            release_id,
            manifest: manifest_hash,
            objects: objects.clone(),
            bytes_done,
            bytes_total,
        })
        .await;

    let pending: Vec<(Hash, u64)> = object_refs
        .iter()
        .copied()
        .filter(|&(hash, size)| {
            !matches!(
                store.status(ObjectId::from_bytes(hash)),
                Ok(s) if s.state == ObjectState::Complete && s.size == size
            )
        })
        .collect();
    let mut iter = pending.into_iter();
    let mut active = tokio::task::JoinSet::new();
    let spawn_one = |active: &mut tokio::task::JoinSet<Result<()>>, hash: Hash, size: u64| {
        let fetcher = fetcher.clone();
        let fetch_slots = fetch_slots.clone();
        let roots_vec = roots.to_vec();
        active.spawn(async move {
            let _permit = fetch_slots
                .acquire_owned()
                .await
                .context("daemon fetch slots closed")?;
            fetcher
                .fetch_object(&roots_vec, hash, ObjectSize::Exact(size))
                .await
                .with_context(|| format!("fetch object {}", hex::encode(hash)))?;
            Ok(())
        });
    };
    for _ in 0..PARALLEL_FETCH {
        let Some((hash, size)) = iter.next() else {
            break;
        };
        spawn_one(&mut active, hash, size);
    }
    while let Some(joined) = active.join_next().await {
        let outcome = joined.context("fetch task panicked").and_then(|res| res);
        if let Err(error) = outcome {
            // Abort and await all sibling tasks BEFORE returning so no dying
            // writer can race against `Daemon::handle_job_event(Failed)` GC.
            active.shutdown().await;
            return Err(error);
        }
        bytes_done = completed_bytes(store, &objects);
        let _ = tx
            .send(JobEvent::Progress {
                job_id,
                key,
                bytes_done,
                bytes_total,
            })
            .await;
        if let Some((hash, size)) = iter.next() {
            spawn_one(&mut active, hash, size);
        }
    }

    ensure!(
        all_objects_complete(store, &objects),
        "release {} finished with incomplete objects",
        hex::encode(manifest_hash)
    );
    let _ = tx
        .send(JobEvent::Completed {
            job_id,
            key,
            title,
            release_id,
            manifest: manifest_hash,
            objects,
            bytes_total,
        })
        .await;
    Ok(())
}

fn manifest_descriptors(manifest: &Manifest) -> Vec<(Hash, u64)> {
    let mut out = Vec::new();
    if let Some(game) = manifest.game() {
        out.push((game.content.blake3, game.content.size));
        if let Some(assets) = game.original_assets {
            out.push((assets.blake3, assets.size));
        }
    }
    if let Some(source) = manifest.source() {
        out.push((source.blake3, source.size));
    }
    if let Some(list) = manifest.list() {
        out.push((list.list.blake3, list.list.size));
    }
    out
}

fn read_complete_object(store: &PackStore, hash: Hash, expected_size: u64) -> Result<Vec<u8>> {
    let id = ObjectId::from_bytes(hash);
    let status = store
        .status(id)
        .with_context(|| format!("object {} not in store", hex::encode(hash)))?;
    ensure!(
        status.state == ObjectState::Complete && status.size == expected_size,
        "object {} is incomplete or has unexpected size",
        hex::encode(hash)
    );
    store.read_range(id, ByteRange::new(0, expected_size)?)
}

/// Verifies a manifest, its descriptors, AND that EVERY referenced payload
/// object is `Complete` in `PackStore`, returning `(title, deduplicated_objects)`.
pub fn inspect_complete_manifest(
    store: &PackStore,
    manifest_hash: Hash,
) -> Result<(String, Vec<(String, u64)>)> {
    let id = ObjectId::from_bytes(manifest_hash);
    let status = store
        .status(id)
        .with_context(|| format!("manifest {} not in store", hex::encode(manifest_hash)))?;
    ensure!(
        status.state == ObjectState::Complete && status.size > 0 && status.size <= MAX_MANIFEST_BYTES,
        "manifest object is incomplete or too large"
    );
    let bytes = store.read_range(id, ByteRange::new(0, status.size)?)?;
    let manifest = Manifest::decode_verified(&manifest_hash, &bytes)?;
    let title = manifest.page.title.clone();
    let objects = collect_manifest_objects(store, manifest_hash, status.size, &manifest)?;
    ensure!(
        all_objects_complete(store, &objects),
        "manifest {} is missing one or more complete payload objects in store",
        hex::encode(manifest_hash)
    );
    Ok((title, objects))
}

fn collect_manifest_objects(
    store: &PackStore,
    manifest_hash: Hash,
    manifest_len: u64,
    manifest: &Manifest,
) -> Result<Vec<(String, u64)>> {
    let mut map: BTreeMap<String, u64> = BTreeMap::new();
    let mut add = |hash: Hash, size: u64| {
        map.entry(hex::encode(hash)).or_insert(size);
    };
    add(manifest_hash, manifest_len);
    for img in manifest.page.images() {
        add(img.blake3, img.size);
    }
    if let Some(game) = manifest.game() {
        let content_bytes = read_complete_object(store, game.content.blake3, game.content.size)?;
        let package = Package::new(manifest.clone(), &content_bytes)?;
        if let Some(assets) = game.original_assets {
            let assets_bytes = read_complete_object(store, assets.blake3, assets.size)?;
            let _ = package.decode_original_assets(&assets_bytes)?;
        }
        for obj in package.objects() {
            add(obj.blake3, obj.size);
        }
    }
    if let Some(src_ref) = manifest.source() {
        let src_bytes = read_complete_object(store, src_ref.blake3, src_ref.size)?;
        let src_tree = manifest.decode_source(&src_bytes)?;
        add(src_ref.blake3, src_ref.size);
        for pack in &src_tree.packs {
            add(pack.blake3, pack.size);
        }
    }
    if let Some(list) = manifest.list() {
        let list_bytes = read_complete_object(store, list.list.blake3, list.list.size)?;
        let _ = manifest.decode_list(&list_bytes)?;
        add(list.list.blake3, list.list.size);
        for obj in &list.objects {
            add(obj.blake3, obj.size);
        }
    }
    Ok(map.into_iter().collect())
}

fn all_objects_complete(store: &PackStore, objects: &[(String, u64)]) -> bool {
    !objects.is_empty()
        && objects.iter().all(|(hex_hash, size)| {
            decode_hex32(hex_hash).is_ok_and(|hash| {
                matches!(
                    store.status(ObjectId::from_bytes(hash)),
                    Ok(s) if s.state == ObjectState::Complete && s.size == *size
                )
            })
        })
}

fn completed_bytes(store: &PackStore, objects: &[(String, u64)]) -> u64 {
    objects
        .iter()
        .filter_map(|(hex_hash, _)| {
            let hash = decode_hex32(hex_hash).ok()?;
            Some(store.status(ObjectId::from_bytes(hash)).ok()?.verified_bytes)
        })
        .fold(0u64, u64::saturating_add)
}

/// Checks locally present objects at startup: complete releases transition to
/// `Seeding`, while any previously `Seeding` entry that lost a local pack is
/// demoted back to `Pending` so the daemon re-fetches it.
fn refresh_local_entries(state: &mut SeedState, store: &PackStore) {
    for entry in state.records.values_mut() {
        refresh_entry(entry.manifest.as_deref(), &mut entry.progress, store);
    }
    for entry in state.pins.values_mut() {
        refresh_entry(Some(entry.manifest.as_str()), &mut entry.progress, store);
    }
}

fn refresh_entry(manifest_hex: Option<&str>, progress: &mut ReleaseProgress, store: &PackStore) {
    let complete = manifest_hex
        .and_then(|h| decode_hex32(h).ok())
        .and_then(|root| inspect_complete_manifest(store, root).ok());
    if let Some((title, objects)) = complete {
        let total = objects
            .iter()
            .map(|(_, sz)| *sz)
            .fold(0u64, u64::saturating_add);
        progress.title = title;
        progress.objects = objects;
        progress.bytes_done = total;
        progress.bytes_total = total;
        progress.status = SeedStatus::Seeding;
        progress.last_error = None;
    } else if progress.status == SeedStatus::Seeding {
        progress.status = SeedStatus::Pending;
        progress.bytes_done = completed_bytes(store, &progress.objects);
        progress.updated_at = unix_now();
    }
}

/// Removes leftover files inside `packs/staging` safely (never following links).
pub fn clean_staging_dir(staging_dir: &std::path::Path) {
    if dodged_package::link_free(staging_dir).is_ok_and(|meta| meta.is_some()) {
        let _ = std::fs::remove_dir_all(staging_dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control;
    use dodged_net::package;

    #[test]
    fn quota_tracker_prevents_concurrent_bypass_and_partial_double_counting() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = PackStore::open(dir.path().join("packs"))?.with_free_space_reserve(0);
        let quota = QuotaTracker::default();
        let h1 = [1u8; 32];
        let h2 = [2u8; 32];
        let shared = [3u8; 32];

        // Limit = 1000 bytes. Job 1 reserves 700 -> OK; Job 2 reserves 700 -> rejected!
        quota.reserve(1, 1000, &store, &[(h1, 700)])?;
        assert!(quota.reserve(2, 1000, &store, &[(h2, 700)]).is_err());

        // Job 2 sharing `shared` with Job 1 is deduplicated rather than double-counted.
        quota.release(1);
        quota.reserve(1, 1000, &store, &[(shared, 600), (h1, 200)])?;
        quota.reserve(2, 1000, &store, &[(shared, 600), (h2, 200)])?;
        quota.release(1);
        quota.release(2);

        // Preallocated Partial object in store (600 bytes) must NOT be double-counted on resume.
        store.create(ObjectId::from_bytes(h1), 600)?;
        quota.reserve(3, 1000, &store, &[(h1, 600), (h2, 300)])?;
        assert!(quota.reserve(4, 1000, &store, &[(shared, 200)]).is_err());
        Ok(())
    }

    #[test]
    fn inspect_complete_manifest_rejects_missing_pack_and_refresh_demotes_seeding() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let payload = dir.path().join("payload");
        let out = dir.path().join("out");
        std::fs::create_dir_all(&payload)?;
        std::fs::write(payload.join("Game.exe"), b"MZ test binary")?;
        let report = package::package_native(&[
            payload.to_str().unwrap().to_owned(),
            out.to_str().unwrap().to_owned(),
            "--game-key".to_owned(),
            hex::encode([0x22u8; 32]),
            "--entrypoint".to_owned(),
            "Game.exe".to_owned(),
            "--version".to_owned(),
            "1.0".to_owned(),
            "--title".to_owned(),
            "CompleteCheck".to_owned(),
        ])?;
        let manifest_hex = report["manifestHash"].as_str().unwrap().to_owned();
        let manifest_hash = decode_hex32(&manifest_hex)?;

        let store = PackStore::open(dir.path().join("packs"))?.with_free_space_reserve(0);
        package::stage_package(
            &store,
            &out.join("manifest.json"),
            &out.join("content.json"),
            &payload,
            None,
            None,
            &[],
        )?;
        let (title, objects) = inspect_complete_manifest(&store, manifest_hash)?;
        assert_eq!(title, "CompleteCheck");
        assert!(objects.len() >= 3);

        // Remove one non-manifest payload object -> inspect_complete_manifest must fail,
        // and refresh_local_entries must demote a Seeding pin back to Pending.
        let mut state = SeedState::empty(Network::Testnet);
        state.pins.insert(
            manifest_hex.clone(),
            PinEntry {
                manifest: manifest_hex.clone(),
                progress: ReleaseProgress::seeding_now(title, objects.clone()),
            },
        );
        let victim = objects
            .iter()
            .find(|(h, _)| h != &manifest_hex)
            .map(|(h, _)| decode_hex32(h).unwrap())
            .unwrap();
        store.remove(ObjectId::from_bytes(victim));
        assert!(inspect_complete_manifest(&store, manifest_hash).is_err());

        refresh_local_entries(&mut state, &store);
        assert_eq!(state.pins[&manifest_hex].progress.status, SeedStatus::Pending);
        assert!(state.pins[&manifest_hex].progress.bytes_done < state.pins[&manifest_hex].progress.bytes_total);
        Ok(())
    }

    #[tokio::test]
    async fn healthy_v1_stays_seeding_during_v2_update_and_transient_errors() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state_dir = dir.path().join("state");
        std::fs::create_dir_all(&state_dir)?;
        let store = PackStore::open(state_dir.join("packs"))?.with_free_space_reserve(0);

        let put = |bytes: &[u8]| -> Result<(Hash, u64)> {
            let id = ObjectId::from(blake3::hash(bytes));
            let len = bytes.len() as u64;
            store.create(id, len)?;
            store.write_range(id, 0, bytes)?;
            Ok((id.0, len))
        };
        let (v1_hash, v1_len) = put(b"v1 complete payload")?;
        let (v2_hash, v2_len) = put(b"v2 partial/new payload")?;
        let v1_hex = hex::encode(v1_hash);
        let gk = [0x44u8; 32];
        let gk_hex = hex::encode(gk);

        let mut node_cfg = PublicNodeConfig::new(state_dir.clone(), PublicPorts::default());
        node_cfg.mainline = false;
        node_cfg.relays = Vec::new();
        let node = PublicNode::start(store.clone(), node_cfg).await?;
        let ton = Arc::new(Mutex::new(TonClient::open(Network::Testnet, &state_dir, None)?));
        let (job_tx, _job_rx) = mpsc::channel(8);

        let mut state = SeedState::empty(Network::Testnet);
        state.records.insert(
            gk_hex.clone(),
            RecordEntry {
                game_key: gk_hex.clone(),
                release_id: 1,
                manifest: Some(v1_hex.clone()),
                progress: ReleaseProgress::seeding_now("Game v1".into(), vec![(v1_hex.clone(), v1_len)]),
            },
        );
        let mut daemon = Daemon {
            config: ServeConfig {
                state_dir: state_dir.clone(),
                network: Network::Testnet,
                ports: PublicPorts::default(),
                slots: 2,
                upload_bytes_per_second: 0,
                download_bytes_per_second: 0,
                max_bytes: 0,
                tip_wallet: None,
                sync_interval: Duration::from_secs(600),
                liteservers: None,
                dht_bootstrap: Vec::new(),
                relays: Vec::new(),
                mainline: false,
            },
            state,
            node,
            ton,
            jobs: HashMap::new(),
            job_tx,
            next_job_id: 10,
            protected: ProtectedObjects::default(),
            quota: QuotaTracker::default(),
            fetch_slots: Arc::new(Semaphore::new(PARALLEL_FETCH)),
            stop: false,
        };

        let key = JobKey::Record(gk);
        daemon.jobs.insert(
            key,
            ActiveJob {
                id: 5,
                manifest: Some(v1_hash),
                handle: tokio::spawn(async {}),
            },
        );

        // Stale event from an older job_id (4 != 5) is ignored completely.
        daemon.handle_job_event(JobEvent::Failed {
            job_id: 4,
            key,
            error: "stale failure".into(),
            frozen: true,
        });
        assert!(daemon.jobs.contains_key(&key));
        assert_eq!(daemon.state.records[&gk_hex].progress.status, SeedStatus::Seeding);
        assert!(daemon.state.records[&gk_hex].progress.last_error.is_none());

        // Resolved v2 while v1 is healthy Seeding keeps v1 announced & protected.
        daemon.protected.add(5, v2_hash);
        daemon.handle_job_event(JobEvent::Resolved {
            job_id: 5,
            key,
            title: "Game v2".into(),
            release_id: Some(2),
            manifest: v2_hash,
            objects: vec![(hex::encode(v2_hash), v2_len)],
            bytes_done: 0,
            bytes_total: v2_len,
        });
        assert_eq!(daemon.state.records[&gk_hex].manifest.as_deref(), Some(v1_hex.as_str()));
        assert_eq!(daemon.state.records[&gk_hex].progress.status, SeedStatus::Seeding);

        // Transient failure (frozen = false) keeps v1 Seeding, records last_error, and GCs v2.
        daemon.handle_job_event(JobEvent::Failed {
            job_id: 5,
            key,
            error: "liteserver timeout".into(),
            frozen: false,
        });
        assert_eq!(daemon.state.records[&gk_hex].progress.status, SeedStatus::Seeding);
        assert_eq!(
            daemon.state.records[&gk_hex].progress.last_error.as_deref(),
            Some("liteserver timeout")
        );
        assert!(store.status(ObjectId::from_bytes(v1_hash)).is_ok(), "v1 preserved");
        assert!(store.status(ObjectId::from_bytes(v2_hash)).is_err(), "v2 GC'd on failure");

        // Frozen on chain (frozen = true) demotes Seeding -> Error.
        daemon.jobs.insert(
            key,
            ActiveJob {
                id: 6,
                manifest: Some(v1_hash),
                handle: tokio::spawn(async {}),
            },
        );
        daemon.handle_job_event(JobEvent::Failed {
            job_id: 6,
            key,
            error: "record is frozen on chain".into(),
            frozen: true,
        });
        assert_eq!(daemon.state.records[&gk_hex].progress.status, SeedStatus::Error);
        assert!(daemon.state.announced_roots().is_empty());

        daemon.node.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn daemon_lifecycle_adopt_list_remove_gc_and_stop() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state_dir = dir.path().join("state");
        let cfg = ServeConfig {
            state_dir: state_dir.clone(),
            network: Network::Testnet,
            ports: PublicPorts::default(),
            slots: 4,
            upload_bytes_per_second: 0,
            download_bytes_per_second: 0,
            max_bytes: 0,
            tip_wallet: None,
            sync_interval: Duration::from_secs(600),
            liteservers: None,
            dht_bootstrap: Vec::new(),
            relays: Vec::new(),
            mainline: false,
        };
        let server_task = tokio::spawn(run(cfg));

        // Wait until control socket is ready.
        let mut status = None;
        for _ in 0..40 {
            if let Ok(Some(ControlResponse::Status { status: s })) =
                control::try_send(&state_dir, &ControlRequest::Status).await
            {
                status = Some(s);
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let status = status.context("daemon did not become ready")?;
        assert_eq!(status.network, "testnet");
        assert_eq!(status.node.objects, 0);
        assert_eq!(status.node.announced_roots, 0);

        // Network mismatch on AddRecord must be rejected.
        let mismatch = control::try_send(
            &state_dir,
            &ControlRequest::AddRecord {
                game_key: hex::encode([0x11u8; 32]),
                network: Some("mainnet".into()),
            },
        )
        .await?;
        assert!(matches!(mismatch, Some(ControlResponse::Error { .. })));

        // Package a synthetic game and live-adopt it into the running daemon.
        let payload = dir.path().join("payload");
        let out = dir.path().join("out");
        std::fs::create_dir_all(&payload)?;
        std::fs::write(payload.join("Game.exe"), b"MZ synthetic seed game")?;
        std::fs::write(payload.join("data.bin"), vec![0x42u8; 4096])?;
        let key_hex = hex::encode([0x11u8; 32]);
        let report = package::package_native(&[
            payload.to_str().unwrap().to_owned(),
            out.to_str().unwrap().to_owned(),
            "--game-key".to_owned(),
            key_hex,
            "--entrypoint".to_owned(),
            "Game.exe".to_owned(),
            "--version".to_owned(),
            "1.0".to_owned(),
            "--title".to_owned(),
            "SeedTest".to_owned(),
        ])?;
        let manifest_hex = report["manifestHash"].as_str().unwrap().to_owned();
        let staging_dir = state_dir.join("packs").join(STAGING_DIR);
        std::fs::create_dir_all(&staging_dir)?;
        let staging = PackStore::open(&staging_dir)?.with_free_space_reserve(0);
        package::stage_package(
            &staging,
            &out.join("manifest.json"),
            &out.join("content.json"),
            &payload,
            None,
            None,
            &[],
        )?;
        let staged_objects: Vec<(String, u64)> = staging
            .objects()
            .into_iter()
            .filter_map(|id| {
                let st = staging.status(id).ok()?;
                (st.state == ObjectState::Complete).then(|| (id.hex(), st.size))
            })
            .collect();
        drop(staging);

        let adopt = control::try_send(
            &state_dir,
            &ControlRequest::Adopt {
                manifest: manifest_hex.clone(),
                objects: staged_objects,
                network: Some("testnet".into()),
            },
        )
        .await?;
        assert!(matches!(adopt, Some(ControlResponse::Ok { .. })), "{adopt:?}");

        let listed = control::try_send(&state_dir, &ControlRequest::List).await?;
        let Some(ControlResponse::List { snapshot }) = listed else {
            bail!("expected list response, got {listed:?}");
        };
        assert_eq!(snapshot.pins.len(), 1);
        assert_eq!(snapshot.pins[0].progress.title, "SeedTest");
        assert_eq!(snapshot.pins[0].progress.status, SeedStatus::Seeding);
        assert!(snapshot.pins[0].progress.object_count >= 3);
        assert!(snapshot.total_objects >= 3);

        // Remove unannounces immediately and GCs every object.
        let removed = control::try_send(
            &state_dir,
            &ControlRequest::Remove {
                target: manifest_hex,
                pin_only: true,
                network: Some("testnet".into()),
            },
        )
        .await?;
        match removed {
            Some(ControlResponse::Removed {
                removed_entries,
                removed_objects,
                freed_bytes,
                ..
            }) => {
                assert_eq!(removed_entries, 1);
                assert!(removed_objects >= 3);
                assert!(freed_bytes > 0);
            }
            other => bail!("expected Removed, got {other:?}"),
        }

        let after = control::try_send(&state_dir, &ControlRequest::Status).await?;
        let Some(ControlResponse::Status { status: after }) = after else {
            bail!("expected Status, got {after:?}");
        };
        assert_eq!(after.node.objects, 0);
        assert_eq!(after.node.announced_roots, 0);

        let stopped = control::try_send(&state_dir, &ControlRequest::Stop).await?;
        assert!(matches!(stopped, Some(ControlResponse::Ok { .. })));
        server_task.await??;
        Ok(())
    }
}
