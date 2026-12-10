//! Downloads of the role loop ([`Downloads`]): the ones that wait for a
//! source, the round of each one in flight and its end, the searches of
//! their release roots, their failure and progress events, and `Delivered`
//! for the credit of every round, however it ends. A stale task (cancelled,
//! or its request id reused) never reports.

use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    io::{self, BufWriter, Write},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use dodged_ipc::{write_frame, DeliveredBy, DownloadPeer, DownloadSpec, Event, Fault, Message};
use tokio::{
    sync::{
        mpsc::{channel, Receiver, Sender},
        Notify,
    },
    task::{Id as TaskId, JoinHandle},
};

use iroh::EndpointId;

use crate::{
    candidates::{Candidates, FALLBACK_AFTER},
    pack_swarm::{AllProvidersFailed, ACTIVE_CANDIDATES, DEFAULT_PIECE_SIZE},
    Credit, DirectPeer, NoProgress, ObjectId, PackStore, PackSwarmDownloader, PackSwarmProgress,
    PackSwarmReport, Provider, ServeController,
};

use super::{send_error, session::Session, status::RateMeter};

/// Objects downloaded at once; the rounds of the other downloads wait.
const PARALLEL_DOWNLOADS: usize = 4;
/// Roots searched at once; the downloads of one release share a search.
const DHT_PARALLEL_LOOKUPS: usize = 16;
/// A download fails for its sources after this many no-progress times
/// without a verified byte (policy §5): 15 minutes.
const PATIENCE: u32 = 3;

/// A round younger than this keeps its sources: the ones found meanwhile
/// wait, so that a search which finds them one by one does not restart the
/// round for each.
const KEEP_SOURCES: Duration = Duration::from_secs(5);

/// A round of a download in flight: its request, the sources it asks, the
/// credit of its downloader, reported as `Delivered` however the round ends,
/// and its task. The downloader takes its sources at the start; the ones a
/// search finds later reach the download by a new round.
pub(super) struct Round {
    spec: DownloadSpec,
    credit: Credit,
    sources: Vec<EndpointId>,
    started: Instant,
    task: JoinHandle<()>,
}

impl Round {
    pub(super) fn new(
        spec: DownloadSpec,
        credit: Credit,
        sources: Vec<EndpointId>,
        task: JoinHandle<()>,
    ) -> Self {
        Self {
            spec,
            credit,
            sources,
            started: Instant::now(),
            task,
        }
    }

    /// Whether the round asks fewer sources than a download connects at
    /// first: its roots stay searched, and it takes the sources found.
    fn few_sources(&self) -> bool {
        !self.sources.is_empty() && self.sources.len() < ACTIVE_CANDIDATES
    }

    /// Whether the round is old enough to start again with more sources.
    fn settled(&self) -> bool {
        self.started.elapsed() >= KEEP_SOURCES
    }

    /// Whether a source of the round sent verified bytes not reported yet.
    fn credited(&self) -> bool {
        !self.credit.lock().expect("credit lock").is_empty()
    }
}

/// The end of a download task; `task` tells a stale one (cancelled, or its
/// request id reused by a new `Download`) from the current one.
pub(super) struct DownloadFinished {
    spec: DownloadSpec,
    task: TaskId,
    result: Result<PackSwarmReport, String>,
    /// The round ended without the object for its sources; the download
    /// goes on with others.
    sources: Option<SourcesFailed>,
}

/// How a round ended without the object for its sources.
struct SourcesFailed {
    /// The sources that sent nothing: the download asks them no more.
    silent: Vec<EndpointId>,
    /// Some source was busy: its slot is waited for.
    busy: bool,
}

/// No source told the size of the object: the mark of such an error.
#[derive(Debug)]
struct NoSource;

impl std::fmt::Display for NoSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("no provider told the size of the object")
    }
}

/// Whether `error` ended a round of `sources` because of them: no progress
/// for the no-progress time, no source that told the size, or every source
/// failed. Any other error (the disk, the store, a wrong request) is the
/// download's own and ends it at once.
fn sources_failed(error: &anyhow::Error, sources: &[EndpointId]) -> Option<SourcesFailed> {
    if let Some(stall) = error.downcast_ref::<NoProgress>() {
        Some(SourcesFailed {
            silent: stall.silent.clone(),
            busy: stall.busy,
        })
    } else if error.is::<NoSource>() || error.is::<AllProvidersFailed>() {
        Some(SourcesFailed {
            silent: sources.to_vec(),
            busy: false,
        })
    } else {
        None
    }
}

