//! Пределы отдачи публичного узла (политика §5): слоты, паузы, лимит
//! скорости и места соединений — и их подключение к iroh (`Placed`,
//! `incoming_filter`), к событиям iroh-blobs (`run_provider_events`) и к
//! запросам `peers/1` и `changes/1` (`Requests`).

use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
    net::IpAddr,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::Duration,
};

use dodged_sdk_proto::dht::{source_key, SourceLimiter};
use iroh::{
    endpoint::{Connection, IncomingAddr, RecvStream, SendStream},
    protocol::{AcceptError, IncomingFilter, IncomingFilterOutcome, ProtocolHandler},
    EndpointId,
};
use iroh_blobs::provider::events::{
    AbortReason, EventResult, EventSender, ProviderMessage, RequestUpdate,
};
use irpc::channel::{mpsc, oneshot};

const BYTES_PER_KIB: u64 = 1024;
/// Observe subscriptions of one connection, of one IP (an IPv4 address or
/// an IPv6 /64, as for upload slots) and of the whole node (policy §5). A
/// subscription without a direct IP (its path goes through a relay) has no
/// IP to count: all such together hold at most half of [`MAX_OBSERVERS`].
pub(crate) const MAX_OBSERVERS_PER_CONNECTION: u32 = 16;
pub(crate) const MAX_OBSERVERS_PER_IP: u32 = 32;
const MAX_OBSERVERS: u32 = 512;
/// Upload slots (policy §5): a request (`Get` or `outboard/1`) that sends
/// less than [`MIN_REQUEST_RATE`] over [`SLOW_WINDOW`], when not held back by
/// our own upload limit, or that lasts longer than [`MAX_REQUEST_DURATION`],
/// frees its slot: its connection is closed ([`Served`]). A `Get` is checked
/// every [`SWEEP_INTERVAL`], an `outboard/1` answer after each piece.
const MIN_REQUEST_RATE: u64 = 64 * BYTES_PER_KIB;
pub(crate) const SLOW_WINDOW: Duration = Duration::from_secs(30);
pub(crate) const MAX_REQUEST_DURATION: Duration = Duration::from_secs(10 * 60);
const SWEEP_INTERVAL: Duration = Duration::from_secs(5);
/// Close code of a connection whose request lost its slot.
pub(crate) const CLOSE_SLOW_REQUEST: u32 = 0x103;
/// Incoming connections of a public node: of one IP (an IPv4 address or an
/// IPv6 /64) and in all. Connections without a direct IP (through a relay)
/// together hold at most half of [`MAX_SERVED_CONNECTIONS`]. Loopback is this host
/// (local test networks) and has no limit of its own.
const MAX_SERVED_CONNECTIONS_PER_IP: u32 = 4;
const MAX_SERVED_CONNECTIONS: u32 = 64;
/// A blobs connection without a request (no `Get` in flight, no `Observe`
/// subscription) for this long is closed.
pub(crate) const IDLE_CONNECTION: Duration = Duration::from_secs(60);
/// A connection that had no `Get` in flight for this long is closed,
/// whatever else it asks: an `Observe` or `peers/1` alone does not hold a
/// place (policy §5; relayed places since 16.11, all places since 22.11 —
/// a direct one with a live `Observe` held its place for ever).
pub(crate) const WITHOUT_GET: Duration = Duration::from_secs(10 * 60);
/// Close codes of a connection beyond the limits and of one without requests.
pub(crate) const CLOSE_TOO_MANY: u32 = 0x104;
pub(crate) const CLOSE_NO_REQUEST: u32 = 0x105;
/// Requests of one `peers/1` or `changes/1` connection per minute; beyond
/// them a stream is reset with "busy" ([`Requests`]).
pub(crate) const REQUESTS_PER_MINUTE: u32 = 16;
/// Incoming handshake rate limits before TLS (DoS guard): per IPv4 address
/// or IPv6 /64, for relayed connections (no IP), and in total per second.
/// Loopback is unlimited (local test networks).
const MAX_HANDSHAKES_PER_IP_PER_SEC: u32 = 8;
const MAX_RELAYED_HANDSHAKES_PER_SEC: u32 = 16;
const MAX_HANDSHAKES_PER_SEC: u32 = 64;
/// Cross-connection rate limits for `peers/1` and `changes/1` so rapid
/// reconnects cannot bypass [`REQUESTS_PER_MINUTE`]: per IPv4 address or
/// IPv6 /64 per minute, relayed requests per second, and node-wide per second.
const CONTROL_REQUESTS_PER_IP_PER_MINUTE: u32 = 64;
const RELAYED_CONTROL_REQUESTS_PER_SEC: u32 = 32;
const CONTROL_REQUESTS_PER_SEC: u32 = 128;
/// A request of `peers/1` or `changes/1` is read, and its answer written,
/// within this; an asker gives a connection and a request as long.
pub(crate) const ASK_TIMEOUT: Duration = Duration::from_secs(5);

/// Настройки отдачи одного публичного узла.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServeConfig {
    /// Максимум одновременных запросов от всех пиров.
    pub max_slots: u32,
    /// Максимум одновременных запросов одного EndpointId и, отдельно, одного
    /// IP: адреса IPv4 или подсети /64 IPv6 (политика §5). EndpointId бесплатен, поэтому
    /// хост с многими ключами получает не больше одного пира. У запроса через
    /// relay IP нет: все такие запросы вместе держат не больше половины
    /// `max_slots` (но хотя бы один).
    pub max_slots_per_peer: u32,
    /// Общий лимит полезной отдачи в KiB/s. Ноль означает без ограничения.
    /// Отдельный экземпляр контроллера ограничивает этим полем приём.
    pub upload_kib_per_second: u64,
}

impl Default for ServeConfig {
    fn default() -> Self {
        Self {
            max_slots: 4,
            max_slots_per_peer: 1,
            upload_kib_per_second: 0,
        }
    }
}

impl ServeConfig {
    fn validate(self) -> Result<Self, ServeError> {
        if self.max_slots == 0 {
            return Err(ServeError::InvalidConfig("max_slots must be positive"));
        }
        if self.max_slots_per_peer == 0 {
            return Err(ServeError::InvalidConfig(
                "max_slots_per_peer must be positive",
            ));
        }
        if self.max_slots_per_peer > self.max_slots {
            return Err(ServeError::InvalidConfig(
                "max_slots_per_peer cannot exceed max_slots",
            ));
        }
        Ok(self)
    }
}

/// Причина, по которой запрос отдачи не принят.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServeError {
    InvalidConfig(&'static str),
    Paused,
    SlotsExhausted,
    PeerSlotsExhausted,
}

impl std::fmt::Display for ServeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidConfig(message) => write!(f, "invalid serve config: {message}"),
            Self::Paused => f.write_str("sharing is paused"),
            Self::SlotsExhausted => f.write_str("all upload slots are busy"),
            Self::PeerSlotsExhausted => f.write_str("peer upload slot limit reached"),
        }
    }
}

impl std::error::Error for ServeError {}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ServeStats {
    pub active_slots: u32,
    pub bytes_sent: u64,
    pub requests_completed: u64,
    pub requests_aborted: u64,
    pub requests_rejected: u64,
}

#[derive(Debug, Default)]
struct MutableState {
    config: ServeConfig,
    active_slots: u32,
    bytes_sent: u64,
    requests_completed: u64,
    requests_aborted: u64,
    requests_rejected: u64,
    peer_slots: HashMap<EndpointId, u32>,
    ip_slots: HashMap<IpAddr, u32>,
    /// Слоты запросов, принятых без IP прямого пути (через relay).
    relayed_slots: u32,
    /// Пир, само blobs-соединение по `stable_id`, время, с которого у него
    /// нет ни одного запроса, и конец его последнего Get (сначала — время
    /// соединения).
    connections: HashMap<
        u64,
        (
            EndpointId,
            Connection,
            std::time::Instant,
            std::time::Instant,
        ),
    >,
    /// Принятые Get по `(connection_id, request_id)`: скорость и длительность.
    requests: HashMap<(u64, u64), Served>,
    observers: u32,
    connection_observers: HashMap<u64, u32>,
    ip_observers: HashMap<IpAddr, u32>,
    relayed_observers: u32,
    bucket: TokenBucket,
}

