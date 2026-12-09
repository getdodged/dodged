//! Типизированный IPC-контракт main ↔ сетевой роли DODGED.
//!
//! Канал использует кадр `u32 LE + postcard`. В сообщения не входят пути
//! или произвольные команды: свои каталоги роль находит сама
//! (`managed_data_root`) и работает только с идентификаторами объектов.
//! Единственные URL — адреса relay в `NetworkOptions`.

use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use thiserror::Error;

mod data_root;
pub use data_root::{
    is_writable_plain_dir, legacy_data_root, managed_data_root, program_files_data_root,
};

pub const MAX_FRAME_PAYLOAD: usize = 1024 * 1024;
/// Предел DNS-имени (RFC 1035).
const MAX_DNS_NAME_BYTES: usize = 253;
/// Максимальное число стартовых узлов Mainline DHT: в `NetworkOptions` и в
/// списке, с которым роль запускает узел DHT.
pub const MAX_DHT_BOOTSTRAP_NODES: usize = 64;
/// Узлов в списке одного места доски `Board` (`NODES_PER_PLACE`, протокол
/// §3.12).
pub const MAX_PLACE_NODES: usize = 4;
/// Максимальное число узлов с доски в `NetworkOptions`: 10 мест
/// (`MAX_PROPOSALS`) по [`MAX_PLACE_NODES`].
pub const MAX_BOARD_NODES: usize = 10 * MAX_PLACE_NODES;
/// Максимальное число relay в `NetworkOptions`.
pub const MAX_RELAYS: usize = 16;
/// Предел длины URL relay.
const MAX_RELAY_URL_BYTES: usize = 255;
const FRAME_HEADER_SIZE: usize = std::mem::size_of::<u32>();
/// Максимальное число источников в одном запросе загрузки.
pub const MAX_DOWNLOAD_PEERS: usize = 32;
/// Максимальное число корней релизов в одном запросе загрузки.
pub const MAX_DOWNLOAD_ROOTS: usize = 8;
/// Максимальное число объектов в одном запросе `Accept`; релиз длиннее
/// основной процесс передаёт несколькими запросами.
pub const MAX_ACCEPT_OBJECTS: usize = 256;
/// Максимальное число отрезков прежних паков в одном запросе загрузки.
pub const MAX_BASE_PIECES: usize = 4096;
/// Максимальное число добавленных библиотек игр.
pub const MAX_LIBRARIES: usize = 16;

pub type ObjectHash = [u8; 32];

/// A run of bytes of a new pack that an installed pack of the library is
/// said to hold: `len` bytes at `from` of `pack` are the bytes at `to` of the
/// object being downloaded. It is a hint: the role believes a 16 KiB group
/// only when the bao tree of the new pack confirms it.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BasePiece {
    pub pack: ObjectHash,
    pub from: u64,
    pub to: u64,
    pub len: u64,
}

impl BasePiece {
    /// The first `len` bytes of `pack` at the same place of the new pack.
    pub fn head(pack: ObjectHash, len: u64) -> Self {
        Self {
            pack,
            from: 0,
            to: 0,
            len,
        }
    }

    /// The pieces as a request carries them: empty ones dropped, in the
    /// order of the new pack, a piece that continues its neighbour in both
    /// packs joined to it, and of more than [`MAX_BASE_PIECES`] the longest
    /// kept. Pieces that overlap in the new pack stay and are refused by
    /// [`DownloadSpec::validate`].
    pub fn plan(mut pieces: Vec<BasePiece>) -> Vec<BasePiece> {
        pieces.retain(|piece| piece.len > 0);
        pieces.sort_by_key(|piece| (piece.to, piece.len));
        let mut plan: Vec<BasePiece> = Vec::with_capacity(pieces.len());
        for piece in pieces {
            match plan.last_mut() {
                Some(last)
                    if last.pack == piece.pack
                        && last.to.checked_add(last.len) == Some(piece.to)
                        && last.from.checked_add(last.len) == Some(piece.from)
                        && last.len.checked_add(piece.len).is_some() =>
                {
                    last.len += piece.len
                }
                _ => plan.push(piece),
            }
        }
        if plan.len() > MAX_BASE_PIECES {
            plan.sort_by_key(|piece| std::cmp::Reverse(piece.len));
            plan.truncate(MAX_BASE_PIECES);
            plan.sort_by_key(|piece| piece.to);
        }
        plan
    }
}

/// Requested visibility. The public node key is owned by the role
/// (`state/node.key`) and is reported only in `Event::Status`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Mode {
    Invisible,
    Public,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Limits {
    pub upload_bytes_per_second: u64,
    /// Download (receive) limit; 0 means unlimited. Halved while a game runs (§6).
    pub download_bytes_per_second: u64,
    pub slots: u16,
}