pub(super) fn local_download_complete(store: &PackStore, spec: &DownloadSpec) -> bool {
    store.has_complete_data(ObjectId::from_bytes(spec.hash), |size| match spec.size {
        dodged_ipc::ObjectSize::Exact(expected) => size == expected,
        dodged_ipc::ObjectSize::Bounded(max) => size > 0 && size <= max,
    })
}

fn build_direct_peers(peers: &[DownloadPeer]) -> anyhow::Result<Vec<DirectPeer>> {
    peers
        .iter()
        .map(|peer| {
            let endpoint_id = iroh::EndpointId::from_bytes(&peer.endpoint_id)
                .map_err(|error| anyhow::anyhow!("invalid peer endpoint id: {error}"))?;
            let mut addr = iroh::EndpointAddr::new(endpoint_id);
            if let Some(ipv4) = peer.ipv4 {
                addr = addr.with_ip_addr(SocketAddr::new(Ipv4Addr::from(ipv4).into(), peer.port));
            }
            if let Some(ipv6) = peer.ipv6 {
                addr = addr.with_ip_addr(SocketAddr::new(Ipv6Addr::from(ipv6).into(), peer.port));
            }
            Ok(DirectPeer::new(addr))
        })
        .collect()
}

fn handle_download_finished(
    output: &mut BufWriter<impl io::Write>,
    objects: &mut BTreeSet<[u8; 32]>,
    finished: DownloadFinished,
) -> anyhow::Result<()> {
    match finished.result {
        Ok(report) => {
            objects.insert(finished.spec.hash);
            write_frame(
                output,
                &Message::Event(Event::DownloadProgress {
                    request_id: finished.spec.request_id,
                    hash: finished.spec.hash,
                    verified_bytes: report.bytes,
                    total_bytes: report.size,
                    peers: report.providers_used as u16,
                }),
            )?;
            write_frame(
                output,
                &Message::Event(Event::DownloadComplete {
                    request_id: finished.spec.request_id,
                    hash: finished.spec.hash,
                    total_bytes: report.size,
                    downloaded_bytes: report.downloaded_bytes,
                    providers_used: report.providers_used as u16,
                }),
            )?;
        }
        Err(reason) => write_frame(
            output,
            &Message::Event(Event::DownloadFailed {
                request_id: finished.spec.request_id,
                hash: finished.spec.hash,
                reason,
            }),
        )?,
    }
    output.flush()?;
    Ok(())
}

/// `Event::Delivered` at the end of a round of `spec`, whether it completed,
/// failed, stalled or was cancelled: who sent the verified bytes its
/// requests fetched. The credit is taken, and a later round requests only
/// what is still missing, so no byte is reported twice.
fn send_credit(
    output: &mut BufWriter<impl io::Write>,
    candidates: &mut Candidates,
    spec: &DownloadSpec,
    credit: &Credit,
) -> anyhow::Result<()> {
    let pieces = std::mem::take(&mut *credit.lock().expect("credit lock"));
    let delivered = candidates.delivered(&spec.roots, &pieces);
    if delivered.is_empty() {
        return Ok(());
    }
    if let Err(error) = candidates.save_if_due(Duration::from_secs(10)) {
        eprintln!("net role: provider cache not saved: {error}");
    }
    let providers = delivered
        .into_iter()
        .map(|provider| DeliveredBy {
            endpoint_id: *provider.endpoint_id.as_bytes(),
            bytes: provider.bytes,
            tip_wallet: provider.tip_wallet,
        })
        .collect();
    write_frame(
        output,
        &Message::Event(Event::Delivered {
            request_id: spec.request_id,
            hash: spec.hash,
            providers,
        }),
    )?;
    output.flush()?;
    Ok(())
}

fn send_download_failed(
    output: &mut BufWriter<impl io::Write>,
    request_id: u64,
    hash: [u8; 32],
    reason: &str,
) -> anyhow::Result<()> {
    write_frame(
        output,
        &Message::Event(Event::DownloadFailed {
            request_id,
            hash,
            reason: reason.to_owned(),
        }),
    )?;
    output.flush()?;
    Ok(())
}