impl MutableState {
    /// Whether our own upload limit allows less than [`MIN_REQUEST_RATE`]
    /// per slot: slowness is then not the client's.
    fn limited(&self) -> bool {
        let config = self.config;
        let per_slot = config.bytes_per_second() / u64::from(self.active_slots.max(1));
        config.upload_kib_per_second != 0 && per_slot < MIN_REQUEST_RATE
    }
}

/// Progress of one admitted request for the slot rule.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Served {
    started: std::time::Instant,
    pub(crate) sent: u64,
    /// Start of the current window and the bytes sent before it.
    mark: (std::time::Instant, u64),
    /// [`SLOW_WINDOW`]; shorter in tests.
    window: Duration,
}

impl Served {
    pub(crate) fn new(now: std::time::Instant) -> Self {
        Self::with_window(now, SLOW_WINDOW)
    }

    pub(crate) fn with_window(now: std::time::Instant, window: Duration) -> Self {
        Self {
            started: now,
            sent: 0,
            mark: (now, 0),
            window,
        }
    }

    /// Whether the request loses its slot at `now`; `limited` when our own
    /// upload limit allows less than [`MIN_REQUEST_RATE`] per slot.
    fn loses_slot(&mut self, now: std::time::Instant, limited: bool) -> bool {
        if now.duration_since(self.started) > MAX_REQUEST_DURATION {
            return true;
        }
        if now.duration_since(self.mark.0) < self.window {
            return false;
        }
        let least = MIN_REQUEST_RATE * self.window.as_millis() as u64 / 1000;
        let slow = self.sent - self.mark.1 < least;
        self.mark = (now, self.sent);
        slow && !limited
    }
}

#[derive(Debug)]
struct TokenBucket {
    tokens: f64,
    updated_at: std::time::Instant,
}

impl Default for TokenBucket {
    fn default() -> Self {
        Self {
            tokens: 0.0,
            updated_at: std::time::Instant::now(),
        }
    }
}

/// Потокобезопасный контроллер отдачи.
#[derive(Debug, Clone)]
pub struct ServeController {
    /// Short-held state lock (never held across `.await`), so `ServePermit::drop`
    /// releases slots synchronously without spawning a task.
    state: Arc<Mutex<MutableState>>,
    /// Incoming connections; checked before the handshake, outside async code.
    places: Arc<Mutex<Places>>,
    /// Cross-connection rate limiter for `peers/1` and `changes/1` requests.
    control: Arc<Mutex<ControlLimiter>>,
    /// Lock-free mirror of `config.upload_kib_per_second` for unlimited
    /// throttle fast-paths.
    upload_kib: Arc<AtomicU64>,
    /// Single source of truth for game-running pause state.
    paused: Arc<AtomicBool>,
}

/// Per-second pre-TLS handshake budget checked in [`ServeController::incoming_filter`].
#[derive(Debug, Default)]
struct HandshakeWindow {
    since: Option<std::time::Instant>,
    total: u32,
    relayed: u32,
    per_ip: HashMap<IpAddr, u32>,
}

impl HandshakeWindow {
    fn admit(&mut self, ip: Option<IpAddr>, now: std::time::Instant) -> bool {
        if ip.is_some_and(|ip| ip.to_canonical().is_loopback()) {
            return true;
        }
        if self
            .since
            .is_none_or(|since| now.saturating_duration_since(since) >= Duration::from_secs(1))
        {
            self.since = Some(now);
            self.total = 0;
            self.relayed = 0;
            self.per_ip.clear();
        }
        if self.total >= MAX_HANDSHAKES_PER_SEC {
            return false;
        }
        match ip {
            None => {
                if self.relayed >= MAX_RELAYED_HANDSHAKES_PER_SEC {
                    return false;
                }
                self.relayed += 1;
            }
            Some(ip) => {
                let count = self.per_ip.entry(source_key(ip)).or_default();
                if *count >= MAX_HANDSHAKES_PER_IP_PER_SEC {
                    return false;
                }
                *count += 1;
            }
        }
        self.total += 1;
        true
    }
}

/// Cross-connection budget for `peers/1` and `changes/1` requests.
struct ControlLimiter {
    since: Option<std::time::Instant>,
    total: u32,
    relayed: u32,
    per_ip: SourceLimiter,
}

impl std::fmt::Debug for ControlLimiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ControlLimiter")
            .field("total", &self.total)
            .field("relayed", &self.relayed)
            .finish()
    }
}

impl Default for ControlLimiter {
    fn default() -> Self {
        Self {
            since: None,
            total: 0,
            relayed: 0,
            per_ip: SourceLimiter::new(CONTROL_REQUESTS_PER_IP_PER_MINUTE),
        }
    }
}

impl ControlLimiter {
    fn admit(&mut self, ip: Option<IpAddr>, now: std::time::Instant) -> bool {
        if ip.is_some_and(|ip| ip.to_canonical().is_loopback()) {
            return true;
        }
        if self
            .since
            .is_none_or(|since| now.saturating_duration_since(since) >= Duration::from_secs(1))
        {
            self.since = Some(now);
            self.total = 0;
            self.relayed = 0;
        }
        if self.total >= CONTROL_REQUESTS_PER_SEC {
            return false;
        }
        match ip {
            None => {
                if self.relayed >= RELAYED_CONTROL_REQUESTS_PER_SEC {
                    return false;
                }
                self.relayed += 1;
            }
            Some(ip) => {
                if !self.per_ip.admit(ip, now) {
                    return false;
                }
            }
        }
        self.total += 1;
        true
    }
}

/// Open incoming connections of the node by the limits they count for.
#[derive(Debug, Default)]
struct Places {
    total: u32,
    relayed: u32,
    per_ip: HashMap<IpAddr, u32>,
    handshakes: HandshakeWindow,
}

impl Places {
    /// The limit `ip` counts for: none for loopback, its [`source_key`] otherwise.
    fn key(ip: IpAddr) -> Option<IpAddr> {
        (!ip.to_canonical().is_loopback()).then(|| source_key(ip))
    }

    fn has_room(&self, ip: Option<IpAddr>) -> bool {
        let of_ip = |ip| self.per_ip.get(&ip).copied().unwrap_or_default();
        self.total < MAX_SERVED_CONNECTIONS
            && match ip {
                None => self.relayed < MAX_SERVED_CONNECTIONS / 2,
                Some(ip) => {
                    Self::key(ip).is_none_or(|ip| of_ip(ip) < MAX_SERVED_CONNECTIONS_PER_IP)
                }
            }
    }
}

/// The place of one incoming connection; free again when dropped.
#[derive(Debug)]
pub(crate) struct ConnectionPlace {
    places: Arc<std::sync::Mutex<Places>>,
    ip: Option<IpAddr>,
}

impl Drop for ConnectionPlace {
    fn drop(&mut self) {
        let mut places = self.places.lock().expect("connection places lock");
        places.total = places.total.saturating_sub(1);
        match self.ip {
            None => places.relayed = places.relayed.saturating_sub(1),
            Some(ip) => {
                if let Some(ip) = Places::key(ip) {
                    release_slot(&mut places.per_ip, ip);
                }
            }
        }
    }
}

/// A serving protocol of the public node: each of its connections holds a
/// place of the node for as long as it lives.
#[derive(Debug, Clone)]
pub(crate) struct Placed<P> {
    protocol: P,
    controller: ServeController,
    /// [`WITHOUT_GET`]; shorter in tests.
    get_term: Duration,
}

impl<P> Placed<P> {
    pub(crate) fn new(protocol: P, controller: &ServeController) -> Self {
        let controller = controller.clone();
        Self {
            protocol,
            controller,
            get_term: WITHOUT_GET,
        }
    }
}

