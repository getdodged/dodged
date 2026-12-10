//! Многоисточниковая докачка объектов PackStore через iroh-blobs (§8).
//!
//! Данные идут обычным iroh-blobs Get по диапазонам. Декодер bao проверяет
//! каждую группу по корню (`ObjectId`) ещё до записи, а мост
//! [`PackBlobStore`](crate::PackBlobStore) пишет проверенные группы и
//! родительские узлы в [`PackStore`](crate::PackStore). Доступность кусков
//! приходит из подписки Observe у каждого пира; после переподключения
//! подписка открывается заново. Планировщик — rarest-first по кускам 1 MiB;
//! частичный пир отдаёт имеющиеся у него недостающие группы внутри куска:
//! первые куски случайные, равные по редкости — в случайном порядке, порядок
//! пересчитывается по Observe; дальше endgame. У одного пира в работе окно до
//! [`PEER_WINDOW`] запросов, соединений у узла не больше 40. Пиру, путь к
//! которому сейчас идёт через relay, а не напрямую, — один запрос за раз.
//!
//! Сначала загрузка подключает [`ACTIVE_CANDIDATES`] кандидатов. Раздающий
//! засчитывается после непустого Observe (политика §5): пир без единой группы
//! объекта или недоступный уступает счёт следующему кандидату. Пустой пир
//! остаётся подписан: группы у него могут появиться позже. Пир, у которого
//! объекта нет вовсе (подписка закончилась при живом соединении), в этой
//! загрузке больше не опрашивается и штрафа не получает: здоровье пиров
//! общее на все объекты сессии. Следующий кандидат подключается, пока
//! подключённых меньше [`MAX_OPEN_CANDIDATES`]. Загрузка закрывает свои
//! соединения, как бы она ни закончилась.
//!
//! Подключённый пир, давший за [`IDLE_PROVIDER_AFTER`] меньше
//! [`MIN_PROVIDER_RATE`], теряет место: его куски уходят другим, подключается
//! следующий кандидат, а сам он возвращается после растущей паузы. Занятый
//! пир (`ERR_LIMIT`) молчавшим не считается: его ждут с растущей паузой.
//! Когда все опрошенные ответили «объекта нет», проход заканчивается сразу;
//! недоступного ждут по расписанию переподключения. Проверенные куски по источникам копятся в
//! [`Credit`] и переживают ошибку и отмену прохода.

mod download;
mod health;
mod pieces;

pub use health::PeerHealth;

use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex},
    time::Instant,
};

use anyhow::{ensure, Result};
use iroh::{endpoint::Connection, Endpoint, EndpointAddr, EndpointId};
use tokio::{sync::Notify, time::Duration};

use crate::{ObjectId, PackStore, ServeController, GROUP_SIZE};

/// Reusable QUIC connections to blob providers shared across concurrent and
/// sequential downloads of a session. Keeps one connection per `EndpointId`
/// so parallel pack downloads do not exhaust a seeder's per-IP connection
/// limit or pay a fresh handshake/relay startup on every pack.
#[derive(Default)]
pub(crate) struct ConnectionPool {
    connections: Mutex<HashMap<EndpointId, Connection>>,
    dialing: Mutex<HashMap<EndpointId, Arc<tokio::sync::Mutex<()>>>>,
}