fn send_download_progress(
    output: &mut BufWriter<impl io::Write>,
    progress: PackSwarmProgress,
) -> anyhow::Result<()> {
    write_frame(
        output,
        &Message::Event(Event::DownloadProgress {
            request_id: progress.request_id,
            hash: progress.object.0,
            verified_bytes: progress.verified_bytes.min(progress.size),
            total_bytes: progress.size,
            peers: progress.providers_used as u16,
        }),
    )?;
    output.flush()?;
    Ok(())
}

/// What the tasks of the downloads send to the role loop.
pub(super) struct Inbox {
    /// The end of a round ([`Downloads::finished`]).
    pub(super) finished: Receiver<DownloadFinished>,
    /// Verified bytes of a round ([`Downloads::progress`]).
    pub(super) progress: Receiver<PackSwarmProgress>,
    /// Each provider a search of a release root finds, and `None` when the
    /// search ends ([`Downloads::found`]).
    pub(super) found: Receiver<([u8; 32], Option<Provider>)>,
}

/// Objects currently being downloaded by a primary round, keyed by hash so
/// concurrent requests for the same object (e.g. showcase + game install)
/// coalesce instead of competing for slots and `.part` writes.
type ActiveHashes = Arc<Mutex<HashMap<[u8; 32], Arc<Notify>>>>;

struct HashClaim {
    map: ActiveHashes,
    hash: [u8; 32],
    notify: Arc<Notify>,
}

impl Drop for HashClaim {
    fn drop(&mut self) {
        if let Ok(mut map) = self.map.lock() {
            if map
                .get(&self.hash)
                .is_some_and(|current| Arc::ptr_eq(current, &self.notify))
            {
                map.remove(&self.hash);
            }
        }
        self.notify.notify_waiters();
    }
}

async fn wait_for_active_hash(
    active_hashes: &ActiveHashes,
    store: &PackStore,
    object: ObjectId,
    request_id: u64,
    progress_tx: &Sender<PackSwarmProgress>,
    owner_done: Arc<Notify>,
) {
    let notified = owner_done.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    let still_active = active_hashes
        .lock()
        .ok()
        .is_some_and(|map| map.get(&object.0).is_some_and(|n| Arc::ptr_eq(n, &owner_done)));
    if !still_active {
        return;
    }
    let mut subscription = store.subscribe(object).ok();
    loop {
        if let Some(local) = subscription.as_mut() {
            tokio::select! {
                _ = &mut notified => return,
                changed = local.changed() => {
                    if changed.is_err() {
                        subscription = None;
                        continue;
                    }
                    let snap = local.borrow().clone();
                    let _ = progress_tx.try_send(PackSwarmProgress {
                        request_id,
                        task_id: tokio::task::try_id(),
                        object,
                        size: snap.status.size,
                        piece_count: snap.status.size.div_ceil(DEFAULT_PIECE_SIZE),
                        verified_bytes: snap.status.verified_bytes,
                        downloaded_bytes: 0,
                        providers_used: 1,
                    });
                }
            }
        } else {
            tokio::select! {
                _ = &mut notified => return,
                _ = tokio::time::sleep(Duration::from_millis(250)) => {
                    subscription = store.subscribe(object).ok();
                }
            }
        }
    }
}

/// The downloads of the role. A download is in exactly one place: it waits
/// for a free download slot (`queued`), waits for a source (`waiting`), is to
/// run now (`ready`), or has a round in flight (`rounds`); a round holds its
/// task, so neither is without the other.
pub(super) struct Downloads {
    /// Downloads admitted by IPC waiting for one of the [`PARALLEL_DOWNLOADS`]
    /// active slots, stored in FIFO order so large multi-pack queues do not
    /// spawn thousands of parked tasks or tick patience timers while queued.
    queued: VecDeque<DownloadSpec>,
    queued_ids: HashSet<u64>,
    /// Downloads nobody could be asked for yet: what a search finds starts
    /// them.
    waiting: HashMap<u64, DownloadSpec>,
    /// Downloads to run now: after a failed round, or with the sources found
    /// since.
    ready: VecDeque<DownloadSpec>,
    pub(super) rounds: HashMap<u64, Round>,
    /// The searches of release roots in flight.
    searches: HashMap<[u8; 32], JoinHandle<()>>,
    candidates: Candidates,
    /// Active primary downloads keyed by object hash for deduplication.
    active_hashes: ActiveHashes,
    /// A round without verified bytes for this long searches again; a
    /// download without them for [`PATIENCE`] such times fails.
    no_progress_after: Duration,
    finished: Sender<DownloadFinished>,
    progress: Sender<PackSwarmProgress>,
    found: Sender<([u8; 32], Option<Provider>)>,
}