impl<P: ProtocolHandler> Placed<P> {
    /// Serves `connection`; it is closed once it had no `Get` in flight for
    /// [`WITHOUT_GET`].
    async fn serve(&self, connection: Connection) -> Result<(), AcceptError> {
        let accept = self.protocol.accept(connection.clone());
        tokio::pin!(accept);
        let id = connection.stable_id() as u64;
        tokio::select! {
            result = &mut accept => return result,
            () = self.controller.until_no_get(id, self.get_term) => {}
        }
        connection.close(CLOSE_NO_REQUEST.into(), b"no Get");
        accept.await
    }
}

impl<P: ProtocolHandler> ProtocolHandler for Placed<P> {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let ip = crate::direct_ip(&connection);
        let Some(_place) = self.controller.enter(ip) else {
            connection.close(CLOSE_TOO_MANY.into(), b"too many connections");
            return Ok(());
        };
        self.serve(connection).await
    }

    async fn shutdown(&self) {
        self.protocol.shutdown().await
    }
}

impl ServeController {
    pub fn new(config: ServeConfig) -> Result<Self, ServeError> {
        let config = config.validate()?;
        let mut state = MutableState {
            config,
            ..MutableState::default()
        };
        state.bucket.tokens = config.bucket_capacity_bytes() as f64;
        let upload_kib = config.upload_kib_per_second;
        Ok(Self {
            state: Arc::new(Mutex::new(state)),
            places: Arc::default(),
            control: Arc::default(),
            upload_kib: Arc::new(AtomicU64::new(upload_kib)),
            paused: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Whether a `peers/1` or `changes/1` request from `ip` (`None`: relay)
    /// fits within the node-wide and per-source budgets across reconnections.
    pub(crate) fn admit_control_request(&self, ip: Option<IpAddr>) -> bool {
        self.control
            .lock()
            .expect("control limiter lock")
            .admit(ip, std::time::Instant::now())
    }

    /// The verdict of the public endpoint on an incoming connection before
    /// its handshake. A direct address that is not validated yet gets a QUIC
    /// `Retry`: a forged source never answers it, so it costs the node
    /// neither a handshake nor a place. A connection beyond the limits of
    /// its IP or of the node, or exceeding the handshake rate budget, is refused.
    pub(crate) fn incoming_filter(&self) -> IncomingFilter {
        let places = self.places.clone();
        Arc::new(move |incoming| {
            let ip = match incoming.remote_addr() {
                IncomingAddr::Ip(addr) => Some(addr.ip()),
                _ => None,
            };
            if ip.is_some() && !incoming.remote_addr_validated() {
                return IncomingFilterOutcome::Retry;
            }
            let mut places = places.lock().expect("connection places lock");
            match places.has_room(ip) && places.handshakes.admit(ip, std::time::Instant::now()) {
                true => IncomingFilterOutcome::Accept,
                false => IncomingFilterOutcome::Reject,
            }
        })
    }

    /// Takes the place of an accepted connection whose direct path has `ip`
    /// (`None`: through a relay); `None` when the IP or the node is full.
    pub(crate) fn enter(&self, ip: Option<IpAddr>) -> Option<ConnectionPlace> {
        let mut places = self.places.lock().expect("connection places lock");
        if !places.has_room(ip) {
            return None;
        }
        places.total += 1;
        match ip {
            None => places.relayed += 1,
            Some(ip) => {
                if let Some(ip) = Places::key(ip) {
                    *places.per_ip.entry(ip).or_default() += 1;
                }
            }
        }
        Some(ConnectionPlace {
            places: self.places.clone(),
            ip,
        })
    }

    fn lock_state(&self) -> MutexGuard<'_, MutableState> {
        self.state.lock().expect("serve state lock")
    }

    /// Меняет лимиты на месте: пауза, принятые слоты и счётчики сохраняются,
    /// поэтому активные отдачи не обрываются.
    pub async fn set_config(&self, config: ServeConfig) -> Result<(), ServeError> {
        let config = config.validate()?;
        let mut state = self.lock_state();
        state.config = config;
        state.bucket.tokens = state
            .bucket
            .tokens
            .min(config.bucket_capacity_bytes() as f64);
        self.upload_kib
            .store(config.upload_kib_per_second, Ordering::Release);
        Ok(())
    }

    /// Whether a rate limit is set: the token bucket paces the transfer.
    pub async fn is_limited(&self) -> bool {
        self.upload_kib.load(Ordering::Acquire) != 0
    }

    /// Создаёт канал для `BlobsProtocol::new(store, Some(sender))`.
    ///
    /// Обработчик канала должен жить столько же, сколько и provider. Он
    /// подтверждает только запросы `blobs/1` (`crate::wire`), держит слоты и
    /// применяет общий token-bucket через throttle-сообщения iroh-blobs.
    pub fn provider_events(
        &self,
        capacity: usize,
    ) -> (EventSender, tokio::sync::mpsc::Receiver<ProviderMessage>) {
        EventSender::channel(capacity, crate::wire::BLOBS_EVENTS)
    }

    /// Обрабатывает события `iroh-blobs` для одного provider. Цикл никогда
    /// не ждёт токенов: ожидание идёт в задаче запроса (R2.8). Он живёт,
    /// пока жив provider: ответ, который некому получить (запрос оборван),
    /// его не завершает.
    pub async fn run_provider_events(
        &self,
        mut events: tokio::sync::mpsc::Receiver<ProviderMessage>,
    ) {
        let mut sweep = tokio::time::interval(SWEEP_INTERVAL);
        sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let message = tokio::select! {
                message = events.recv() => message,
                _ = sweep.tick() => {
                    self.sweep(std::time::Instant::now()).await;
                    continue;
                }
            };
            let Some(message) = message else {
                break;
            };
            match message {
                ProviderMessage::ClientConnected(message) => {
                    let known = message.inner.endpoint_id.is_some();
                    let answer = known.then_some(()).ok_or(AbortReason::Permission);
                    let _ = message.tx.send(answer).await;
                }
                ProviderMessage::GetRequestReceived(message) => {
                    if crate::wire::is_blobs_get(&message.inner.request) {
                        let key = (message.inner.connection_id, message.inner.request_id);
                        self.admit(key, message.tx, message.rx).await;
                    } else {
                        let _ = message.tx.send(Err(AbortReason::Permission)).await;
                    }
                }
                // `BLOBS_EVENTS` disables both: iroh-blobs refuses them itself.
                ProviderMessage::GetManyRequestReceived(message) => {
                    let _ = message.tx.send(Err(AbortReason::Permission)).await;
                }
                ProviderMessage::ObserveRequestReceived(message) => {
                    let connection_id = message.inner.connection_id;
                    // The IP of the path now; it is released under the same key.
                    let ip = self
                        .lock_state()
                        .connections
                        .get(&connection_id)
                        .and_then(|(_, connection, ..)| crate::direct_ip(connection));
                    match self.acquire_observer(connection_id, ip).await {
                        Ok(()) => {
                            let _ = message.tx.send(Ok(())).await;
                            let (controller, mut updates) = (self.clone(), message.rx);
                            tokio::spawn(async move {
                                // The provider drops its tracker when the
                                // subscription ends.
                                while let Ok(Some(_)) = updates.recv().await {}
                                controller.release_observer(connection_id, ip).await;
                            });
                        }
                        Err(error) => {
                            let _ = message.tx.send(Err(abort_reason(error))).await;
                        }
                    }
                }
                ProviderMessage::PushRequestReceived(message) => {
                    let _ = message.tx.send(Err(AbortReason::Permission)).await;
                }
                ProviderMessage::Throttle(message) => {
                    let key = (message.inner.connection_id, message.inner.request_id);
                    if self.upload_kib.load(Ordering::Acquire) == 0 {
                        // Unlimited fast path: avoid spawning a Tokio task per
                        // 16 KiB group (~3,500 spawns/s at 458 Mbps).
                        self.note_sent(key, message.inner.size);
                        let _ = message.tx.send(Ok(())).await;
                    } else {
                        let controller = self.clone();
                        tokio::spawn(async move {
                            controller.note_sent(key, message.inner.size);
                            controller.throttle(message.inner.size).await;
                            let _ = message.tx.send(Ok(())).await;
                        });
                    }
                }
                ProviderMessage::ConnectionClosed(_)
                | ProviderMessage::ClientConnectedNotify(_)
                | ProviderMessage::GetRequestReceivedNotify(_)
                | ProviderMessage::GetManyRequestReceivedNotify(_)
                | ProviderMessage::PushRequestReceivedNotify(_)
                | ProviderMessage::ObserveRequestReceivedNotify(_) => {
                    // `BLOBS_EVENTS` uses intercept variants, so notify
                    // variants are defensive arms for upstream mask changes.
                }
            }
        }
    }

    /// Запоминает пира и соединение до его первого запроса.
    pub(crate) async fn register_connection(
        &self,
        id: u64,
        peer: EndpointId,
        connection: Connection,
    ) {
        let now = std::time::Instant::now();
        let entry = (peer, connection, now, now);
        self.lock_state().connections.insert(id, entry);
    }

    /// The last moment connection `id` had a `Get` in flight: `now` while
    /// one is; `None` for a connection the blobs provider does not know.
    fn last_get(&self, id: u64, now: std::time::Instant) -> Option<std::time::Instant> {
        let state = self.lock_state();
        if state
            .requests
            .keys()
            .any(|(connection, _)| *connection == id)
        {
            return Some(now);
        }
        state.connections.get(&id).map(|(.., got)| *got)
    }

    /// Returns once connection `id` had no `Get` in flight for `term`.
    async fn until_no_get(&self, id: u64, term: Duration) {
        let mut since = std::time::Instant::now();
        loop {
            let left = (since + term).saturating_duration_since(std::time::Instant::now());
            tokio::time::sleep(left).await;
            let now = std::time::Instant::now();
            match self.last_get(id, now) {
                Some(at) if now.saturating_duration_since(at) < term => since = at,
                _ => return,
            }
        }
    }

    fn note_sent(&self, key: (u64, u64), bytes: u64) {
        if let Some(served) = self.lock_state().requests.get_mut(&key) {
            served.sent = served.sent.saturating_add(bytes);
        }
    }

    /// Closes, at `now`, the connections of requests that lose their slot
    /// (policy §5) and the connections without a request for
    /// [`IDLE_CONNECTION`].
    pub(crate) async fn sweep(&self, now: std::time::Instant) {
        let mut state = self.lock_state();
        let state = &mut *state;
        let limited = state.limited();
        let losing = state
            .requests
            .iter_mut()
            .filter_map(|((connection, _), served)| {
                served.loses_slot(now, limited).then_some(*connection)
            })
            .collect::<Vec<_>>();
        for connection in losing {
            if let Some((_, connection, ..)) = state.connections.get(&connection) {
                connection.close(CLOSE_SLOW_REQUEST.into(), b"upload slot: request too slow");
            }
        }
        let requests = state.requests.keys().map(|(connection, _)| *connection);
        let observers = state.connection_observers.keys().copied();
        let asking = requests.chain(observers).collect::<HashSet<_>>();
        for (id, (_, connection, idle_since, _)) in &mut state.connections {
            if asking.contains(id) {
                *idle_since = now;
            } else if now.saturating_duration_since(*idle_since) >= IDLE_CONNECTION {
                connection.close(CLOSE_NO_REQUEST.into(), b"no request");
            }
        }
    }

    /// Whether a request served outside the sweep (`outboard/1`) loses its
    /// slot now, by the same rule as a `Get`.
    pub(crate) async fn loses_slot(&self, served: &mut Served) -> bool {
        let limited = self.lock_state().limited();
        served.loses_slot(std::time::Instant::now(), limited)
    }

    pub(crate) async fn forget_connection(&self, id: u64) {
        self.lock_state().connections.remove(&id);
    }

    /// Допуск Get: слот держится до конца запроса. IP берётся у пути
    /// соединения в момент запроса: путь может смениться, пока оно живёт.
    async fn admit(
        &self,
        key: (u64, u64),
        tx: oneshot::Sender<EventResult>,
        updates: mpsc::Receiver<RequestUpdate>,
    ) {
        let peer = self
            .lock_state()
            .connections
            .get(&key.0)
            .map(|(peer, connection, ..)| (*peer, crate::direct_ip(connection)));
        let permit = match peer {
            Some((peer_id, ip)) => self.acquire(peer_id, ip).await,
            None => Err(ServeError::PeerSlotsExhausted),
        };
        match permit {
            Ok(permit) => {
                let served = Served::new(std::time::Instant::now());
                self.lock_state().requests.insert(key, served);
                let _ = tx.send(Ok(())).await;
                let controller = self.clone();
                tokio::spawn(async move {
                    track_request_updates(updates, permit).await;
                    let mut state = controller.lock_state();
                    state.requests.remove(&key);
                    if let Some((.., got)) = state.connections.get_mut(&key.0) {
                        *got = std::time::Instant::now();
                    }
                });
            }
            Err(error) => {
                let _ = tx.send(Err(abort_reason(error))).await;
            }
        }
    }

    /// Резервирует подписку Observe соединения: пределы на соединение, на IP
    /// (его [`source_key`]; `None` — путь через relay) и общий.
    async fn acquire_observer(
        &self,
        connection_id: u64,
        ip: Option<IpAddr>,
    ) -> Result<(), ServeError> {
        let ip = ip.map(source_key);
        let mut state = self.lock_state();
        let count = state
            .connection_observers
            .get(&connection_id)
            .copied()
            .unwrap_or_default();
        let of_ip = match ip {
            Some(ip) => state.ip_observers.get(&ip).copied().unwrap_or_default(),
            None => 0,
        };
        if count >= MAX_OBSERVERS_PER_CONNECTION || of_ip >= MAX_OBSERVERS_PER_IP {
            return Err(ServeError::PeerSlotsExhausted);
        }
        if state.observers >= MAX_OBSERVERS
            || ip.is_none() && state.relayed_observers >= MAX_OBSERVERS / 2
        {
            return Err(ServeError::SlotsExhausted);
        }
        state.observers += 1;
        state.connection_observers.insert(connection_id, count + 1);
        match ip {
            Some(ip) => *state.ip_observers.entry(ip).or_default() += 1,
            None => state.relayed_observers += 1,
        }
        Ok(())
    }

    async fn release_observer(&self, connection_id: u64, ip: Option<IpAddr>) {
        let ip = ip.map(source_key);
        let mut state = self.lock_state();
        state.observers = state.observers.saturating_sub(1);
        release_slot(&mut state.connection_observers, connection_id);
        match ip {
            Some(ip) => release_slot(&mut state.ip_observers, ip),
            None => state.relayed_observers = state.relayed_observers.saturating_sub(1),
        }
    }

    /// Приостанавливает новые запросы. Уже принятые permits завершаются.
    pub async fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
    }

