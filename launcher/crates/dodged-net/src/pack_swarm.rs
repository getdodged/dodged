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
};

use anyhow::{ensure, Result};
use iroh::{endpoint::Connection, Endpoint, EndpointAddr, EndpointId};
use tokio::time::Duration;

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
        if let Some(conn) = self.live(id) {
            return Ok(conn);
        }
        let conn = crate::connect(endpoint, addr, crate::BLOBS_ALPN).await?;
        self.connections
            .lock()
            .expect("pool lock")
            .insert(id, conn.clone());
        Ok(conn)
    }

    fn live(&self, id: EndpointId) -> Option<Connection> {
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
        for (_, conn) in conns {
            conn.close(0u32.into(), b"session ended");
        }
    }
}

const DEFAULT_PIECE_SIZE: u64 = 1024 * 1024;
/// Active sources per object (§8).
const MAX_PARALLEL_PIECES: usize = 16;
/// Requests in flight per provider: 4 × 1 MiB covers the §8 BDP
/// (`rate × RTT × 2`) of 20 MiB/s at 100 ms RTT, inside its 1–16 MiB bounds.
pub const PEER_WINDOW: usize = 4;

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

    /// Requests in flight per provider, at most [`PEER_WINDOW`].
    pub fn with_peer_window(mut self, window: usize) -> Result<Self> {
        ensure!(window > 0 && window <= PEER_WINDOW);
        self.window = window;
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