impl Downloads {
    pub(super) fn new(no_progress_after: Duration) -> (Self, Inbox) {
        let (finished, finished_rx) = channel(16);
        let (progress, progress_rx) = channel(64);
        let (found, found_rx) = channel(64);
        let downloads = Self {
            queued: VecDeque::new(),
            queued_ids: HashSet::new(),
            waiting: HashMap::new(),
            ready: VecDeque::new(),
            rounds: HashMap::new(),
            searches: HashMap::new(),
            candidates: Candidates::default(),
            active_hashes: Arc::default(),
            no_progress_after,
            finished,
            progress,
            found,
        };
        let inbox = Inbox {
            finished: finished_rx,
            progress: progress_rx,
            found: found_rx,
        };
        (downloads, inbox)
    }

    /// Whether some download is not finished: the role reports its status.
    pub(super) fn busy(&self) -> bool {
        !self.rounds.is_empty()
            || !self.waiting.is_empty()
            || !self.ready.is_empty()
            || !self.queued.is_empty()
    }

    /// Whether what the searches find is wanted: [`Self::take_sources`] is
    /// called while it is.
    pub(super) fn sourcing(&self) -> bool {
        !self.waiting.is_empty()
            || !self.rounds.is_empty()
            || !self.searches.is_empty()
            || !self.queued.is_empty()
    }

    /// Flushes `providers.json` if modified since the last write.
    pub(super) fn save_candidates(&mut self) {
        if let Err(error) = self.candidates.save() {
            eprintln!("net role: provider cache not saved: {error}");
        }
    }

    fn is_hash_active(&self, hash: &[u8; 32]) -> bool {
        self.rounds.values().any(|round| round.spec.hash == *hash)
            || self
                .active_hashes
                .lock()
                .ok()
                .is_some_and(|map| map.contains_key(hash))
    }

    fn active_primary_slots(&self) -> usize {
        let mut hashes = HashSet::with_capacity(self.rounds.len());
        for round in self.rounds.values() {
            hashes.insert(round.spec.hash);
        }
        hashes.len()
    }

    fn has_request(&self, request_id: u64) -> bool {
        self.rounds.contains_key(&request_id)
            || self.waiting.contains_key(&request_id)
            || self.queued_ids.contains(&request_id)
            || self.ready.iter().any(|spec| spec.request_id == request_id)
    }

    fn pop_next_queued(&mut self) -> Option<DownloadSpec> {
        if self.waiting.is_empty() {
            let spec = self.queued.pop_front()?;
            self.queued_ids.remove(&spec.request_id);
            return Some(spec);
        }
        let pos = self.queued.iter().position(|spec| {
            !spec.peers.is_empty()
                || spec.roots.is_empty()
                || !self
                    .waiting
                    .values()
                    .any(|w| w.roots.first() == spec.roots.first())
        })?;
        let spec = self.queued.remove(pos)?;
        self.queued_ids.remove(&spec.request_id);
        Some(spec)
    }

    /// The next download to [`Self::start`] now.
    pub(super) fn next_ready(&mut self) -> Option<DownloadSpec> {
        if self.active_primary_slots() >= PARALLEL_DOWNLOADS {
            return None;
        }
        if let Some(spec) = self.ready.pop_front() {
            return Some(spec);
        }
        self.pop_next_queued()
    }

    /// A new role session, after [`Self::abort_all`] ended the downloads of
    /// the previous one: its providers start from the saved ones.
    pub(super) fn new_session(&mut self, candidates: Candidates) {
        self.candidates = candidates;
    }

    /// Whether `task` is still the task of the round of `request_id`.
    fn is_current(&self, request_id: u64, task: TaskId) -> bool {
        let round = self.rounds.get(&request_id);
        round.is_some_and(|round| round.task.id() == task)
    }