    pub async fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub async fn stats(&self) -> ServeStats {
        let state = self.lock_state();
        ServeStats {
            active_slots: state.active_slots,
            bytes_sent: state.bytes_sent,
            requests_completed: state.requests_completed,
            requests_aborted: state.requests_aborted,
            requests_rejected: state.requests_rejected,
        }
    }

    /// Резервирует слот для одного входящего read-запроса пира. `ip` — IP
    /// прямого пути его соединения сейчас (`crate::direct_ip`); `None` — путь
    /// идёт через relay: предел на IP заменяет общий предел таких запросов.
    pub async fn acquire(
        &self,
        peer_id: EndpointId,
        ip: Option<IpAddr>,
    ) -> Result<ServePermit, ServeError> {
        let ip = ip.map(source_key);
        let mut state = self.lock_state();
        if self.paused.load(Ordering::Acquire) {
            state.requests_rejected = state.requests_rejected.saturating_add(1);
            return Err(ServeError::Paused);
        }
        if state.active_slots >= state.config.max_slots {
            state.requests_rejected = state.requests_rejected.saturating_add(1);
            return Err(ServeError::SlotsExhausted);
        }
        if ip.is_none() && state.relayed_slots >= (state.config.max_slots / 2).max(1) {
            state.requests_rejected = state.requests_rejected.saturating_add(1);
            return Err(ServeError::SlotsExhausted);
        }
        let peer_slots = state.peer_slots.get(&peer_id).copied().unwrap_or_default();
        let ip_slots = ip.and_then(|ip| state.ip_slots.get(&ip).copied());
        if peer_slots.max(ip_slots.unwrap_or_default()) >= state.config.max_slots_per_peer {
            state.requests_rejected = state.requests_rejected.saturating_add(1);
            return Err(ServeError::PeerSlotsExhausted);
        }
        state.active_slots += 1;
        state.peer_slots.insert(peer_id, peer_slots + 1);
        match ip {
            Some(ip) => *state.ip_slots.entry(ip).or_default() += 1,
            None => state.relayed_slots += 1,
        }
        Ok(ServePermit {
            controller: self.clone(),
            peer: (peer_id, ip),
            released: false,
        })
    }