/// Сетевые настройки endpoint роли. Проброс портов, DHT и relay по
/// умолчанию выключены.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct NetworkOptions {
    pub portmapper: bool,
    /// Свои стартовые узлы DHT пользователя «хост:порт» (DNS-имя или IP);
    /// имена разрешает роль. Пустой список без `mainline` — DHT выключен.
    pub dht_bootstrap: Vec<String>,
    /// Публичная Mainline: роль сама добавляет её стартовые имена
    /// (`MAINLINE_BOOTSTRAP`), снимок сборки и узлы доски (политика §5).
    #[serde(default)]
    pub mainline: bool,
    /// Узлы живых мест доски `Board`, которые основной процесс прочитал из
    /// TON с доказательствами: адреса UDP. Их пишет держатель места, поэтому
    /// адрес недоверенный: роль берёт его только как вход в Mainline DHT, сама
    /// отбрасывает немаршрутизируемые и ограничивает их число в списке.
    pub board_nodes: Vec<std::net::SocketAddr>,
    /// Relay iroh обоих endpoint: `https://хост` или `http://хост:порт`.
    /// Сначала прямой путь; данные идут через relay, когда пробить его не
    /// удалось. Пустой список — relay выключен.
    pub relays: Vec<String>,
}

impl NetworkOptions {
    /// DHT включён: публичная Mainline или свои узлы.
    pub fn dht(&self) -> bool {
        self.mainline || !self.dht_bootstrap.is_empty()
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.dht_bootstrap.len() > MAX_DHT_BOOTSTRAP_NODES {
            return Err("too many DHT bootstrap nodes");
        }
        if !self.dht_bootstrap.iter().all(|node| is_dht_node(node)) {
            return Err("DHT bootstrap node must be host:port");
        }
        if self.board_nodes.len() > MAX_BOARD_NODES {
            return Err("too many Board nodes");
        }
        if self.relays.len() > MAX_RELAYS {
            return Err("too many relays");
        }
        if !self.relays.iter().all(|url| is_relay_url(url)) {
            return Err("relay must be http(s)://host[:port]");
        }
        Ok(())
    }
}

/// A DHT node as the role and the settings accept it: `host:port` with a
/// strict lower-case DNS name, or `ip:port` (IPv6 in brackets); the port is
/// 1–65535.
pub fn is_dht_node(node: &str) -> bool {
    let named = node.rsplit_once(':').is_some_and(|(host, port)| {
        is_dns_name(host) && port.parse::<u16>().is_ok_and(|port| port != 0)
    });
    named
        || node
            .parse::<std::net::SocketAddr>()
            .is_ok_and(|addr| addr.port() != 0)
}

/// URL relay: схема `http` или `https`, хост (DNS-имя, можно с точкой в
/// конце, или IP) и необязательный порт; без пути, не длиннее
/// [`MAX_RELAY_URL_BYTES`]. Так URL relay принимают роль и настройки.
pub fn is_relay_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    let Some(authority) = rest.map(|rest| rest.strip_suffix('/').unwrap_or(rest)) else {
        return false;
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let named = is_dns_name(host.strip_suffix('.').unwrap_or(host))
        && port.is_none_or(|port| port.parse::<u16>().is_ok_and(|port| port != 0));
    url.len() <= MAX_RELAY_URL_BYTES && (named || authority.parse::<std::net::SocketAddr>().is_ok())
}

/// Строгое LDH-имя: метки 1–63 байта из `a-z0-9-`, без дефиса по краям.
fn is_dns_name(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= MAX_DNS_NAME_BYTES
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
}

/// Сериализуемое описание прямого источника. Роль сама строит `EndpointAddr`
/// и не принимает произвольные URI или пути через IPC.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DownloadPeer {
    pub endpoint_id: [u8; 32],
    pub ipv4: Option<[u8; 4]>,
    pub ipv6: Option<[u8; 16]>,
    pub port: u16,
}

/// Размер объекта загрузки (архитектура раздачи, §3).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum ObjectSize {
    /// Размер из проверенного манифеста.
    Exact(u64),
    /// Корневой объект (манифест релиза, индекс каталога): размера в TON нет,
    /// роль берёт его из проверенного bao-ответа пира и отклоняет больше предела.
    Bounded(u64),
}

impl ObjectSize {
    pub fn exact(self) -> Option<u64> {
        match self {
            Self::Exact(size) => Some(size),
            Self::Bounded(_) => None,
        }
    }
}

/// Полный план одной bounded-загрузки. Данные проверяются деревом bao по
/// корню `hash`, поэтому размер кадра не зависит от размера объекта.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DownloadSpec {
    pub request_id: u64,
    pub hash: ObjectHash,
    pub size: ObjectSize,
    pub peers: Vec<DownloadPeer>,
    /// Pieces of installed packs that hold bytes of this object:
    /// `import_partial` takes every group of them that the bao tree of the
    /// object confirms (§5). At most [`MAX_BASE_PIECES`], in the order of
    /// the object, without overlap and inside its exact size. Empty: the
    /// whole object is fetched.
    pub base: Vec<BasePiece>,
    /// Release roots (`manifestHash`) whose providers the role looks up in
    /// the DHT (protocol §5.2): the release of the object first, then the
    /// previous releases of the game. Empty: no lookup.
    pub roots: Vec<ObjectHash>,
    /// The store the object goes into, by its place among the libraries the
    /// role was started with (0: the default library). A store the role
    /// does not have refuses the download.
    #[serde(default)]
    pub library: u32,
}