    /// `Request::Download` and every later round of the download: its
    /// sources are chosen and its round starts; without a source yet it
    /// waits, and without a verified byte for its whole patience it fails.
    pub(super) fn start(
        &mut self,
        output: &mut BufWriter<impl io::Write>,
        session: Option<&Session>,
        meter: &mut RateMeter,
        receive: &ServeController,
        spec: DownloadSpec,
    ) -> anyhow::Result<()> {
        if let Err(error) = spec.validate() {
            return send_error(output, Fault::BadRequest, &error);
        }
        if self.has_request(spec.request_id) {
            return send_error(output, Fault::DownloadIdActive, &spec.request_id);
        }
        let Some(active) = session else {
            return send_error(output, Fault::NotStarted, &"Download before Start");
        };
        // A new object goes to the store of the library main named.
        let placed = active.store.place(ObjectId::from_bytes(spec.hash), spec.library);
        if let Err(error) = placed {
            let reason = format!("{error:#}");
            return send_download_failed(output, spec.request_id, spec.hash, &reason);
        }
        let local_complete = local_download_complete(&active.store, &spec);
        let request_peers = match build_direct_peers(&spec.peers) {
            Ok(peers) => peers,
            Err(error) => return send_error(output, Fault::BadRequest, &error),
        };
        // Defer non-local downloads when all parallel slots are busy or another
        // download for the same root is already waiting on DHT discovery, so
        // large releases do not spawn thousands of idle tasks or burn patience.
        let same_root_waiting = !spec.roots.is_empty()
            && spec.peers.is_empty()
            && self
                .waiting
                .values()
                .any(|w| w.roots.first() == spec.roots.first());
        if !local_complete
            && !self.is_hash_active(&spec.hash)
            && (self.active_primary_slots() >= PARALLEL_DOWNLOADS || same_root_waiting)
        {
            self.queued_ids.insert(spec.request_id);
            self.queued.push_back(spec);
            return Ok(());
        }
        // Every download searches the roots of its release (policy §5),
        // also when the session knows providers (V4, K1-05); the
        // downloads of one release share a search, which hands over
        // each provider the moment it is found.
        self.candidates.begin(spec.request_id);
        let mut searching = false;
        if active.search.is_some()
            && self
                .candidates
                .wants_lookup(spec.request_id, &request_peers, local_complete)
        {
            self.search_roots(active, spec.request_id, &spec.roots);
            searching = spec
                .roots
                .iter()
                .any(|root| self.searches.contains_key(root));
        }
        let waited = self.candidates.waited(spec.request_id);
        let mut peers = if local_complete {
            let mut seen = std::collections::HashSet::new();
            request_peers
                .into_iter()
                .filter(|peer| seen.insert(peer.id))
                .collect()
        } else {
            // Until a search had its first seconds, only the request
            // and the providers of these roots are asked.
            let fallback = !searching || waited >= FALLBACK_AFTER;
            let banned = |peer| active.health.is_banned(peer);
            let (id, roots) = (spec.request_id, &spec.roots);
            self.candidates
                .select(id, roots, request_peers, fallback, banned)
        };
        // A provider banned earlier in the session is not asked again (§8).
        peers.retain(|peer| !active.health.is_banned(peer.id));
        if !local_complete {
            // No verified byte for the whole patience, or nobody to
            // ask and no DHT to search: the download ends here.
            let nobody = peers.is_empty() && active.search.is_none();
            if waited >= self.no_progress_after * PATIENCE || nobody {
                self.candidates.finish(spec.request_id);
                let reason = format!(
                    "no verified data from providers for {} s; no other provider found",
                    waited.as_secs()
                );
                return send_download_failed(output, spec.request_id, spec.hash, &reason);
            }
            // Nobody yet: the download waits for what a search finds.
            if peers.is_empty() {
                self.waiting.insert(spec.request_id, spec);
                return Ok(());
            }
        }
        let peer_count = peers.len() as u16;
        let sources = peers.iter().map(|peer| peer.id).collect::<Vec<_>>();
        let probe_peers = peers.clone();
        // Downloads always use the invisible endpoint (policy §5).
        let downloader = match PackSwarmDownloader::new(
            active.invisible.endpoint().clone(),
            active.store.clone(),
            peers,
        ) {
            Ok(downloader) => downloader
                .with_peer_health(active.health.clone())
                .with_connection_pool(active.pool.clone())
                .with_peer_budget(active.budget.clone())
                .with_progress_sender(self.progress.clone())
                .with_progress_request_id(spec.request_id)
                .with_receive_limit(receive.clone())
                .with_no_progress_after(self.no_progress_after),
            // Invalid peer lists fail before spawning. An empty
            // list is allowed here: the local cache may be complete.
            Err(error) => {
                self.candidates.finish(spec.request_id);
                let reason = format!("invalid download sources: {error}");
                return send_download_failed(output, spec.request_id, spec.hash, &reason);
            }
        };
        // Bytes already on disk are not counted as download speed.
        let resumed = active
            .store
            .status(ObjectId::from_bytes(spec.hash))
            .map_or(0, |status| status.verified_bytes);
        meter
            .verified
            .insert(spec.request_id, (resumed, Some(Instant::now())));
        // A round after a stall keeps showing the verified bytes.
        let total_bytes = spec.size.exact().unwrap_or(0);
        write_frame(
            output,
            &Message::Event(Event::DownloadProgress {
                request_id: spec.request_id,
                hash: spec.hash,
                verified_bytes: resumed.min(total_bytes),
                total_bytes,
                peers: peer_count,
            }),
        )?;
        output.flush()?;
        let tx = self.finished.clone();
        let progress_tx = self.progress.clone();
        let active_hashes = self.active_hashes.clone();
        let (endpoint, store) = (active.invisible.endpoint().clone(), active.store.clone());
        let (credit, asked) = (downloader.credit(), sources.clone());
        let round = spec.clone();
        let task = tokio::spawn(async move {
            let object = ObjectId::from_bytes(spec.hash);
            let result = loop {
                if local_download_complete(&store, &spec) {
                    if let Ok(status) = store.status(object) {
                        break anyhow::Ok(PackSwarmReport {
                            object,
                            size: status.size,
                            piece_count: status.size.div_ceil(DEFAULT_PIECE_SIZE),
                            bytes: status.size,
                            downloaded_bytes: 0,
                            providers_used: 0,
                            pieces: Vec::new(),
                        });
                    }
                }
                let claim = {
                    let mut map = active_hashes.lock().expect("active hashes lock");
                    if let Some(existing) = map.get(&spec.hash).cloned() {
                        Err(existing)
                    } else {
                        let notify = Arc::new(Notify::new());
                        map.insert(spec.hash, notify.clone());
                        Ok(HashClaim {
                            map: active_hashes.clone(),
                            hash: spec.hash,
                            notify,
                        })
                    }
                };
                match claim {
                    Err(owner_done) => {
                        wait_for_active_hash(
                            &active_hashes,
                            &store,
                            object,
                            spec.request_id,
                            &progress_tx,
                            owner_done,
                        )
                        .await;
                    }
                    Ok(_claim) => {
                        break async {
                            // No source told the size: a failure of the sources.
                            let size = crate::object_size(
                                &endpoint,
                                &store,
                                &probe_peers,
                                object,
                                spec.size,
                            )
                            .await
                            .map_err(|error| error.context(NoSource))?;
                            if !spec.base.is_empty() {
                                match crate::import_from_base(
                                    &endpoint,
                                    &store,
                                    &probe_peers,
                                    object,
                                    size,
                                    &spec.base,
                                )
                                .await
                                {
                                    Ok(_) => {
                                        if let Ok(status) = store.status(object) {
                                            if status.verified_bytes > 0 {
                                                let _ = progress_tx.try_send(
                                                    PackSwarmProgress {
                                                        request_id: spec.request_id,
                                                        task_id: tokio::task::try_id(),
                                                        object,
                                                        size,
                                                        piece_count: size
                                                            .div_ceil(DEFAULT_PIECE_SIZE),
                                                        verified_bytes: status.verified_bytes,
                                                        downloaded_bytes: 0,
                                                        providers_used: usize::from(peer_count),
                                                    },
                                                );
                                            }
                                        }
                                    }
                                    Err(error) => {
                                        eprintln!(
                                            "net role: base import for {object} skipped: {error:#}"
                                        );
                                    }
                                }
                            }
                            let report = downloader.download(object, size).await?;
                            anyhow::Ok(report)
                        }
                        .await;
                    }
                }
            };
            let failed = result.as_ref().err();
            let sources = failed.and_then(|error| sources_failed(error, &sources));
            let result = result.map_err(|error| format!("{error:#}"));
            let task = tokio::task::id();
            let finished = DownloadFinished {
                spec,
                task,
                result,
                sources,
            };
            let _ = tx.send(finished).await;
        });
        self.rounds
            .insert(round.request_id, Round::new(round, credit, asked, task));
        Ok(())
    }