    fn release_sync(
        &self,
        (peer_id, ip): (EndpointId, Option<IpAddr>),
        bytes: u64,
        completed: bool,
    ) {
        let mut state = self.lock_state();
        state.active_slots = state.active_slots.saturating_sub(1);
        release_slot(&mut state.peer_slots, peer_id);
        match ip {
            Some(ip) => release_slot(&mut state.ip_slots, ip),
            None => state.relayed_slots = state.relayed_slots.saturating_sub(1),
        }
        state.bytes_sent = state.bytes_sent.saturating_add(bytes);
        if completed {
            state.requests_completed = state.requests_completed.saturating_add(1);
        } else {
            state.requests_aborted = state.requests_aborted.saturating_add(1);
        }
    }

    /// Token bucket: ждёт, пока `bytes` укладываются в лимит. Нехватка
    /// записывается в долг, поэтому ожидание всегда конечно.
    pub async fn throttle(&self, bytes: u64) {
        if bytes == 0 || self.upload_kib.load(Ordering::Acquire) == 0 {
            return;
        }
        let (balance, rate) = {
            let mut state = self.lock_state();
            let config = state.config;
            if bytes == 0 || config.upload_kib_per_second == 0 {
                return;
            }
            let rate = config.bytes_per_second() as f64;
            let now = std::time::Instant::now();
            let elapsed = now.duration_since(state.bucket.updated_at).as_secs_f64();
            state.bucket.updated_at = now;
            state.bucket.tokens = (state.bucket.tokens + elapsed * rate)
                .min(config.bucket_capacity_bytes() as f64)
                - bytes as f64;
            (state.bucket.tokens, rate)
        };
        if balance < 0.0 {
            tokio::time::sleep(Duration::from_secs_f64(-balance / rate)).await;
        }
    }
}

/// The request streams of a `peers/1` or `changes/1` connection, taken one
/// at a time: beyond [`REQUESTS_PER_MINUTE`] a stream is reset with `busy`;
/// after [`IDLE_CONNECTION`] without a request the connection is closed.
pub(crate) struct Requests<'a> {
    connection: &'a Connection,
    controller: Option<ServeController>,
    busy: u32,
    window: (std::time::Instant, u32),
}

impl<'a> Requests<'a> {
    pub(crate) fn new(connection: &'a Connection, busy: u32) -> Self {
        let window = (std::time::Instant::now(), 0);
        Self {
            connection,
            controller: None,
            busy,
            window,
        }
    }

    pub(crate) fn with_controller(mut self, controller: Option<ServeController>) -> Self {
        self.controller = controller;
        self
    }

    /// The next request within the limits; `None` once the connection is
    /// gone or closed.
    pub(crate) async fn next(&mut self) -> Option<(SendStream, RecvStream)> {
        loop {
            let accept = self.connection.accept_bi();
            let Ok(stream) = tokio::time::timeout(IDLE_CONNECTION, accept).await else {
                self.connection
                    .close(CLOSE_NO_REQUEST.into(), b"no request");
                return None;
            };
            let (mut send, recv) = stream.ok()?;
            if self.window.0.elapsed() >= Duration::from_secs(60) {
                self.window = (std::time::Instant::now(), 0);
            }
            self.window.1 += 1;
            let allowed = self.window.1 <= REQUESTS_PER_MINUTE
                && self.controller.as_ref().is_none_or(|controller| {
                    controller.admit_control_request(crate::direct_ip(self.connection))
                });
            if allowed {
                return Some((send, recv));
            }
            let _ = send.reset(self.busy.into());
        }
    }
}

/// A connection for `alpn` (`peers/1`, `changes/1`) to the node asked at
/// `addr`, within [`ASK_TIMEOUT`].
pub(crate) async fn open(
    endpoint: &iroh::Endpoint,
    addr: iroh::EndpointAddr,
    alpn: &[u8],
) -> anyhow::Result<Connection> {
    use anyhow::Context;
    Ok(
        tokio::time::timeout(ASK_TIMEOUT, endpoint.connect(addr, alpn))
            .await
            .context("connection timed out")??,
    )
}

/// Sends `answer` on `send` within [`ASK_TIMEOUT`], or resets the stream
/// with its code.
pub(crate) async fn reply(mut send: SendStream, answer: Result<Vec<u8>, u32>) {
    match answer {
        Ok(bytes) => {
            if let Ok(Ok(())) = tokio::time::timeout(ASK_TIMEOUT, send.write_all(&bytes)).await {
                let _ = send.finish();
            }
        }
        Err(code) => {
            let _ = send.reset(code.into());
        }
    }
}

fn release_slot<K: Hash + Eq>(slots: &mut HashMap<K, u32>, key: K) {
    if let Some(count) = slots.get_mut(&key) {
        *count = count.saturating_sub(1);
        if *count == 0 {
            slots.remove(&key);
        }
    }
}

fn abort_reason(error: ServeError) -> AbortReason {
    match error {
        ServeError::Paused | ServeError::SlotsExhausted | ServeError::PeerSlotsExhausted => {
            AbortReason::RateLimited
        }
        ServeError::InvalidConfig(_) => AbortReason::Permission,
    }
}

/// Освобождает слот по завершении запроса; отправленные байты учитываются и
/// для оборванного запроса.
async fn track_request_updates(
    mut updates: mpsc::Receiver<RequestUpdate>,
    mut permit: ServePermit,
) {
    while let Ok(Some(update)) = updates.recv().await {
        match update {
            RequestUpdate::Completed(done) => {
                return permit.release(done.stats.payload_bytes_sent, true)
            }
            RequestUpdate::Aborted(aborted) => {
                return permit.release(aborted.stats.payload_bytes_sent, false)
            }
            RequestUpdate::Started(_) | RequestUpdate::Progress(_) => {}
        }
    }
}

impl ServeConfig {
    fn bytes_per_second(self) -> u64 {
        self.upload_kib_per_second.saturating_mul(BYTES_PER_KIB)
    }

    /// Всплеск не больше секунды лимита: после простоя лимит не превышается
    /// заметно.
    fn bucket_capacity_bytes(self) -> u64 {
        self.bytes_per_second().max(BYTES_PER_KIB)
    }
}

/// Разрешённый запрос отдачи. Освобождает слот при drop.
#[derive(Debug)]
pub struct ServePermit {
    controller: ServeController,
    /// Пир и ключ IP, с которыми запрос принят; `None` — без IP.
    peer: (EndpointId, Option<IpAddr>),
    released: bool,
}

impl ServePermit {
    /// Ограничивает полезные байты общей скоростью узла.
    pub async fn throttle(&self, bytes: u64) {
        self.controller.throttle(bytes).await;
    }