impl ConnectionPool {
    pub(crate) async fn get_or_connect(
        &self,
        endpoint: &Endpoint,
        addr: EndpointAddr,
    ) -> Result<Connection> {
        let id = addr.id;
        if let Some(conn) = self.live(id) {
            return Ok(conn);
        }
        let gate = {
            let mut dialing = self.dialing.lock().expect("dialing lock");
            dialing
                .entry(id)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        let _guard = gate.lock().await;
        let result = if let Some(conn) = self.live(id) {
            Ok(conn)
        } else {
            let conn = crate::connect(endpoint, addr, crate::BLOBS_ALPN).await;
            if let Ok(ref conn) = conn {
                self.connections
                    .lock()
                    .expect("pool lock")
                    .insert(id, conn.clone());
            }
            conn
        };
        drop(_guard);
        let mut dialing = self.dialing.lock().expect("dialing lock");
        if dialing
            .get(&id)
            .is_some_and(|current| Arc::ptr_eq(current, &gate) && Arc::strong_count(current) == 2)
        {
            dialing.remove(&id);
        }
        result
    }

    pub(crate) fn live(&self, id: EndpointId) -> Option<Connection> {
        let mut map = self.connections.lock().expect("pool lock");
        let conn = map.get(&id)?.clone();
        if conn.close_reason().is_none() {
            Some(conn)
        } else {
            map.remove(&id);
            None
        }
    }

    pub(crate) fn evict(&self, id: EndpointId, conn: &Connection) {
        let mut map = self.connections.lock().expect("pool lock");
        if map
            .get(&id)
            .is_some_and(|current| current.stable_id() == conn.stable_id())
        {
            map.remove(&id);
        }
    }

    pub(crate) fn close_all(&self) {
        let conns = std::mem::take(&mut *self.connections.lock().expect("pool lock"));
        self.dialing.lock().expect("dialing lock").clear();
        for (_, conn) in conns {
            conn.close(0u32.into(), b"session ended");
        }
    }
}

pub(crate) const DEFAULT_PIECE_SIZE: u64 = 1024 * 1024;
/// Active sources per object (§8).
const MAX_PARALLEL_PIECES: usize = 16;
/// Initial requests in flight per provider (§8).
pub const PEER_WINDOW: usize = 4;
/// Upper bound on concurrent slots a dedicated seeder or AIMD client grants one
/// peer over direct QUIC.
pub const MAX_PEER_SLOTS: u32 = 16;
/// Upper bound on session-wide AIMD in-flight requests to a single direct peer.
pub(crate) const MAX_PEER_WINDOW: usize = MAX_PEER_SLOTS as usize;
/// Re-probe interval after hitting a provider's slot ceiling (`ERR_LIMIT`).
const CAP_PROBE_INTERVAL: Duration = Duration::from_secs(15);
const BUDGET_BACKOFF_MIN: Duration = Duration::from_millis(250);
const BUDGET_BACKOFF_MAX: Duration = Duration::from_secs(4);
/// Maximum cached idle peer budget entries before pruning inactive peers.
const MAX_BUDGET_PEERS: usize = 512;

#[derive(Debug)]
struct PeerBudgetEntry {
    inflight: usize,
    cwnd: f64,
    epoch: u64,
    last_limit_epoch: u64,
    hold_until: Option<Instant>,
    cooldown_until: Option<Instant>,
    backoff: Duration,
}

impl PeerBudgetEntry {
    fn new(initial: usize) -> Self {
        Self {
            inflight: 0,
            cwnd: initial.max(1) as f64,
            epoch: 1,
            last_limit_epoch: 0,
            hold_until: None,
            cooldown_until: None,
            backoff: BUDGET_BACKOFF_MIN,
        }
    }

    fn effective_limit(&self, max_window: usize, direct: bool, any_direct: bool) -> usize {
        if !direct {
            if any_direct { 1 } else { max_window.min(2).max(1) }
        } else {
            (self.cwnd.floor() as usize).clamp(1, max_window.max(1))
        }
    }
}

/// Session-wide per-peer request concurrency coordinator shared across all
/// concurrent object downloads. Prevents sibling downloads from fighting over
/// the same seeder's upload slots, coalesces same-RTT `ERR_LIMIT` bursts, and
/// recovers the window upward via AIMD instead of permanently collapsing to 1.
#[derive(Debug)]
pub(crate) struct PeerBudget {
    peers: Mutex<HashMap<EndpointId, PeerBudgetEntry>>,
    waiters: Arc<Notify>,
}

impl Default for PeerBudget {
    fn default() -> Self {
        Self {
            peers: Mutex::new(HashMap::new()),
            waiters: Arc::new(Notify::new()),
        }
    }
}

impl PeerBudget {
    pub(crate) fn notifier(&self) -> Arc<Notify> {
        self.waiters.clone()
    }

    /// Tries to reserve one request slot for `peer`. Returns `Some((permit, epoch))`
    /// when within the peer's current window and cooldown has elapsed.
    pub(crate) fn try_acquire(
        self: &Arc<Self>,
        peer: EndpointId,
        initial_window: usize,
        max_window: usize,
        direct: bool,
        any_direct: bool,
        now: Instant,
    ) -> Option<(PeerPermit, u64)> {
        let mut map = self.peers.lock().expect("peer budget lock");
        if map.len() >= MAX_BUDGET_PEERS && !map.contains_key(&peer) {
            map.retain(|_, e| e.inflight > 0 || e.cooldown_until.is_some_and(|u| u > now));
        }
        let entry = map
            .entry(peer)
            .or_insert_with(|| PeerBudgetEntry::new(initial_window));
        if entry.cooldown_until.is_some_and(|until| now < until) {
            return None;
        }
        let limit = entry.effective_limit(max_window, direct, any_direct);
        if entry.inflight >= limit {
            return None;
        }
        entry.inflight += 1;
        entry.epoch = entry.epoch.saturating_add(1);
        let epoch = entry.epoch;
        Some((
            PeerPermit {
                budget: self.clone(),
                peer,
            },
            epoch,
        ))
    }