    /// The end of a round. The task of a cancelled or replaced round is no
    /// longer current: its end neither completes nor removes the download.
    pub(super) fn finished(
        &mut self,
        output: &mut BufWriter<impl io::Write>,
        objects: &mut BTreeSet<[u8; 32]>,
        meter: &mut RateMeter,
        finished: DownloadFinished,
    ) -> anyhow::Result<()> {
        let request_id = finished.spec.request_id;
        if !self.is_current(request_id, finished.task) {
            return Ok(());
        }
        let Some(round) = self.rounds.remove(&request_id) else {
            return Ok(());
        };
        if let Ok(report) = &finished.result {
            meter.advance(request_id, report.bytes, report.downloaded_bytes);
        }
        meter.verified.remove(&request_id);
        // A round that ended without the object for its sources
        // (policy §5): the download goes on without those that
        // sent nothing, with others at once or when a search
        // finds them, until its patience is over. Verified bytes
        // and a busy provider, whose slot is waited for, start
        // the patience again.
        if let Some(failed) = &finished.sources {
            if round.credited() {
                self.candidates.progressed(request_id);
            } else if failed.busy {
                self.candidates.busy_waited(request_id);
            }
            self.candidates.round_failed(request_id, &failed.silent);
            self.ready.push_back(finished.spec);
        } else {
            self.candidates.finish(request_id);
            handle_download_finished(output, objects, finished)?;
        }
        // Every end of a round reports what its providers sent.
        send_credit(output, &mut self.candidates, &round.spec, &round.credit)
    }