    /// Устанавливает явное завершение запроса и записывает отправленные байты.
    pub async fn finish(mut self, bytes: u64) {
        self.release(bytes, true);
    }

    fn release(&mut self, bytes: u64, completed: bool) {
        if !self.released {
            self.released = true;
            self.controller.release_sync(self.peer, bytes, completed);
        }
    }
}

impl Drop for ServePermit {
    fn drop(&mut self) {
        self.release(0, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    fn peer(byte: u8) -> EndpointId {
        SecretKey::from_bytes(&[byte; 32]).public()
    }

    fn ip(byte: u8) -> Option<IpAddr> {
        Some(std::net::Ipv4Addr::new(192, 0, 2, byte).into())
    }

    /// R5: free EndpointIds of one IPv4 address or IPv6 /64 share the peer
    /// limit; other addresses are not affected.
    #[tokio::test]
    async fn ip_slots_limit_many_endpoint_ids() {
        let controller = ServeController::new(ServeConfig {
            max_slots: 8,
            max_slots_per_peer: 2,
            ..ServeConfig::default()
        })
        .unwrap();
        let v6 = |text: &str| Some(text.parse::<IpAddr>().unwrap());
        // One IPv4 address, then two addresses of one IPv6 /64.
        for (first, second) in [
            (ip(1), ip(1)),
            (v6("2001:db8:1:2::1"), v6("2001:db8:1:2:ffff::9")),
        ] {
            let a = controller.acquire(peer(1), first).await.unwrap();
            let b = controller.acquire(peer(2), second).await.unwrap();
            assert_eq!(
                controller.acquire(peer(3), second).await.unwrap_err(),
                ServeError::PeerSlotsExhausted
            );
            // Other IPv4 addresses and another /64 are not affected.
            let c = controller.acquire(peer(3), ip(2)).await.unwrap();
            let d = controller.acquire(peer(4), ip(3)).await.unwrap();
            let e = controller
                .acquire(peer(5), v6("2001:db8:1:3::1"))
                .await
                .unwrap();
            for permit in [a, b, c, d, e] {
                permit.finish(0).await;
            }
        }
        assert_eq!(controller.stats().await.active_slots, 0);
    }

    /// A request admitted without a direct IP (its path goes through a
    /// relay) is limited per EndpointId only, and all such requests together
    /// hold at most half of the slots; requests with an IP use the rest.
    #[tokio::test]
    async fn requests_without_an_ip_share_half_of_the_slots() {
        let controller = ServeController::new(ServeConfig {
            max_slots: 4,
            max_slots_per_peer: 1,
            ..ServeConfig::default()
        })
        .unwrap();
        let first = controller.acquire(peer(1), None).await.unwrap();
        assert_eq!(
            controller.acquire(peer(1), None).await.unwrap_err(),
            ServeError::PeerSlotsExhausted,
            "the EndpointId limit"
        );
        assert_eq!(
            controller.acquire(peer(1), ip(1)).await.unwrap_err(),
            ServeError::PeerSlotsExhausted,
            "the same peer after its path became direct"
        );
        let second = controller.acquire(peer(2), None).await.unwrap();
        assert_eq!(
            controller.acquire(peer(3), None).await.unwrap_err(),
            ServeError::SlotsExhausted,
            "half of four slots"
        );
        // The other half serves direct paths; no IP is counted for the
        // requests without one.
        let third = controller.acquire(peer(3), ip(1)).await.unwrap();
        let fourth = controller.acquire(peer(4), ip(2)).await.unwrap();
        assert_eq!(controller.stats().await.active_slots, 4);
        first.finish(0).await;
        let again = controller.acquire(peer(5), None).await.unwrap();
        for permit in [second, third, fourth, again] {
            permit.finish(0).await;
        }
        let state = controller.lock_state();
        assert_eq!((state.active_slots, state.relayed_slots), (0, 0));
        assert!(state.peer_slots.is_empty() && state.ip_slots.is_empty());
        drop(state);

        // One slot in all still serves one request without an IP; a dropped
        // permit frees its share like a finished one.
        let single = ServeController::new(ServeConfig {
            max_slots: 1,
            max_slots_per_peer: 1,
            ..ServeConfig::default()
        })
        .unwrap();
        let only = single.acquire(peer(1), None).await.unwrap();
        assert_eq!(
            single.acquire(peer(2), None).await.unwrap_err(),
            ServeError::SlotsExhausted
        );
        drop(only);
        let freed = async {
            while single.stats().await.active_slots != 0 {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), freed)
            .await
            .expect("a dropped permit frees its slot");
        single.acquire(peer(2), None).await.unwrap().finish(0).await;
    }

    #[tokio::test]
    async fn enforces_global_and_per_peer_slots() {
        let controller = ServeController::new(ServeConfig {
            max_slots: 2,
            max_slots_per_peer: 1,
            ..ServeConfig::default()
        })
        .unwrap();
        let first = controller.acquire(peer(1), ip(1)).await.unwrap();
        assert_eq!(
            controller.acquire(peer(1), ip(1)).await.unwrap_err(),
            ServeError::PeerSlotsExhausted
        );
        let second = controller.acquire(peer(2), ip(2)).await.unwrap();
        assert_eq!(
            controller.acquire(peer(3), ip(3)).await.unwrap_err(),
            ServeError::SlotsExhausted
        );
        drop(first);
        drop(second);
        tokio::task::yield_now().await;
        assert_eq!(controller.stats().await.active_slots, 0);
    }

    #[tokio::test]
    async fn greedy_peer_limited() {
        let controller = ServeController::new(ServeConfig {
            max_slots: 4,
            max_slots_per_peer: 1,
            ..ServeConfig::default()
        })
        .unwrap();
        let first = controller.acquire(peer(1), ip(1)).await.unwrap();
        assert_eq!(
            controller.acquire(peer(1), ip(1)).await.unwrap_err(),
            ServeError::PeerSlotsExhausted
        );
        let second = controller.acquire(peer(2), ip(2)).await.unwrap();
        let third = controller.acquire(peer(3), ip(3)).await.unwrap();
        assert_eq!(controller.stats().await.active_slots, 3);
        second.finish(100).await;
        third.finish(200).await;
        first.finish(300).await;
        let stats = controller.stats().await;
        assert_eq!(stats.active_slots, 0);
        assert_eq!(stats.bytes_sent, 600);
        assert_eq!(stats.requests_completed, 3);
    }

    #[tokio::test]
    async fn new_peer_gets_data_30s() {
        let controller = ServeController::new(ServeConfig {
            max_slots: 2,
            max_slots_per_peer: 1,
            ..ServeConfig::default()
        })
        .unwrap();
        let first = controller.acquire(peer(1), ip(1)).await.unwrap();
        let second =
            tokio::time::timeout(Duration::from_secs(30), controller.acquire(peer(2), ip(2)))
                .await
                .expect("a free slot must not starve a new peer")
                .unwrap();
        second.finish(512).await;
        first.finish(256).await;
        let stats = controller.stats().await;
        assert_eq!(stats.bytes_sent, 768);
        assert_eq!(stats.requests_completed, 2);
    }

    #[tokio::test]
    async fn pause_rejects_new_requests_but_keeps_accounting() {
        let controller = ServeController::new(ServeConfig::default()).unwrap();
        controller.set_paused(true).await;
        assert_eq!(
            controller.acquire(peer(1), ip(1)).await.unwrap_err(),
            ServeError::Paused
        );
        assert_eq!(controller.stats().await.requests_rejected, 1);
        controller.set_paused(false).await;
        let permit = controller.acquire(peer(1), ip(1)).await.unwrap();
        permit.finish(4096).await;
        assert_eq!(controller.stats().await.bytes_sent, 4096);
    }

    #[tokio::test]
    async fn pause_survives_set_config_and_keeps_active_slots() {
        let controller = ServeController::new(ServeConfig::default()).unwrap();
        let active = controller.acquire(peer(1), ip(1)).await.unwrap();
        controller.set_paused(true).await;
        controller
            .set_config(ServeConfig {
                max_slots: 8,
                max_slots_per_peer: 2,
                upload_kib_per_second: 512,
            })
            .await
            .unwrap();
        assert!(controller.is_paused().await);
        assert_eq!(controller.stats().await.active_slots, 1);
        assert_eq!(
            controller.acquire(peer(2), ip(2)).await.unwrap_err(),
            ServeError::Paused
        );
        assert!(controller
            .set_config(ServeConfig {
                max_slots: 0,
                ..ServeConfig::default()
            })
            .await
            .is_err());
        active.finish(10).await;
        assert_eq!(controller.stats().await.bytes_sent, 10);
    }

    #[tokio::test]
    async fn token_bucket_waits_for_sustained_rate() {
        let controller = ServeController::new(ServeConfig {
            upload_kib_per_second: 256,
            ..ServeConfig::default()
        })
        .unwrap();
        let permit = controller.acquire(peer(1), ip(1)).await.unwrap();
        let started = std::time::Instant::now();
        permit.throttle(256 * 1024).await;
        assert!(started.elapsed() < Duration::from_secs(1));
        permit.finish(256 * 1024).await;
    }

    #[tokio::test]
    async fn rate_limit_accuracy() {
        let config = ServeConfig {
            upload_kib_per_second: 256,
            ..ServeConfig::default()
        };
        let capacity = config.bucket_capacity_bytes();
        let controller = ServeController::new(config).unwrap();
        let permit = controller.acquire(peer(1), ip(1)).await.unwrap();
        permit.throttle(capacity).await;
        let started = std::time::Instant::now();
        permit.throttle(64 * 1024).await;
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(180),
            "token bucket refilled too quickly: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "token bucket waited too long: {elapsed:?}"
        );
        permit.finish(capacity + 64 * 1024).await;
    }

    #[tokio::test]
    async fn throttle_converges_with_partial_balance() {
        let config = ServeConfig {
            upload_kib_per_second: 256,
            ..ServeConfig::default()
        };
        let controller = ServeController::new(config).unwrap();
        let permit = controller.acquire(peer(1), ip(1)).await.unwrap();
        permit
            .throttle(config.bucket_capacity_bytes() - 32 * 1024)
            .await;
        let started = std::time::Instant::now();
        tokio::time::timeout(Duration::from_secs(2), permit.throttle(64 * 1024))
            .await
            .expect("throttle with a partial balance must finish");
        assert!(started.elapsed() >= Duration::from_millis(100));
        permit.finish(0).await;
    }

    /// Policy §5: a request below 64 KiB/s over 30 s loses its slot, unless
    /// our own upload limit holds it back; any request after 10 minutes.
    #[test]
    fn slow_or_long_requests_lose_their_slot() {
        let start = std::time::Instant::now();
        let mut served = Served::new(start);
        let at = |seconds| start + Duration::from_secs(seconds);
        assert!(
            !served.loses_slot(at(29), false),
            "the first window is not over"
        );
        served.sent = MIN_REQUEST_RATE * 30;
        assert!(!served.loses_slot(at(30), false), "64 KiB/s keeps the slot");
        served.sent += MIN_REQUEST_RATE * 30 - 1;
        assert!(served.loses_slot(at(60), false), "slower loses it");
        served.sent += 1;
        assert!(
            !served.loses_slot(at(90), true),
            "held back by our own limit"
        );
        served.sent += MIN_REQUEST_RATE * 1000;
        assert!(served.loses_slot(start + MAX_REQUEST_DURATION + Duration::from_secs(1), true));
    }

    /// R2.6: Observe subscriptions are limited per connection and in total.
    #[tokio::test]
    async fn observe_subscriptions_are_limited() {
        let controller = ServeController::new(ServeConfig::default()).unwrap();
        // Every connection comes from its own address.
        let from = |connection: u64| {
            Some(IpAddr::from(std::net::Ipv4Addr::from(
                0x0A00_0000 + connection as u32,
            )))
        };
        for _ in 0..MAX_OBSERVERS_PER_CONNECTION {
            controller.acquire_observer(0, from(0)).await.unwrap();
        }
        assert_eq!(
            controller.acquire_observer(0, from(0)).await.unwrap_err(),
            ServeError::PeerSlotsExhausted
        );
        controller.release_observer(0, from(0)).await;
        controller.acquire_observer(0, from(0)).await.unwrap();
        for connection in 1..u64::from(MAX_OBSERVERS - MAX_OBSERVERS_PER_CONNECTION + 1) {
            controller
                .acquire_observer(connection, from(connection))
                .await
                .unwrap();
        }
        assert_eq!(
            controller
                .acquire_observer(u64::MAX, from(u64::from(u32::MAX >> 8)))
                .await
                .unwrap_err(),
            ServeError::SlotsExhausted
        );
    }

    /// A9: one host cannot take every Observe subscription with many
    /// connections: its IP (IPv4 address or IPv6 /64) holds at most
    /// `MAX_OBSERVERS_PER_IP`, and subscriptions without an IP half of all.
    #[tokio::test]
    async fn observe_subscriptions_are_limited_per_ip() {
        let controller = ServeController::new(ServeConfig::default()).unwrap();
        // Raw addresses: the controller works out their keys itself.
        let key = |text: &str| Some(text.parse::<IpAddr>().unwrap());
        let mut connection = 0..;
        for host in ["192.0.2.1", "2001:db8:1:2::1"] {
            for _ in 0..MAX_OBSERVERS_PER_IP {
                let id = connection.next().unwrap();
                controller.acquire_observer(id, key(host)).await.unwrap();
            }
        }
        for (same, other) in [
            ("192.0.2.1", "192.0.2.2"),
            ("2001:db8:1:2:ffff::9", "2001:db8:1:3::1"),
        ] {
            let id = connection.next().unwrap();
            assert_eq!(
                controller
                    .acquire_observer(id, key(same))
                    .await
                    .unwrap_err(),
                ServeError::PeerSlotsExhausted
            );
            controller.acquire_observer(id, key(other)).await.unwrap();
        }
        controller.release_observer(0, key("192.0.2.1")).await;
        controller
            .acquire_observer(0, key("192.0.2.1"))
            .await
            .unwrap();

        for _ in 0..MAX_OBSERVERS / 2 {
            let id = connection.next().unwrap();
            controller.acquire_observer(id, None).await.unwrap();
        }
        let id = connection.next().unwrap();
        assert_eq!(
            controller.acquire_observer(id, None).await.unwrap_err(),
            ServeError::SlotsExhausted
        );
        controller
            .acquire_observer(id, key("192.0.2.3"))
            .await
            .unwrap();
        controller.release_observer(id - 1, None).await;
        controller.acquire_observer(id, None).await.unwrap();
    }

    #[tokio::test]
    async fn byte_accounting_sum() {
        let controller = ServeController::new(ServeConfig::default()).unwrap();
        let first = controller.acquire(peer(1), ip(1)).await.unwrap();
        let second = controller.acquire(peer(2), ip(2)).await.unwrap();
        first.finish(1234).await;
        second.finish(5678).await;
        let stats = controller.stats().await;
        assert_eq!(stats.active_slots, 0);
        assert_eq!(stats.bytes_sent, 6912);
        assert_eq!(stats.requests_completed, 2);
        assert_eq!(stats.requests_aborted, 0);
    }
}

#[cfg(test)]
mod connection_tests {
    use super::*;