impl DownloadSpec {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.request_id == 0 {
            return Err("download request id must be non-zero");
        }
        if matches!(self.size, ObjectSize::Exact(0) | ObjectSize::Bounded(0)) {
            return Err("download size must be positive");
        }
        // Без пиров роль ищет источники в DHT (§4.3).
        if self.peers.len() > MAX_DOWNLOAD_PEERS {
            return Err("download peer count is outside the bounded range");
        }
        if self.roots.len() > MAX_DOWNLOAD_ROOTS {
            return Err("download root count is outside the bounded range");
        }
        for peer in &self.peers {
            if peer.port == 0 || (peer.ipv4.is_none() && peer.ipv6.is_none()) {
                return Err("download peer must have a port and an IP address");
            }
        }
        if self.base.len() > MAX_BASE_PIECES {
            return Err("download base piece count is outside the bounded range");
        }
        // Pieces are placed by an exact size only.
        let size = match self.size {
            ObjectSize::Exact(size) => size,
            ObjectSize::Bounded(_) if self.base.is_empty() => return Ok(()),
            ObjectSize::Bounded(_) => return Err("download base needs an exact size"),
        };
        let mut covered = 0u64;
        for piece in &self.base {
            let end = piece.to.checked_add(piece.len);
            if piece.len == 0 || piece.from.checked_add(piece.len).is_none() {
                return Err("download base piece must be a non-empty range");
            }
            if end.is_none_or(|end| end > size) {
                return Err("download base piece exceeds the object size");
            }
            if piece.to < covered {
                return Err("download base pieces must be in order without overlap");
            }
            covered = piece.to + piece.len;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Request {
    Start {
        mode: Mode,
        limits: Limits,
        network: NetworkOptions,
    },
    SetMode(Mode),
    RemoveObject {
        hash: ObjectHash,
    },
    /// Main verified the sealed object and moved it into the library; the
    /// role serves it from there read-only (§5).
    InstallCommitted {
        hash: ObjectHash,
    },
    Validate {
        hash: ObjectHash,
    },
    Download(DownloadSpec),
    CancelDownload {
        request_id: u64,
    },
    SetLimits(Limits),
    GameRunning(bool),
    Shutdown,
    /// Mainline `get_peers` for `serverKey(GameKey)` (protocol §5.2) by the
    /// lookup node; answered by [`Event::ServersFound`] with the same
    /// `request_id`.
    FindServers {
        request_id: u64,
        game_key: [u8; 32],
    },
    /// How many seeders the network names for release `root` (policy §6:
    /// the order of the builds of one game): the distinct nodes a search of
    /// the root finds within its time, at most [`MAX_SEEDERS_COUNTED`];
    /// answered by [`Event::SeedersCounted`] with the same `request_id`.
    CountSeeders {
        request_id: u64,
        root: ObjectHash,
    },
    /// The public node announces this release root (`contentKey(root)`,
    /// protocol §5.2) while it is public, at most 200 roots; main sends it
    /// from the first verified group of a release and for installed ones.
    Announce {
        root: ObjectHash,
    },
    Unannounce {
        root: ObjectHash,
    },
    /// The tip wallet (32 bytes of an address in chain 0) of the signed
    /// `DGWHO1` record of the public node, and nowhere else; `None` removes it.
    SetTipWallet(Option<[u8; 32]>),
    /// Main laid out the files of these objects in the `staging` folder of
    /// the role's store (what the player publishes). The role checks each
    /// one itself — a plain file of this size whose BLAKE3 is `hash` — and
    /// takes it into its store without a restart; each object is answered
    /// by [`Event::Accepted`] or [`Event::Refused`] with the same
    /// `request_id`. At most [`MAX_ACCEPT_OBJECTS`] objects.
    Accept {
        request_id: u64,
        objects: Vec<AcceptObject>,
        /// Which store of the role (`0`: default, `i > 0`: added library `i - 1`).
        #[serde(default)]
        library: u32,
    },
    /// Заявки к игре `game_key`, которые узел отдаёт по `changes/1`
    /// (протокол §5.5): `own` — свои, `others` — чужие, чьи объекты у него
    /// лежат; замена прежних. Оба пусты — у узла для игры ничего нет. Не
    /// больше `dodged_sdk_proto::change::MAX_OFFERS` заявок по
    /// `MAX_OFFER_BYTES` байт (иначе `Fault::BadRequest`); тему
    /// `changesRoot` main объявляет
    /// обычным `Announce`.
    Offers {
        game_key: [u8; 32],
        own: Vec<Vec<u8>>,
        others: Vec<Vec<u8>>,
    },
    /// Заявки к игре `game_key`, которые отдают другие узлы (протокол §5.5,
    /// docs/source-changes-design.md §9а.8): роль спрашивает невидимым
    /// endpoint сначала узлы `known`, которых она знает в этой сессии, затем
    /// тему `changesRoot` в DHT, всего не больше [`MAX_ASKED_NODES`] узлов, не
    /// дольше [`FIND_OFFERS_TIME`]. Ответ — [`Event::OffersFound`] с тем же
    /// `request_id`; `known` длиннее предела — `Fault::BadRequest`.
    FindOffers {
        request_id: u64,
        game_key: [u8; 32],
        known: Vec<[u8; 32]>,
    },
    /// Узлы DHT для места на доске (политика §5): роль отвечает
    /// [`Event::BoardNodes`] с тем же `request_id` — кандидатами по учёту
    /// аптайма своих контактов и числом адресов `written` (что записано на
    /// месте сейчас), не ответивших за последний час. Не больше
    /// [`MAX_PLACE_NODES`] адресов, иначе `Fault::BadRequest`.
    BoardNodes {
        request_id: u64,
        written: Vec<std::net::SocketAddr>,
    },
    /// Publishes a signed 5-digit VIP referral code binding (or revocation) to
    /// DODGED's iroh network (local public store + closest open nodes).
    PublishReferral {
        request_id: u64,
        code: String,
        signed: Vec<u8>,
    },
    /// Looks up signed 5-digit VIP referral code records in DODGED's iroh
    /// network (local store + DHT topic + closest open nodes).
    FindReferral {
        request_id: u64,
        code: String,
    },
}

/// Timeout of one [`Request::FindReferral`] / [`Request::PublishReferral`] round.
pub const FIND_REFERRAL_TIME: std::time::Duration = std::time::Duration::from_secs(6);
/// Maximum signed records returned in [`Event::ReferralFound`].
pub const MAX_REFERRAL_RECORDS: usize = 16;

/// Seeders one [`Request::CountSeeders`] counts at most: more stand as many.
pub const MAX_SEEDERS_COUNTED: usize = 64;

/// Узлов, которых спрашивает один [`Request::FindOffers`].
pub const MAX_ASKED_NODES: usize = 64;
/// Строк в [`Event::OffersFound`]: кадр остаётся меньше
/// [`MAX_FRAME_PAYLOAD`]; ответы сверх предела отбрасываются.
pub const MAX_FOUND_OFFERS: usize = 512;
/// Сколько роль ищет заявки одного [`Request::FindOffers`].
pub const FIND_OFFERS_TIME: std::time::Duration = std::time::Duration::from_secs(15);

/// Заявка, как её отдал узел: байты (роль их не проверяет — проверяет main),
/// узел и его сеть — /24 или /48 адреса, на котором узел подтвердил себя
/// `DGWHO1`, или `relay` для узла, известного только по relay.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FoundOffer {
    pub offer: Vec<u8>,
    pub node: [u8; 32],
    pub net: String,
}
/// One object of [`Request::Accept`]: what main says about it. The role
/// believes neither value until it has read the file.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AcceptObject {
    pub hash: ObjectHash,
    pub size: u64,
}