    /// Verified bytes of a round: a `DownloadProgress` when one is due. A
    /// stale task reports nothing.
    pub(super) fn progress(
        &self,
        output: &mut BufWriter<impl io::Write>,
        meter: &mut RateMeter,
        progress: PackSwarmProgress,
    ) -> anyhow::Result<()> {
        if !progress
            .task_id
            .is_some_and(|task| self.is_current(progress.request_id, task))
        {
            return Ok(());
        }
        if meter.advance(
            progress.request_id,
            progress.verified_bytes,
            progress.downloaded_bytes,
        ) {
            send_download_progress(output, progress)?;
        }
        Ok(())
    }

    /// What a search of `root` sent: a provider it found, or its end.
    pub(super) fn found(&mut self, root: [u8; 32], provider: Option<Provider>) {
        match provider {
            Some(provider) => self.candidates.learn(root, provider),
            None => drop(self.searches.remove(&root)),
        }
    }

    /// Hands what the searches found to the downloads: a round with few
    /// sources starts again with the ones found since, a download that
    /// waits for a source looks again. A search no unfinished download
    /// names stops.
    pub(super) fn take_sources(
        &mut self,
        output: &mut BufWriter<impl io::Write>,
        session: Option<&Session>,
        meter: &mut RateMeter,
    ) -> anyhow::Result<()> {
        // The next download of a stopped search's root searches again.
        let (waiting, rounds, ready, queued, candidates) = (
            &self.waiting,
            &self.rounds,
            &self.ready,
            &self.queued,
            &mut self.candidates,
        );
        self.searches.retain(|root, search| {
            let specs = rounds
                .values()
                .map(|round| &round.spec)
                .chain(waiting.values())
                .chain(ready.iter())
                .chain(queued.iter());
            let wanted = specs.into_iter().any(|spec| spec.roots.contains(root));
            if !wanted {
                search.abort();
                candidates.search_stopped(root);
            }
            wanted
        });
        let Some(active) = session else {
            return Ok(());
        };
        // A round with few sources keeps its roots searched, and
        // starts again with the sources found since; its
        // verified bytes stay.
        let few = self.rounds.iter().filter(|(_, round)| round.few_sources());
        let few = few.map(|(id, _)| *id).collect::<Vec<_>>();
        let mut fuller = Vec::new();
        for request_id in few {
            let roots = self.rounds[&request_id].spec.roots.clone();
            self.search_roots(active, request_id, &roots);
            let banned = |peer| active.health.is_banned(peer);
            let now = self
                .candidates
                .select(request_id, &roots, Vec::new(), false, banned);
            let round = &self.rounds[&request_id];
            let more = now.iter().any(|peer| !round.sources.contains(&peer.id));
            if more && round.settled() {
                fuller.push(request_id);
            }
        }
        for request_id in fuller {
            let Some(round) = self.rounds.remove(&request_id) else {
                continue;
            };
            round.task.abort();
            meter.verified.remove(&request_id);
            if round.credited() {
                self.candidates.progressed(request_id);
            }
            send_credit(output, &mut self.candidates, &round.spec, &round.credit)?;
            self.ready.push_back(round.spec);
        }
        // A download that waits for a source looks again once a slot is free,
        // so waiting downloads do not sit trapped in `ready` while patience ticks.
        if self.active_primary_slots() < PARALLEL_DOWNLOADS {
            self.ready
                .extend(self.waiting.drain().map(|(_, spec)| spec));
        }
        Ok(())
    }