    pub(crate) fn note_success(&self, peer: EndpointId, max_window: usize, now: Instant) {
        let mut map = self.peers.lock().expect("peer budget lock");
        if let Some(entry) = map.get_mut(&peer) {
            entry.cooldown_until = None;
            entry.backoff = BUDGET_BACKOFF_MIN;
            if entry.hold_until.is_none_or(|until| now >= until) {
                entry.hold_until = None;
                let max = max_window.max(1) as f64;
                // Gentle AIMD growth (+0.5 until initial window, then +1/cwnd).
                let step = if entry.cwnd < PEER_WINDOW as f64 {
                    0.5
                } else {
                    1.0 / entry.cwnd.max(1.0)
                };
                entry.cwnd = (entry.cwnd + step).min(max);
            }
        }
    }

    /// Records an `ERR_LIMIT` refusal for a request launched at `request_epoch`
    /// (after its permit has already dropped). Same-burst refusals clamp `cwnd`
    /// to surviving `inflight` without stacking penalties; when `inflight == 0`,
    /// halves `cwnd` and enters bounded cooldown.
    pub(crate) fn note_busy(
        &self,
        peer: EndpointId,
        request_epoch: u64,
        max_backoff: Duration,
        now: Instant,
    ) -> bool {
        let mut map = self.peers.lock().expect("peer budget lock");
        let entry = map
            .entry(peer)
            .or_insert_with(|| PeerBudgetEntry::new(PEER_WINDOW));
        let same_burst = request_epoch <= entry.last_limit_epoch;
        if !same_burst {
            entry.last_limit_epoch = entry.epoch;
        }
        entry.hold_until = Some(now + CAP_PROBE_INTERVAL);
        if entry.inflight > 0 {
            entry.cwnd = entry.cwnd.min(entry.inflight as f64).max(1.0);
            false
        } else {
            if !same_burst || entry.cooldown_until.is_none_or(|until| now >= until) {
                entry.cwnd = (entry.cwnd * 0.5).max(1.0);
                let ceiling = max_backoff.clamp(BUDGET_BACKOFF_MIN, BUDGET_BACKOFF_MAX);
                let pause = entry.backoff.min(ceiling);
                entry.backoff = (pause * 2).min(ceiling);
                entry.cooldown_until = Some(now + pause);
            }
            true
        }
    }

    pub(crate) fn is_cooling_down(&self, peer: EndpointId, now: Instant) -> bool {
        let map = self.peers.lock().expect("peer budget lock");
        map.get(&peer)
            .is_some_and(|entry| entry.cooldown_until.is_some_and(|until| until > now))
    }

    pub(crate) fn next_wake(&self, peer: EndpointId, now: Instant) -> Option<Instant> {
        let map = self.peers.lock().expect("peer budget lock");
        map.get(&peer)?.cooldown_until.filter(|until| *until > now)
    }

    /// True strictly when sibling downloads hold active in-flight slots on
    /// `peer` (so `IDLE_PROVIDER_AFTER` never falsely evicts a healthy seeder
    /// serving another pack, while still evicting slow or always-busy peers).
    pub(crate) fn is_busy_elsewhere(&self, peer: EndpointId, local_inflight: usize) -> bool {
        let map = self.peers.lock().expect("peer budget lock");
        map.get(&peer)
            .is_some_and(|entry| entry.inflight > local_inflight)
    }

    fn release(&self, peer: EndpointId) {
        {
            let mut map = self.peers.lock().expect("peer budget lock");
            if let Some(entry) = map.get_mut(&peer) {
                entry.inflight = entry.inflight.saturating_sub(1);
            }
        }
        self.waiters.notify_waiters();
    }
}

/// RAII slot permit for one in-flight `Get` request in [`PeerBudget`].
pub(crate) struct PeerPermit {
    budget: Arc<PeerBudget>,
    peer: EndpointId,
}

impl Drop for PeerPermit {
    fn drop(&mut self) {
        self.budget.release(self.peer);
    }
}

/// Candidates a download connects first; one without data of the object or
/// unreachable lets the next one in, up to [`MAX_OPEN_CANDIDATES`] at once.
pub(crate) const ACTIVE_CANDIDATES: usize = 8;
pub(crate) const MAX_OPEN_CANDIDATES: usize = 2 * ACTIVE_CANDIDATES;

/// Reconnect to an unreachable provider after 1, 5, 15 min, then every 15 min
/// (§4.5).
const PEER_RECONNECT_AFTER: [Duration; 3] = [
    Duration::from_secs(60),
    Duration::from_secs(5 * 60),
    Duration::from_secs(15 * 60),
];
/// A connected provider that gave less than [`MIN_PROVIDER_RATE`] over this
/// time loses its place: its pieces go to others and the next candidate is
/// connected. It comes back after this pause, doubled on every loss.
const IDLE_PROVIDER_AFTER: Duration = Duration::from_secs(30);
/// Verified bytes per second below which a provider is too slow to keep. One
/// that gave some bytes stays while it is the only provider connected, and
/// the rule rests while our own download limit is set.
const MIN_PROVIDER_RATE: u64 = 8 * 1024;
/// A download without newly verified bytes for this long stops with
/// [`NoProgress`] (reference launcher policy §5, "give or be replaced").
pub const NO_PROGRESS_AFTER: Duration = Duration::from_secs(5 * 60);

/// Прямой источник одного content hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectPeer {
    pub id: EndpointId,
    pub addr: EndpointAddr,
}