    /// N4: four connections of one IPv4 address or IPv6 /64, 128 of the node,
    /// half of them without a direct IP; a closed connection frees its place.
    #[test]
    fn incoming_connections_are_limited_per_ip_and_in_all() {
        let controller = ServeController::new(Default::default()).unwrap();
        let ip = |text: &str| Some(text.parse::<IpAddr>().unwrap());
        for (first, second) in [
            ("192.0.2.1", "::ffff:192.0.2.1"),
            ("2001:db8:1:2::1", "2001:db8:1:2:ffff::9"),
        ] {
            let mut held = Vec::new();
            for _ in 0..MAX_SERVED_CONNECTIONS_PER_IP / 2 {
                held.push(controller.enter(ip(first)).expect("a place"));
                held.push(controller.enter(ip(second)).expect("a place"));
            }
            assert!(
                controller.enter(ip(first)).is_none(),
                "the fifth of {first}"
            );
            assert!(controller.enter(ip("192.0.2.2")).is_some(), "another IP");
            held.pop();
            assert!(controller.enter(ip(second)).is_some(), "a freed place");
        }
        // Loopback has no limit of its own; the node's limit holds for it.
        let mut held = Vec::new();
        for _ in 0..MAX_SERVED_CONNECTIONS / 2 {
            held.push(controller.enter(None).expect("a relayed place"));
        }
        assert!(controller.enter(None).is_none(), "half is for direct paths");
        for _ in 0..MAX_SERVED_CONNECTIONS / 2 {
            held.push(controller.enter(ip("127.0.0.1")).expect("a place"));
        }
        assert!(
            controller.enter(ip("127.0.0.1")).is_none(),
            "the node is full"
        );
        assert!(controller.enter(ip("198.51.100.7")).is_none());
        drop(held);
        let places = controller.places.lock().unwrap();
        assert_eq!(
            (places.total, places.relayed, places.per_ip.len()),
            (0, 0, 0)
        );
    }