/// Why the role did not take an object of [`Request::Accept`].
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Refusal {
    /// No `Start` yet, or a new `Start` came meanwhile.
    NotStarted,
    /// Too many objects wait for their check already.
    Busy,
    /// No file of the object in `staging`.
    Missing,
    /// Not a plain file: a link or another reparse point.
    NotAFile,
    /// The size is zero, above the largest object, or not the file's size.
    WrongSize,
    /// The BLAKE3 of the file is not `hash`.
    WrongHash,
    /// The store could not take the files (disk, access rights).
    Store,
}

/// What the role could not do, as [`Event::Error`] names it. The role writes
/// the technical detail to its log; the text a person reads is main's.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Fault {
    /// A frame of the pipe is not a request or does not decode.
    BadFrame,
    /// `Start` failed; the role exits.
    StartFailed,
    /// A request that needs a started role came before `Start`.
    NotStarted,
    /// The mode was not switched; the role stays in the mode it had.
    ModeNotSwitched,
    /// A request outside its bounds: limits, a download plan, a list length.
    BadRequest,
    /// A download with this request id runs already.
    DownloadIdActive,
    /// `InstallCommitted`: the installed pack does not match the store.
    InstallMismatch,
    /// `Validate` of an object the role does not hold.
    UnknownObject,
    /// `Validate` found damaged ranges or could not read the object.
    ObjectDamaged,
    /// More release roots than the role announces.
    TooManyAnnounces,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Rates {
    pub download_bytes_per_second: u64,
    pub upload_bytes_per_second: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Reachability {
    /// Not checked yet: the node has a global address and announces, no
    /// open node has probed it.
    Unknown,
    /// An open node reached the `DGWHO1` port of the node.
    Open,
    Upnp,
    Closed,
    /// Not open, but open nodes hold the node's record: downloaders reach
    /// it through its relay (protocol §5.4).
    Registered,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Event {
    Status {
        mode: Mode,
        /// EndpointId of the public endpoint while it is open.
        public_node_id: Option<[u8; 32]>,
        reachability: Reachability,
        peers: u16,
        rates: Rates,
        /// The DHT is on, the session has been up for a while and its lookup
        /// node still knows no other node: the entry into the DHT failed.
        dht_unreachable: bool,
    },
    DownloadProgress {
        request_id: u64,
        hash: ObjectHash,
        verified_bytes: u64,
        total_bytes: u64,
        peers: u16,
    },
    DownloadComplete {
        request_id: u64,
        hash: ObjectHash,
        total_bytes: u64,
        downloaded_bytes: u64,
        providers_used: u16,
    },
    DownloadFailed {
        request_id: u64,
        hash: ObjectHash,
        reason: String,
    },
    Error(Fault),
    /// The role holds this object of [`Request::Accept`] and serves it.
    Accepted {
        request_id: u64,
        hash: ObjectHash,
    },
    /// The role did not take this object of [`Request::Accept`].
    Refused {
        request_id: u64,
        hash: ObjectHash,
        reason: Refusal,
    },
    /// Sockets announced for a game's dedicated servers; unverified until
    /// main polls their signed beacon. Empty without a DHT.
    ServersFound {
        request_id: u64,
        servers: Vec<std::net::SocketAddr>,
    },
    /// The answer to [`Request::CountSeeders`]; 0 without a DHT.
    SeedersCounted {
        request_id: u64,
        seeders: u32,
    },
    /// After `DownloadComplete`: the providers that sent verified bytes of
    /// the object, for the choice of the tip recipient (policy §4).
    Delivered {
        request_id: u64,
        hash: ObjectHash,
        providers: Vec<DeliveredBy>,
    },
    /// The answer to [`Request::FindOffers`]: at most [`MAX_FOUND_OFFERS`]
    /// rows; empty without a started role.
    OffersFound {
        request_id: u64,
        found: Vec<FoundOffer>,
    },
    /// Ответ на [`Request::BoardNodes`]: не больше [`MAX_PLACE_NODES`]
    /// кандидатов (глобальные адреса, не из своих сетей) и число молчащих
    /// записанных; без запущенной роли кандидатов нет, молчат все.
    BoardNodes {
        request_id: u64,
        candidates: Vec<std::net::SocketAddr>,
        silent: u16,
    },
    /// Result of [`Request::PublishReferral`]: how many remote/local nodes accepted the record.
    ReferralPublished {
        request_id: u64,
        stored: u32,
    },
    /// Result of [`Request::FindReferral`]: unchecked signed records returned by iroh nodes.
    ReferralFound {
        request_id: u64,
        records: Vec<Vec<u8>>,
    },
}

/// One provider of a completed download.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DeliveredBy {
    pub endpoint_id: [u8; 32],
    /// Verified bytes of the object it sent in this download.
    pub bytes: u64,
    /// The seeder wallet (`tipWallet`) of its signed `DGWHO1` record; `None`
    /// for a provider without one or not found by a lookup.
    pub tip_wallet: Option<[u8; 32]>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Message {
    Request(Request),
    Event(Event),
}

#[derive(Debug, Error, Eq, PartialEq)]
pub enum FrameError {
    #[error("frame is shorter than its length header")]
    TruncatedHeader,
    #[error("frame payload is truncated: expected {expected} bytes, got {actual}")]
    TruncatedPayload { expected: usize, actual: usize },
    /// The payload holds more than one message.
    #[error("frame has trailing bytes")]
    TrailingBytes,
    #[error("frame payload is too large: {0} bytes")]
    FrameTooLarge(usize),
    #[error("postcard decode failed: {0}")]
    Decode(String),
    #[error("postcard encode failed: {0}")]
    Encode(String),
    #[error("IPC I/O failed: {0}")]
    Io(String),
}

pub fn encode_frame(message: &Message) -> Result<Vec<u8>, FrameError> {
    let payload =
        postcard::to_allocvec(message).map_err(|error| FrameError::Encode(error.to_string()))?;
    if payload.len() > MAX_FRAME_PAYLOAD {
        return Err(FrameError::FrameTooLarge(payload.len()));
    }
    let length =
        u32::try_from(payload.len()).map_err(|_| FrameError::FrameTooLarge(payload.len()))?;
    let mut frame = Vec::with_capacity(FRAME_HEADER_SIZE + payload.len());
    frame.extend_from_slice(&length.to_le_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// One message, and nothing after it.
fn decode_payload(payload: &[u8]) -> Result<Message, FrameError> {
    let (message, rest) = postcard::take_from_bytes(payload)
        .map_err(|error| FrameError::Decode(error.to_string()))?;
    if !rest.is_empty() {
        return Err(FrameError::TrailingBytes);
    }
    Ok(message)
}

/// Reads one frame from a blocking role pipe. Clean EOF before a new header is
/// returned as `Ok(None)`; partial headers/payloads remain protocol errors.
pub fn read_frame<R: Read>(reader: &mut R) -> Result<Option<Message>, FrameError> {
    let mut header = [0u8; FRAME_HEADER_SIZE];
    let read = reader
        .read(&mut header[..1])
        .map_err(|error| FrameError::Io(error.to_string()))?;
    if read == 0 {
        return Ok(None);
    }
    reader
        .read_exact(&mut header[1..])
        .map_err(|error| match error.kind() {
            io::ErrorKind::UnexpectedEof => FrameError::TruncatedHeader,
            _ => FrameError::Io(error.to_string()),
        })?;
    let expected = u32::from_le_bytes(header) as usize;
    if expected > MAX_FRAME_PAYLOAD {
        return Err(FrameError::FrameTooLarge(expected));
    }
    let mut payload = vec![0u8; expected];
    let mut actual = 0usize;
    while actual < expected {
        let count = reader
            .read(&mut payload[actual..])
            .map_err(|error| FrameError::Io(error.to_string()))?;
        if count == 0 {
            return Err(FrameError::TruncatedPayload { expected, actual });
        }
        actual += count;
    }
    decode_payload(&payload).map(Some)
}

pub fn write_frame<W: Write>(writer: &mut W, message: &Message) -> Result<(), FrameError> {
    let frame = encode_frame(message)?;
    writer
        .write_all(&frame)
        .map_err(|error| FrameError::Io(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_request_roundtrips() {
        let message = Message::Request(Request::Start {
            mode: Mode::Public,
            limits: Limits {
                upload_bytes_per_second: 123_456,
                download_bytes_per_second: 654_321,
                slots: 4,
            },
            network: NetworkOptions {
                portmapper: true,
                dht_bootstrap: vec!["router.example:6881".into(), "[::1]:6881".into()],
                mainline: true,
                board_nodes: vec!["192.0.2.1:6881".parse().unwrap()],
                relays: vec!["https://relay.example.".into()],
            },
        });
        let frame = encode_frame(&message).expect("encode");
        assert_eq!(decode(&frame).expect("decode"), message);
    }

    #[test]
    fn network_options_default_off_and_reject_untyped_hosts() {
        let options = NetworkOptions::default();
        assert!(!options.portmapper && options.relays.is_empty());
        options.validate().expect("default options are valid");
        for node in [
            "router.example",
            "router.example:0",
            "udp://router.example:6881",
            "Router.Example:6881",
            "-router.example:6881",
            "router..example:6881",
            "user@router.example:6881",
            "router.example:65536",
            "router .example:6881",
            "127.0.0.1:0",
            "[::1]:0",
            "::1:6881x",
        ] {
            let options = NetworkOptions {
                dht_bootstrap: vec![node.into()],
                ..Default::default()
            };
            assert!(options.validate().is_err(), "{node:?} must be rejected");
        }
        for node in ["router.example:6881", "192.0.2.1:1", "[2001:db8::1]:65535"] {
            assert!(is_dht_node(node), "{node:?}");
        }
        // Board nodes: 4 for each of the 10 places, not one more.
        let board = |count: usize| NetworkOptions {
            board_nodes: vec!["192.0.2.1:6881".parse().unwrap(); count],
            ..Default::default()
        };
        assert!(options.board_nodes.is_empty());
        board(MAX_BOARD_NODES).validate().expect("a full Board");
        assert!(board(MAX_BOARD_NODES + 1).validate().is_err());
    }

    /// Relays are `http(s)://host[:port]` without a path, at most 16.
    #[test]
    fn relays_are_bounded_http_urls() {
        let with = |relays: Vec<String>| NetworkOptions {
            relays,
            ..Default::default()
        };
        let long = format!("https://{}.example", "a".repeat(63));
        for url in [
            "https://use1-1.relay.n0.iroh.link.",
            "https://relay.example/",
            "https://relay.example:8443",
            "http://127.0.0.1:3340",
            "http://[::1]:3340",
            long.as_str(),
        ] {
            assert!(with(vec![url.into()]).validate().is_ok(), "{url:?}");
        }
        let too_long = format!("https://{}", vec!["a".repeat(63); 4].join("."));
        assert!(too_long.len() > MAX_RELAY_URL_BYTES);
        for url in [
            "",
            "relay.example",
            "ftp://relay.example",
            "https://",
            "https://relay.example/path",
            "https://relay.example:0",
            "https://user@relay.example",
            "https://Relay.Example",
            "https://relay.example?x=1",
            too_long.as_str(),
        ] {
            assert!(with(vec![url.into()]).validate().is_err(), "{url:?}");
        }
        let many = |count| with(vec!["https://relay.example".into(); count]);
        assert!(many(MAX_RELAYS).validate().is_ok());
        assert!(many(MAX_RELAYS + 1).validate().is_err());
    }

    #[test]
    fn bounded_download_plan_roundtrips_and_validates() {
        let spec = DownloadSpec {
            library: 0,
            request_id: 7,
            hash: [2; 32],
            // 64 GiB: the frame carries no per-group data.
            size: ObjectSize::Exact(64 << 30),
            peers: vec![
                DownloadPeer {
                    endpoint_id: [3; 32],
                    ipv4: Some([127, 0, 0, 1]),
                    ipv6: Some([1; 16]),
                    port: 44_445,
                };
                MAX_DOWNLOAD_PEERS
            ],
            base: vec![BasePiece::head([4; 32], 64 << 30)],
            roots: vec![[5; 32]; MAX_DOWNLOAD_ROOTS],
        };
        spec.validate().expect("valid download plan");
        let message = Message::Request(Request::Download(spec.clone()));
        let frame = encode_frame(&message).expect("encode download");
        assert!(
            frame.len() < 4096,
            "download frame is {} bytes",
            frame.len()
        );
        assert_eq!(decode(&frame).expect("decode download"), message);
    }

    /// The pieces of a download: at most 4096, in the order of the new pack,
    /// without overlap, inside its exact size; the largest request fits a
    /// frame. `plan` joins neighbours and keeps the longest pieces.
    #[test]
    fn base_pieces_are_bounded_ordered_and_inside_the_object() {
        const SIZE: u64 = 512 << 20;
        let piece = |pack: u8, from: u64, to: u64, len: u64| BasePiece {
            pack: [pack; 32],
            from,
            to,
            len,
        };
        let with = |size: ObjectSize, base: Vec<BasePiece>| DownloadSpec {
            library: 0,
            request_id: 1,
            hash: [2; 32],
            size,
            peers: Vec::new(),
            base,
            roots: Vec::new(),
        };
        let exact = |base: Vec<BasePiece>| with(ObjectSize::Exact(SIZE), base).validate();
        // Far offsets in the sources: the varints at their longest.
        let many = |count: u64| {
            (0..count)
                .map(|index| piece(index as u8, u64::MAX - 100_000, index * 100_000, 99_999))
                .collect::<Vec<_>>()
        };
        let full = with(ObjectSize::Exact(SIZE), many(MAX_BASE_PIECES as u64));
        full.validate().expect("4096 pieces");
        let message = Message::Request(Request::Download(full));
        let frame = encode_frame(&message).expect("the largest plan fits a frame");
        assert_eq!(decode(&frame).expect("decode"), message);
        assert!(exact(many(MAX_BASE_PIECES as u64 + 1)).is_err(), "4097");

        exact(vec![piece(1, 0, 0, 10), piece(2, 5, 10, SIZE - 10)]).expect("touching");
        exact(vec![piece(1, 0, SIZE - 1, 1)]).expect("the last byte");
        for (case, base) in [
            ("overlap", vec![piece(1, 0, 0, 10), piece(2, 0, 9, 10)]),
            ("same place", vec![piece(1, 0, 0, 10), piece(2, 0, 0, 10)]),
            (
                "out of order",
                vec![piece(1, 0, 20, 10), piece(2, 0, 0, 10)],
            ),
            ("beyond the object", vec![piece(1, 0, SIZE - 1, 2)]),
            ("starts beyond the object", vec![piece(1, 0, SIZE, 1)]),
            ("empty", vec![piece(1, 0, 0, 0)]),
            ("target overflow", vec![piece(1, 0, u64::MAX, 2)]),
            ("source overflow", vec![piece(1, u64::MAX, 0, 2)]),
        ] {
            assert!(exact(base).is_err(), "{case}");
        }
        let unsized_object = with(ObjectSize::Bounded(SIZE), vec![piece(1, 0, 0, 10)]);
        assert!(unsized_object.validate().is_err(), "no exact size");

        // Neighbours in both packs become one piece; a gap in the source, or
        // another source, keeps them apart.
        let planned = BasePiece::plan(vec![
            piece(1, 130, 30, 5),
            piece(1, 100, 0, 10),
            piece(1, 110, 10, 20),
            piece(2, 135, 35, 5),
            piece(1, 0, 40, 0),
            piece(1, 500, 40, 5),
        ]);
        let joined = vec![
            piece(1, 100, 0, 35),
            piece(2, 135, 35, 5),
            piece(1, 500, 40, 5),
        ];
        assert_eq!(planned, joined);
        exact(planned).expect("a plan is valid");
        // Above the limit the shortest pieces go.
        let mut long = many(MAX_BASE_PIECES as u64 + 2);
        long[7].len = 1;
        long[9].len = 2;
        let planned = BasePiece::plan(long.clone());
        assert_eq!(planned.len(), MAX_BASE_PIECES);
        long.remove(9);
        long.remove(7);
        assert_eq!(planned, long);
        assert_eq!(BasePiece::head([3; 32], 9), piece(3, 0, 0, 9));
    }

    #[test]
    fn download_plan_rejects_unbounded_or_mismatched_manifest() {
        let mut spec = DownloadSpec {
            library: 0,
            request_id: 1,
            hash: [0; 32],
            size: ObjectSize::Bounded(16 * 1024),
            peers: vec![DownloadPeer {
                endpoint_id: [1; 32],
                ipv4: Some([127, 0, 0, 1]),
                ipv6: None,
                port: 44_445,
            }],
            base: Vec::new(),
            roots: vec![[0; 32]],
        };
        assert!(spec.validate().is_ok());
        spec.roots = vec![[0; 32]; MAX_DOWNLOAD_ROOTS + 1];
        assert!(spec.validate().is_err());
        spec.roots.clear();
        spec.size = ObjectSize::Bounded(0);
        assert!(spec.validate().is_err());
        spec.size = ObjectSize::Exact(16 * 1024);
        spec.peers[0].port = 0;
        assert!(spec.validate().is_err());
    }

    /// The requests and the event of protocol v1 (N2, N3) round-trip.
    #[test]
    fn announce_tip_servers_and_delivered_roundtrip() {
        use dodged_sdk_proto::change::{MAX_OFFERS, MAX_OFFER_BYTES};
        for message in [
            Message::Request(Request::Announce { root: [1; 32] }),
            Message::Request(Request::Unannounce { root: [1; 32] }),
            Message::Request(Request::SetTipWallet(Some([2; 32]))),
            Message::Request(Request::SetTipWallet(None)),
            Message::Request(Request::FindServers {
                request_id: 3,
                game_key: [4; 32],
            }),
            Message::Request(Request::CountSeeders {
                request_id: 3,
                root: [4; 32],
            }),
            Message::Event(Event::SeedersCounted {
                request_id: 3,
                seeders: 64,
            }),
            Message::Request(Request::Offers {
                game_key: [4; 32],
                own: vec![vec![1; MAX_OFFER_BYTES]; MAX_OFFERS],
                others: Vec::new(),
            }),
            Message::Event(Event::Delivered {
                request_id: 5,
                hash: [6; 32],
                providers: vec![DeliveredBy {
                    endpoint_id: [7; 32],
                    bytes: 64 << 20,
                    tip_wallet: Some([8; 32]),
                }],
            }),
            Message::Request(Request::BoardNodes {
                request_id: 9,
                written: vec!["[2a00:1450::1]:6881".parse().unwrap(); MAX_PLACE_NODES],
            }),
            Message::Event(Event::BoardNodes {
                request_id: 9,
                candidates: vec!["8.8.8.8:6881".parse().unwrap(); MAX_PLACE_NODES],
                silent: 2,
            }),
        ] {
            let frame = encode_frame(&message).expect("encode");
            assert_eq!(decode(&frame).expect("decode"), message);
        }
    }

    /// `FindOffers` with every known node and the fullest `OffersFound`
    /// round-trip in one frame.
    #[test]
    fn find_offers_and_its_answer_fit_a_frame() {
        use dodged_sdk_proto::change::MAX_OFFER_BYTES;
        let found = FoundOffer {
            offer: vec![1; MAX_OFFER_BYTES],
            node: [2; 32],
            net: "2001:db8:ffff::".into(),
        };
        for message in [
            Message::Request(Request::FindOffers {
                request_id: 1,
                game_key: [3; 32],
                known: vec![[4; 32]; MAX_ASKED_NODES],
            }),
            Message::Event(Event::OffersFound {
                request_id: 1,
                found: vec![found; MAX_FOUND_OFFERS],
            }),
        ] {
            let frame = encode_frame(&message).expect("encode");
            assert_eq!(decode(&frame).expect("decode"), message);
        }
    }

    /// `Accept` with a full list fits a frame; its answers round-trip.
    #[test]
    fn accept_and_its_answers_roundtrip() {
        let object = AcceptObject {
            hash: [9; 32],
            size: 16 << 30,
        };
        for message in [
            Message::Request(Request::Accept {
                request_id: 7,
                objects: vec![object; MAX_ACCEPT_OBJECTS],
                library: 0,
            }),
            Message::Event(Event::Accepted {
                request_id: 7,
                hash: [9; 32],
            }),
            Message::Event(Event::Refused {
                request_id: 7,
                hash: [9; 32],
                reason: Refusal::WrongHash,
            }),
            Message::Event(Event::Error(Fault::BadRequest)),
        ] {
            let frame = encode_frame(&message).expect("encode");
            assert!(frame.len() < MAX_FRAME_PAYLOAD / 8, "{}", frame.len());
            assert_eq!(decode(&frame).expect("decode"), message);
        }
    }

    #[test]
    fn oversized_frame_is_rejected_before_transport() {
        let message = Message::Event(Event::DownloadFailed {
            request_id: 1,
            hash: [0; 32],
            reason: "x".repeat(MAX_FRAME_PAYLOAD),
        });
        assert!(matches!(
            encode_frame(&message),
            Err(FrameError::FrameTooLarge(size)) if size > MAX_FRAME_PAYLOAD
        ));
    }

    #[test]
    fn unknown_enum_discriminant_is_rejected() {
        let payload = [0xff];
        let mut frame = Vec::new();
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(&payload);
        assert!(matches!(decode(&frame), Err(FrameError::Decode(_))));
    }

    /// The one message of a frame, read as a role pipe reads it.
    fn decode(frame: &[u8]) -> Result<Message, FrameError> {
        let mut reader = frame;
        let message = read_frame(&mut reader)?.ok_or(FrameError::TruncatedHeader)?;
        assert!(reader.is_empty(), "the frame was read to its end");
        Ok(message)
    }

    #[test]
    fn truncated_and_trailing_frames_are_rejected() {
        assert_eq!(decode(&[1, 0, 0]), Err(FrameError::TruncatedHeader));
        assert_eq!(
            decode(&[2, 0, 0, 0, 1]),
            Err(FrameError::TruncatedPayload {
                expected: 2,
                actual: 1,
            })
        );
        // A message and a byte after it inside one payload.
        let mut frame = encode_frame(&Message::Request(Request::Shutdown)).unwrap();
        frame.push(0);
        let length = (frame.len() - FRAME_HEADER_SIZE) as u32;
        frame[..FRAME_HEADER_SIZE].copy_from_slice(&length.to_le_bytes());
        assert_eq!(decode(&frame), Err(FrameError::TrailingBytes));
    }

    #[test]
    fn blocking_pipe_helpers_roundtrip_one_frame() {
        let message = Message::Request(Request::Shutdown);
        let mut pipe = Vec::new();
        write_frame(&mut pipe, &message).expect("write");
        let mut reader = pipe.as_slice();
        assert_eq!(read_frame(&mut reader).expect("read"), Some(message));
        assert_eq!(read_frame(&mut reader).expect("eof"), None);
    }
}