impl DirectPeer {
    pub fn new(addr: EndpointAddr) -> Self {
        Self { id: addr.id, addr }
    }
}

/// A range of groups fetched from one source; neighbours merge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackVerifiedPiece {
    pub peer_id: EndpointId,
    pub start: u64,
    pub end: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackSwarmReport {
    pub object: ObjectId,
    pub size: u64,
    pub piece_count: u64,
    /// Total size after completion.
    pub bytes: u64,
    /// Bytes fetched during this invocation. Existing validated ranges are not
    /// counted again when a download resumes. Includes verified data retained
    /// from interrupted requests, even when no successful request can claim it.
    pub downloaded_bytes: u64,
    pub providers_used: usize,
    /// Credit from successful requests. An interrupted request may leave
    /// verified bytes without delivery credit; never guess its provider from
    /// a shared cache while endgame copies could be writing the same groups.
    pub pieces: Vec<PackVerifiedPiece>,
}

/// The credit of a downloader: every range a successful request fetched and
/// its provider, as soon as it is verified. It outlives a failed or aborted
/// [`PackSwarmDownloader::download`], whose report is lost; a range is
/// requested once, so no byte is credited twice.
pub type Credit = Arc<Mutex<Vec<PackVerifiedPiece>>>;

/// Snapshot emitted after a piece has been verified and committed to
/// `PackStore`.  It is deliberately transport-local: it contains no wallet,
/// payout or delivery-proof fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackSwarmProgress {
    pub request_id: u64,
    /// Task that emitted this snapshot. The role uses it to discard queued
    /// progress after cancellation, completion or reuse of a request id.
    pub task_id: Option<tokio::task::Id>,
    pub object: ObjectId,
    pub size: u64,
    pub piece_count: u64,
    pub verified_bytes: u64,
    pub downloaded_bytes: u64,
    pub providers_used: usize,
}

/// A download made no verified progress for its no-progress time. Without
/// this end a provider with a live but empty Observe would hold the download
/// forever: it never fails and never gives up (V4, K1-04).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoProgress {
    /// Providers of the download that sent no verified bytes. A provider
    /// that refused for its limits (`ERR_LIMIT`) is busy, not silent.
    pub silent: Vec<EndpointId>,
    /// Some provider was busy: the download waits for its slot.
    pub busy: bool,
    /// Whether some bytes were verified before the stall.
    pub progressed: bool,
    pub after: Duration,
}

impl std::fmt::Display for NoProgress {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "no verified data from providers for {} s",
            self.after.as_secs()
        )
    }
}

impl std::error::Error for NoProgress {}

/// Every provider of a download failed or lacks the object: the mark of
/// such an error, next to the last provider's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllProvidersFailed;

impl std::fmt::Display for AllProvidersFailed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("all direct providers failed")
    }
}

#[derive(Clone)]
pub struct PackSwarmDownloader {
    endpoint: Endpoint,
    store: PackStore,
    peers: Arc<Vec<DirectPeer>>,
    piece_size: u64,
    max_parallel: usize,
    window: usize,
    reconnect_after: [Duration; 3],
    no_progress_after: Duration,
    idle_after: Duration,
    credit: Credit,
    progress_tx: Option<tokio::sync::mpsc::Sender<PackSwarmProgress>>,
    progress_request_id: u64,
    receive_limit: Option<ServeController>,
    health: Arc<PeerHealth>,
    pool: Option<Arc<ConnectionPool>>,
    budget: Option<Arc<PeerBudget>>,
    explicit_window: bool,
}

impl std::fmt::Debug for PackSwarmDownloader {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PackSwarmDownloader")
            .field("piece_size", &self.piece_size)
            .field("max_parallel", &self.max_parallel)
            .field("window", &self.window)
            .field("peer_count", &self.peers.len())
            .finish()
    }
}