    /// N2 of 16.11 (E1 of 22.11: every place, direct ones too): a
    /// connection is closed after the term without a `Get`, although its
    /// `Observe` subscription is alive; a `Get` starts the term again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn relayed_connection_without_a_get_loses_its_place() -> anyhow::Result<()> {
        use crate::{wire::tests::test_endpoint, DirectBlobsProtocol, ObjectId, PackBlobStore};
        use anyhow::Context;
        use futures_lite::StreamExt;
        use iroh::{endpoint::ConnectionError, protocol::Router};
        use iroh_blobs::{
            protocol::{GetRequest, ObserveRequest},
            store::mem::MemStore,
        };

        /// Every connection holds a relayed place.
        #[derive(Debug, Clone)]
        struct Relayed(Placed<DirectBlobsProtocol>);

        impl ProtocolHandler for Relayed {
            async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
                self.0.serve(connection).await
            }
        }

        let root = tempfile::tempdir()?;
        let store = crate::PackStore::open(root.path())?.with_free_space_reserve(0);
        let bytes = vec![7u8; 4096];
        let object = ObjectId::from(blake3::hash(&bytes));
        store.create(object, bytes.len() as u64)?;
        store.write_range(object, 0, &bytes)?;
        let controller = ServeController::new(Default::default())?;
        let blobs =
            DirectBlobsProtocol::with_controller(&PackBlobStore::new(store), controller.clone());
        let term = Duration::from_secs(2);
        let placed = Placed {
            get_term: term,
            ..Placed::new(blobs, &controller)
        };
        let router = Router::builder(test_endpoint().await?)
            .accept(crate::BLOBS_ALPN, Relayed(placed))
            .spawn();
        let client = test_endpoint().await?;
        let hash = iroh_blobs::Hash::from(object.0);
        // Two connections, each with a live subscription.
        let mut held = Vec::new();
        for _ in 0..2 {
            let addr = router.endpoint().addr();
            let connection = crate::connect(&client, addr, crate::BLOBS_ALPN).await?;
            let request = ObserveRequest::new(hash);
            let mut observe = Box::pin(
                MemStore::new()
                    .remote()
                    .observe(connection.clone(), request),
            );
            observe.next().await.context("a first bitfield")??;
            held.push((connection, observe));
        }
        // The second one asks for data within the term.
        tokio::time::sleep(term / 2).await;
        let getting = held[1].0.clone();
        let get = GetRequest::blob(hash);
        MemStore::new()
            .remote()
            .execute_get(getting.clone(), get)
            .await?;
        let closed = tokio::time::timeout(term * 2, held[0].0.closed())
            .await
            .context("an Observe alone kept the relayed place")?;
        assert!(
            matches!(&closed, ConnectionError::ApplicationClosed(close)
                if close.error_code == CLOSE_NO_REQUEST.into()),
            "{closed:?}"
        );
        // Without the Get the second one would close a few milliseconds
        // after the first; its term runs from the end of the Get.
        tokio::time::sleep(term / 4).await;
        assert!(
            getting.close_reason().is_none(),
            "a Get starts the term again"
        );
        tokio::time::timeout(term * 2, getting.closed())
            .await
            .context("the term after the Get")?;
        drop(held);
        client.close().await;
        router.shutdown().await?;
        Ok(())
    }

    /// Pre-TLS handshake window bounds direct IPv4 / IPv6 /64, relayed, and
    /// node-wide handshakes per second, resets every second, and skips loopback.
    #[test]
    fn handshake_window_bounds_per_ip_relayed_and_total() {
        let mut window = HandshakeWindow::default();
        let now = std::time::Instant::now();
        let v4 = Some("198.51.100.1".parse().unwrap());
        let v6_a = Some("2001:db8:1:2::1".parse().unwrap());
        let v6_b = Some("2001:db8:1:2::ffff".parse().unwrap());
        for _ in 0..MAX_HANDSHAKES_PER_IP_PER_SEC {
            assert!(window.admit(v4, now));
        }
        assert!(!window.admit(v4, now), "IPv4 per-second cap");
        for _ in 0..MAX_HANDSHAKES_PER_IP_PER_SEC {
            assert!(window.admit(v6_a, now));
        }
        assert!(!window.admit(v6_b, now), "IPv6 /64 per-second cap");
        for _ in 0..MAX_RELAYED_HANDSHAKES_PER_SEC {
            assert!(window.admit(None, now));
        }
        assert!(!window.admit(None, now), "relayed per-second cap");
        let used = MAX_HANDSHAKES_PER_IP_PER_SEC * 2 + MAX_RELAYED_HANDSHAKES_PER_SEC;
        let remaining = MAX_HANDSHAKES_PER_SEC - used;
        let extra = (0..100u32)
            .filter(|i| window.admit(Some(IpAddr::V4((0xcb00_7100 + i).into())), now))
            .count();
        assert_eq!(extra, remaining as usize, "node-wide per-second cap");
        assert!(window.admit(Some("127.0.0.1".parse().unwrap()), now));
        assert!(window.admit(v4, now + Duration::from_secs(1)), "next second");
    }

    /// Cross-connection control limiter caps rapid reconnects on `peers/1` and
    /// `changes/1` per IPv4 / IPv6 /64, per relay pool, and globally.
    #[test]
    fn control_limiter_bounds_requests_across_reconnections() {
        let mut limiter = ControlLimiter::default();
        let now = std::time::Instant::now();
        let host = Some("198.51.100.9".parse().unwrap());
        for _ in 0..CONTROL_REQUESTS_PER_IP_PER_MINUTE {
            assert!(limiter.admit(host, now));
        }
        assert!(!limiter.admit(host, now), "per-IP minute cap");
        for _ in 0..RELAYED_CONTROL_REQUESTS_PER_SEC {
            assert!(limiter.admit(None, now));
        }
        assert!(!limiter.admit(None, now), "relayed per-second cap");
        let used = CONTROL_REQUESTS_PER_IP_PER_MINUTE + RELAYED_CONTROL_REQUESTS_PER_SEC;
        let extra = (0..200u32)
            .filter(|i| limiter.admit(Some(IpAddr::V4((0xc633_6500 + i).into())), now))
            .count();
        assert_eq!(extra, (CONTROL_REQUESTS_PER_SEC - used) as usize);
        assert!(limiter.admit(Some("127.0.0.1".parse().unwrap()), now));
        assert!(limiter.admit(None, now + Duration::from_secs(1)));
    }
}