    /// `Request::CancelDownload`. Completion may have won the race while
    /// main queued the cancel: its terminal local intent ignores the late
    /// result, and nothing is sent.
    pub(super) fn cancel(
        &mut self,
        output: &mut BufWriter<impl io::Write>,
        meter: &mut RateMeter,
        request_id: u64,
    ) -> anyhow::Result<()> {
        let ready_spec = self
            .ready
            .iter()
            .position(|spec| spec.request_id == request_id)
            .and_then(|pos| self.ready.remove(pos));
        let (spec, credit) = if let Some(round) = self.rounds.remove(&request_id) {
            round.task.abort();
            (round.spec, Some(round.credit))
        } else if let Some(spec) = self.waiting.remove(&request_id) {
            (spec, None)
        } else if let Some(spec) = ready_spec {
            (spec, None)
        } else if self.queued_ids.remove(&request_id) {
            let Some(spec) = self
                .queued
                .iter()
                .position(|spec| spec.request_id == request_id)
                .and_then(|pos| self.queued.remove(pos))
            else {
                return Ok(());
            };
            (spec, None)
        } else {
            return Ok(());
        };
        meter.verified.remove(&request_id);
        self.candidates.finish(request_id);
        send_download_failed(output, request_id, spec.hash, "download cancelled")?;
        match credit {
            Some(credit) => send_credit(output, &mut self.candidates, &spec, &credit),
            None => Ok(()),
        }
    }

    /// Ends every download with `reason` (a restart or the end of the
    /// role): the ones in flight also report what their providers sent.
    /// The searches stop.
    pub(super) fn abort_all(
        &mut self,
        output: &mut BufWriter<impl io::Write>,
        reason: &str,
    ) -> anyhow::Result<()> {
        for round in self.rounds.values() {
            round.task.abort();
        }
        // Downloads waiting for a source, a slot, or a new round have no task.
        self.queued_ids.clear();
        let idle = self
            .waiting
            .drain()
            .map(|(_, spec)| spec)
            .chain(self.ready.drain(..))
            .chain(self.queued.drain(..));
        for spec in idle {
            send_download_failed(output, spec.request_id, spec.hash, reason)?;
        }
        for (request_id, round) in std::mem::take(&mut self.rounds) {
            send_download_failed(output, request_id, round.spec.hash, reason)?;
            send_credit(output, &mut self.candidates, &round.spec, &round.credit)?;
        }
        for (_, search) in self.searches.drain() {
            search.abort();
        }
        self.save_candidates();
        Ok(())
    }

    /// Starts the searches download `request_id` wants: of each of `roots`
    /// without a fresh search and without one running, while fewer than
    /// [`DHT_PARALLEL_LOOKUPS`] run. The providers known for a root are asked
    /// first.
    fn search_roots(&mut self, active: &Session, request_id: u64, roots: &[[u8; 32]]) {
        for root in self.candidates.roots_to_look_up(request_id, roots) {
            if self.searches.contains_key(&root) || self.searches.len() >= DHT_PARALLEL_LOOKUPS {
                continue;
            }
            let first = self.candidates.known_responders(&root);
            if let Some(search) = active.search(root, first, self.found.clone()) {
                self.candidates.search_started(root);
                self.searches.insert(root, search);
            }
        }
    }
}