impl PackSwarmDownloader {
    pub fn new(endpoint: Endpoint, store: PackStore, peers: Vec<DirectPeer>) -> Result<Self> {
        let mut ids = BTreeSet::new();
        for peer in &peers {
            ensure!(peer.id == peer.addr.id, "peer id/address mismatch");
            ensure!(ids.insert(peer.id), "duplicate direct peer");
        }
        Ok(Self {
            endpoint,
            store,
            peers: Arc::new(peers),
            piece_size: DEFAULT_PIECE_SIZE,
            max_parallel: MAX_PARALLEL_PIECES,
            window: PEER_WINDOW,
            reconnect_after: PEER_RECONNECT_AFTER,
            no_progress_after: NO_PROGRESS_AFTER,
            idle_after: IDLE_PROVIDER_AFTER,
            credit: Credit::default(),
            progress_tx: None,
            progress_request_id: 0,
            receive_limit: None,
            health: Arc::default(),
            pool: None,
            budget: None,
            explicit_window: false,
        })
    }

    /// Shares provider health with the other downloads of a session (§8).
    pub fn with_peer_health(mut self, health: Arc<PeerHealth>) -> Self {
        self.health = health;
        self
    }

    /// Shares live QUIC connections with the other downloads of a session.
    pub(crate) fn with_connection_pool(mut self, pool: Arc<ConnectionPool>) -> Self {
        self.pool = Some(pool);
        self
    }

    /// Shares per-peer concurrency budgets across concurrent downloads.
    pub(crate) fn with_peer_budget(mut self, budget: Arc<PeerBudget>) -> Self {
        self.budget = Some(budget);
        self
    }

    pub fn with_piece_size(mut self, piece_size: u64) -> Result<Self> {
        ensure!(piece_size >= GROUP_SIZE, "piece size is below group size");
        ensure!(
            piece_size.is_multiple_of(GROUP_SIZE),
            "piece size must align to groups"
        );
        self.piece_size = piece_size;
        Ok(self)
    }

    /// Active sources at a time (§8: at most 16).
    pub fn with_max_parallel(mut self, max_parallel: usize) -> Result<Self> {
        ensure!(max_parallel > 0 && max_parallel <= MAX_PARALLEL_PIECES);
        self.max_parallel = max_parallel;
        Ok(self)
    }

    /// Requests in flight per provider, at most [`MAX_PEER_WINDOW`].
    pub fn with_peer_window(mut self, window: usize) -> Result<Self> {
        ensure!(window > 0 && window <= MAX_PEER_WINDOW);
        self.window = window;
        self.explicit_window = true;
        Ok(self)
    }

    /// Reconnect delays after a failed connection (1, 5, 15 min by default).
    pub fn with_reconnect_after(mut self, delays: [Duration; 3]) -> Self {
        self.reconnect_after = delays;
        self
    }

    /// Time without newly verified bytes before the download stops with
    /// [`NoProgress`] ([`NO_PROGRESS_AFTER`] by default).
    pub fn with_no_progress_after(mut self, after: Duration) -> Self {
        self.no_progress_after = after;
        self
    }

    /// Time a connected provider has to give [`MIN_PROVIDER_RATE`]
    /// ([`IDLE_PROVIDER_AFTER`] by default).
    #[cfg(test)]
    pub(crate) fn with_idle_after(mut self, after: Duration) -> Self {
        self.idle_after = after;
        self
    }

    /// The credit of this downloader, also after a failed or aborted download.
    pub fn credit(&self) -> Credit {
        self.credit.clone()
    }

    /// Emits bounded best-effort progress snapshots after verified pieces.
    /// A full channel never blocks the downloader; the final completion event
    /// remains authoritative for the caller.
    pub fn with_progress_sender(
        mut self,
        sender: tokio::sync::mpsc::Sender<PackSwarmProgress>,
    ) -> Self {
        self.progress_tx = Some(sender);
        self
    }

    /// Associates progress snapshots with the caller's request without
    /// coupling the transport to the IPC crate.
    pub fn with_progress_request_id(mut self, request_id: u64) -> Self {
        self.progress_request_id = request_id;
        self
    }

    /// Download limit: the token bucket of a separate [`ServeController`]
    /// paces received payload bytes (policy §5).
    pub fn with_receive_limit(mut self, limit: ServeController) -> Self {
        self.receive_limit = Some(limit);
        self
    }

    pub fn store(&self) -> &PackStore {
        &self.store
    }
}

#[cfg(test)]
pub(crate) mod tests;
