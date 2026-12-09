//! Reads from a pool of public liteservers
//! (`docs/ton-liteserver-proofs.md`, §5.3). A [`LiteTransport`] only moves
//! raw answers; everything is verified here, in the main process, before use.
//! A server can delay or withhold an answer, but not forge one.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::ensure;
use futures_util::stream::{FuturesUnordered, StreamExt};
use tokio::time::{timeout_at, Instant};
use tonlib_core::cell::ArcCell;
use tonlib_core::TonAddress;

use super::chain::{verify_proof, BlockRef, ChainEnd, TrustStore};
use super::config::Network;
use super::proof::{
    verify_account, verify_config, verify_transactions, ProvenAccount, ProvenConfig, ProvenTx,
};
use super::tl::{self, AccountId, BlockIdExt, LiteRequest, LiteResponse, PartialBlockProof, TlError};
use super::transport::{Connection, LiteServer, TransportError, CONNECT_TIMEOUT, QUERY_TIMEOUT};
use super::{TooLarge, Unsupported};

/// Servers asked for the head at once, from different /16 and /24 networks.
/// Each head is signed by the validators; the newest proven one is taken.
pub const HEAD_SERVERS: usize = 3;
/// Largest head age, seconds: actions (purchase, install, seqno) and display.
pub const ACTION_AGE: i64 = 90;
pub const DISPLAY_AGE: i64 = 600;
/// A head this far ahead of the local clock is a clock error.
pub const CLOCK_SKEW: i64 = 300;
/// Each step of a read (the head, then the account or config; a page of
/// transactions; a send) waits for the servers this long in all: a silent
/// server costs a step once, not once per server or retry.
pub const READ_DEADLINE: Duration = Duration::from_secs(30);
/// Per-server timeout for one verified read step: a single hanging server
/// cannot burn the whole [`READ_DEADLINE`] (or hold the reader lock for 15 s).
const PER_SERVER_DISPLAY: Duration = Duration::from_secs(6);
const PER_SERVER_ACTION: Duration = Duration::from_secs(10);
/// Once at least one server answers `getMasterchainInfo` (or while waiting for
/// the chosen server's `getBlockProof`), slower servers get this long before
/// moving on or hedging to the next server.
const HEAD_GRACE: Duration = Duration::from_secs(3);
/// A declared `info.last.seqno` more than this many masterchain blocks ahead
/// of the second server yields first place to it (guards against a liar
/// claiming `u32::MAX` to stall `getBlockProof`; safely wider than
/// [`DISPLAY_AGE`] so a 5-min lagging peer cannot displace a live server).
const OUTLIER_GAP: u32 = 512;
/// Servers from the head batch whose declared `seqno` is within this lag of
/// the proven head join `head.1` for subsequent reads (fits [`WAIT_MS`]).
const HEAD_PEER_LAG: u32 = 3;
/// A poll that waits for a new block (a license, a receipt, a VIP) proves a
/// new head at most this often: a payment is seen within seconds, not within
/// the 90 s a head may be cached, and polling does not buy a head each time.
/// The launcher page and SDK channel and the game server share this pause.
pub const HEAD_REFRESH: Duration = Duration::from_secs(5);
/// `getBlockProof` calls per server and sync (each answer ends at a key block).
const MAX_PROOF_CALLS: usize = 256;
/// How long a server may wait for the head block before answering.
const WAIT_MS: u32 = 5_000;
/// Upper bounds of the in-memory caches on the current head / key block.
const MAX_ACCOUNT_CACHE: usize = 256;
const MAX_CONFIG_CACHE: usize = 16;
/// In-memory cooldown schedule for a server returning [`Fault::Unavailable`].
const COOLDOWN_STEPS: [Duration; 3] = [
    Duration::from_secs(30),
    Duration::from_secs(120),
    Duration::from_secs(300),
];

/// Moves one raw lite_api request to a server and its raw answer back.
pub trait LiteTransport: Send + Sync {
    fn query(
        &self,
        server: &LiteServer,
        request: Vec<u8>,
    ) -> impl Future<Output = Result<Vec<u8>, TransportError>> + Send;
}

/// ADNL-TCP to the servers; one idle connection is kept per server. A failed
/// query closes its connection (`lite::transport`).
#[derive(Default)]
pub struct Adnl {
    idle: Mutex<HashMap<SocketAddr, (Connection, std::time::Instant)>>,
}

const MAX_IDLE: std::time::Duration = std::time::Duration::from_secs(25);

impl Adnl {
    fn take(&self, addr: &SocketAddr) -> Option<Connection> {
        let mut idle = self.idle.lock().ok()?;
        idle.retain(|_, (_, kept_at)| kept_at.elapsed() <= MAX_IDLE);
        idle.remove(addr).map(|(conn, _)| conn)
    }

    fn keep(&self, addr: SocketAddr, conn: Connection) {
        if let Ok(mut idle) = self.idle.lock() {
            idle.retain(|_, (_, kept_at)| kept_at.elapsed() <= MAX_IDLE);
            idle.insert(addr, (conn, std::time::Instant::now()));
        }
    }
}

impl LiteTransport for Adnl {
    async fn query(
        &self,
        server: &LiteServer,
        request: Vec<u8>,
    ) -> Result<Vec<u8>, TransportError> {
        if let Some(mut conn) = self.take(&server.addr) {
            match conn.query(&request, QUERY_TIMEOUT).await {
                Ok(answer) => {
                    self.keep(server.addr, conn);
                    return Ok(answer);
                }
                // The server closed an idle session: one retry on a new one.
                // A silent server is not waited for twice.
                Err(TransportError::Io(_)) => {}
                Err(e) => return Err(e),
            }
        }
        let mut conn = Connection::connect(server, CONNECT_TIMEOUT).await?;
        let answer = conn.query(&request, QUERY_TIMEOUT).await?;
        self.keep(server.addr, conn);
        Ok(answer)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Freshness {
    /// Store pages: head not older than 10 min.
    Display,
    /// Purchase, install, license check, seqno before signing: 90 s.
    Action,
}

#[derive(Debug)]
pub enum ReadError {
    Offline,
    /// The newest proven head is older than the limit.
    Stale,
    /// The proven head is `-skew` seconds ahead of the local clock.
    Clock {
        skew: i64,
    },
    /// A server sent an answer that failed verification; it is not asked
    /// again until the launcher restarts (its address goes to the log).
    Forged,
    /// The answers are in a format this build cannot check ([`Unsupported`]):
    /// nobody is banned, the launcher needs an update.
    Unsupported,
    /// A proven state that is not what the caller expects (other code etc.).
    Failed(anyhow::Error),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // The window says what to do; the banned server goes to the log.
            ReadError::Offline | ReadError::Forged => {
                f.write_str("TON сейчас не отвечает: повторите позже")
            }
            ReadError::Stale => {
                f.write_str("данные TON устарели: повторите позже или проверьте время компьютера")
            }
            ReadError::Clock { skew } => write!(
                f,
                "часы компьютера расходятся с сетью TON на {} с: проверьте время",
                skew.abs()
            ),
            ReadError::Unsupported => f.write_str(
                "сеть TON перешла на формат, который эта версия не проверяет: обновите лаунчер",
            ),
            ReadError::Failed(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for ReadError {}

impl From<anyhow::Error> for ReadError {
    fn from(e: anyhow::Error) -> Self {
        ReadError::Failed(e)
    }
}

/// Why one server gave no usable answer.
enum Fault {
    /// `liteServer.error`, timeout or closed connection: enters in-memory
    /// cooldown (not banned).
    Unavailable,
    /// An answer over the size/cell bound this build reads ([`TooLarge`]):
    /// neither banned nor put into cooldown.
    TooLarge,
    /// A format we cannot check: the server is not banned or cooled down.
    Unsupported,
    /// Failed verification: the server is banned for this session.
    Forged,
}

impl Fault {
    fn of(e: &anyhow::Error) -> Self {
        let tl = e.downcast_ref::<TlError>();
        if e.is::<TooLarge>() {
            Fault::TooLarge
        } else if e.is::<Unsupported>() || matches!(tl, Some(TlError::UnknownConstructor(_))) {
            Fault::Unsupported
        } else {
            Fault::Forged
        }
    }
}

/// What the servers that gave no usable answer did; the error of a read
/// that got none.
#[derive(Default)]
struct Misses {
    forged: bool,
    unsupported: bool,
}

impl Misses {
    fn error(self) -> ReadError {
        match (self.unsupported, self.forged) {
            (true, _) => ReadError::Unsupported,
            (false, true) => ReadError::Forged,
            (false, false) => ReadError::Offline,
        }
    }
}

/// The verifying reader of one network: trust cache, server pool, in-memory
/// caches on the proven block/key block, cooldown for failing servers and the
/// servers caught forging, not asked again while the process runs.
pub struct TonReader<T> {
    trust: TrustStore,
    /// User-supplied servers (`state/ton-liteservers.json`), tried before the
    /// public pool; the root of trust is still always the embedded one.
    priority_servers: Vec<LiteServer>,
    servers: Vec<LiteServer>,
    banned: HashSet<SocketAddr>,
    /// Failing (`Unavailable`) servers rest until `Instant`; strikes escalate
    /// along [`COOLDOWN_STEPS`] and clear on the first verified success.
    cooldown: HashMap<SocketAddr, (Instant, u8)>,
    /// Round-robin cursor over the healthy servers of `head.1`.
    rr: usize,
    /// Proven accounts on the current `head.seqno` (cleared on head change or
    /// `forget_head`).
    accounts: Option<(u32, HashMap<AccountId, ProvenAccount>)>,
    /// Proven configuration parameters on `head.config_key_seqno()` (network
    /// configuration only changes in key blocks, and each proven block header
    /// carries `prev_key_block_seqno`).
    configs: Option<(u32, HashMap<Vec<u32>, BTreeMap<u32, ArcCell>>)>,
    transport: T,
    clock: Box<dyn Fn() -> u64 + Send + Sync>,
    /// Confirmed head of this session, the servers near it and when it was proven.
    head: Option<(BlockRef, Vec<LiteServer>, Instant)>,
}

impl<T: LiteTransport> TonReader<T> {
    /// `servers` may come from anywhere (embedded snapshot, downloaded config,
    /// the user): they only carry answers. The root of trust is always the
    /// embedded one, continued by `trust_file` (`state/ton-trust*.json`).
    pub fn new(
        network: Network,
        trust_file: impl Into<PathBuf>,
        servers: Vec<LiteServer>,
        transport: T,
    ) -> Self {
        Self {
            trust: TrustStore::open(network, trust_file),
            priority_servers: Vec::new(),
            servers,
            banned: HashSet::new(),
            cooldown: HashMap::new(),
            rr: 0,
            accounts: None,
            configs: None,
            transport,
            clock: Box::new(|| {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs())
            }),
            head: None,
        }
    }

    /// Sets user-supplied servers tried ahead of the public pool.
    pub fn with_priority_servers(mut self, servers: Vec<LiteServer>) -> Self {
        self.priority_servers = servers;
        self
    }

    /// Replaces the public server pool in a running reader without restarting
    /// (preserves `priority_servers`, `banned`, active `cooldown` and `trust`).
    pub fn set_servers(&mut self, servers: Vec<LiteServer>) {
        self.servers = servers;
        let now = Instant::now();
        self.cooldown.retain(|_, (until, _)| *until > now);
    }

    /// Unix time source; tests move the local clock.
    pub fn with_clock(mut self, clock: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    pub fn now(&self) -> u64 {
        (self.clock)()
    }

    pub fn trust(&self) -> &TrustStore {
        &self.trust
    }

    pub fn is_banned(&self, server: &SocketAddr) -> bool {
        self.banned.contains(server)
    }

    pub fn is_cooling(&self, server: &SocketAddr) -> bool {
        let now = Instant::now();
        self.cooldown
            .get(server)
            .is_some_and(|(until, _)| *until > now)
    }

    /// The newest proven masterchain block for `need`: asks up to
    /// [`HEAD_SERVERS`] servers for `getMasterchainInfo`, then proves the
    /// chain from one leader (with `HEAD_GRACE` hedge and outlier protection).
    pub async fn head(&mut self, need: Freshness) -> Result<BlockRef, ReadError> {
        let now = (self.clock)();
        if let Some((head, ..)) = &self.head {
            if fresh(head, now, need).is_ok() {
                return Ok(*head);
            }
        }
        self.refresh_head(now, need).await
    }

    async fn refresh_head(&mut self, now: u64, need: Freshness) -> Result<BlockRef, ReadError> {
        let deadline = Instant::now() + READ_DEADLINE;
        let step = per_server(need);
        let priority_addrs: HashSet<SocketAddr> =
            self.priority_servers.iter().map(|s| s.addr).collect();
        let mut queue: VecDeque<LiteServer> = self.candidates().into();
        let mut misses = Misses::default();
        let mut best_proven: Option<(ChainEnd, Vec<LiteServer>)> = None;
        let mut highest_stale_seqno: u32 = 0;

        while Instant::now() < deadline {
            let from = *self.trust.key_block();
            // Stage A: lightweight `getMasterchainInfo` from up to HEAD_SERVERS
            // diverse servers to learn the live tip without fetching 3× proofs.
            let mut infos: Vec<(LiteServer, BlockIdExt)> = Vec::new();
            let mut info_failed: Vec<(LiteServer, Fault)> = Vec::new();
            let mut info_timed_out: Vec<LiteServer> = Vec::new();
            {
                let reader: &Self = &*self;
                let mut in_flight = FuturesUnordered::new();
                let mut active: HashMap<SocketAddr, LiteServer> = HashMap::new();
                let mut info_stop = deadline;
                let push_info = |queue: &mut VecDeque<LiteServer>,
                                 active: &mut HashMap<SocketAddr, LiteServer>,
                                 in_flight: &mut FuturesUnordered<_>| {
                    if let Some(server) = queue.pop_front() {
                        active.insert(server.addr, server.clone());
                        let s = server.clone();
                        let req_deadline = deadline.min(Instant::now() + step);
                        in_flight.push(async move {
                            let res: Result<tl::MasterchainInfo, Fault> = reader
                                .ask(&s, LiteRequest::MasterchainInfo.to_bytes(), req_deadline)
                                .await;
                            (server, res)
                        });
                    }
                };
                for _ in 0..HEAD_SERVERS {
                    push_info(&mut queue, &mut active, &mut in_flight);
                }
                while infos.len() < HEAD_SERVERS && !in_flight.is_empty() {
                    let wait_until = if infos.is_empty() {
                        deadline
                    } else {
                        info_stop
                    };
                    let Ok(Some((server, answer))) = timeout_at(wait_until, in_flight.next()).await
                    else {
                        break;
                    };
                    active.remove(&server.addr);
                    match answer {
                        Ok(info) => {
                            let target = info.last;
                            if target.workchain != -1 || target.shard != from.id().shard {
                                info_failed.push((server, Fault::Forged));
                            } else if target.seqno < from.id().seqno {
                                info_failed.push((server, Fault::Unavailable));
                            } else if target.seqno > highest_stale_seqno {
                                if infos.is_empty() {
                                    info_stop = deadline.min(Instant::now() + HEAD_GRACE);
                                }
                                infos.push((server, target));
                            }
                        }
                        Err(fault) => info_failed.push((server, fault)),
                    }
                    if infos.len() + in_flight.len() < HEAD_SERVERS && Instant::now() < info_stop {
                        push_info(&mut queue, &mut active, &mut in_flight);
                    }
                }
                if !active.is_empty() {
                    if Instant::now() >= deadline || infos.is_empty() {
                        for (_, server) in active {
                            info_failed.push((server, Fault::Unavailable));
                        }
                    } else {
                        info_timed_out.extend(active.into_values());
                    }
                }
            }
            for server in info_timed_out {
                queue.push_back(server);
            }
            for (server, fault) in info_failed {
                self.miss(&server, fault, &mut misses);
            }
            if infos.is_empty() {
                break;
            }
            let plausible_max = max_plausible_seqno(&from, now);
            infos.sort_by_key(|(s, target)| {
                let implausible = plausible_max.is_some_and(|max| target.seqno > max);
                (
                    implausible,
                    std::cmp::Reverse(target.seqno),
                    !priority_addrs.contains(&s.addr),
                )
            });
            // Guard against a lying server claiming an absurdly high `seqno`
            // (e.g. `u32::MAX`) to stall `getBlockProof`: when at least two
            // servers answered, an obvious outlier moves to the tail.
            if infos.len() >= 2
                && infos[0].1.seqno > infos[1].1.seqno.saturating_add(OUTLIER_GAP)
            {
                let outlier = infos.remove(0);
                infos.push(outlier);
            }

            // Stage B: fetch `getBlockProof` from the leader only, hedging to
            // the next server after `HEAD_GRACE` (or immediately on failure).
            let mut proof_failed: Vec<(LiteServer, Fault)> = Vec::new();
            let mut bad_stage_b: HashSet<SocketAddr> = HashSet::new();
            let mut succeeded: Vec<SocketAddr> = Vec::new();
            let mut best_partial_kb: Option<BlockRef> = None;
            let mut found_fresh = false;
            let mut found_clock = false;
            let record_kb = |best: &mut Option<BlockRef>, kb: BlockRef| {
                if best.is_none_or(|b| kb.id().seqno > b.id().seqno) {
                    *best = Some(kb);
                }
            };
            {
                let reader: &Self = &*self;
                let mut known = from;
                let mut in_flight = FuturesUnordered::new();
                let mut active: HashMap<SocketAddr, (LiteServer, Instant)> = HashMap::new();
                let mut next_idx = 0usize;
                let push_proof = |infos: &[(LiteServer, BlockIdExt)],
                                  next_idx: &mut usize,
                                  known: BlockRef,
                                  min_seqno: u32,
                                  active: &mut HashMap<SocketAddr, (LiteServer, Instant)>,
                                  in_flight: &mut FuturesUnordered<_>| {
                    while *next_idx < infos.len() && infos[*next_idx].1.seqno <= min_seqno {
                        *next_idx += 1;
                    }
                    if *next_idx < infos.len() {
                        let (server, target) = infos[*next_idx].clone();
                        *next_idx += 1;
                        active.insert(server.addr, (server.clone(), Instant::now()));
                        let s = server.clone();
                        in_flight.push(async move {
                            let res = reader.proof_chain(&s, known, target, step, deadline).await;
                            (server, res)
                        });
                    }
                };
                push_proof(
                    &infos,
                    &mut next_idx,
                    known,
                    highest_stale_seqno,
                    &mut active,
                    &mut in_flight,
                );
                while !in_flight.is_empty() && Instant::now() < deadline {
                    let has_more = infos[next_idx..]
                        .iter()
                        .any(|(_, t)| t.seqno > highest_stale_seqno);
                    let wait_until = if has_more {
                        deadline.min(Instant::now() + HEAD_GRACE)
                    } else {
                        deadline
                    };
                    match timeout_at(wait_until, in_flight.next()).await {
                        Err(_) => {
                            if Instant::now() >= deadline {
                                break;
                            }
                            push_proof(
                                &infos,
                                &mut next_idx,
                                known,
                                highest_stale_seqno,
                                &mut active,
                                &mut in_flight,
                            );
                        }
                        Ok(None) => break,
                        Ok(Some((server, Ok(end)))) => {
                            active.remove(&server.addr);
                            succeeded.push(server.addr);
                            if end.key_block.id().seqno > known.id().seqno {
                                known = end.key_block;
                                record_kb(&mut best_partial_kb, known);
                            }
                            let seqno = end.last.id().seqno;
                            let newer = best_proven
                                .as_ref()
                                .is_none_or(|(b, _)| seqno > b.last.id().seqno);
                            if newer {
                                let mut peers = vec![server.clone()];
                                for (other, other_tip) in &infos {
                                    if other.addr != server.addr
                                        && !bad_stage_b.contains(&other.addr)
                                        && other_tip.seqno.abs_diff(seqno) <= HEAD_PEER_LAG
                                    {
                                        peers.push(other.clone());
                                    }
                                }
                                best_proven = Some((end, peers));
                            }
                            match fresh(&end.last, now, need) {
                                Ok(()) => {
                                    found_fresh = true;
                                    break;
                                }
                                Err(ReadError::Clock { .. }) => {
                                    found_clock = true;
                                    break;
                                }
                                Err(ReadError::Stale) => {
                                    highest_stale_seqno = highest_stale_seqno.max(seqno);
                                    push_proof(
                                        &infos,
                                        &mut next_idx,
                                        known,
                                        highest_stale_seqno,
                                        &mut active,
                                        &mut in_flight,
                                    );
                                }
                                Err(_) => break,
                            }
                        }
                        Ok(Some((server, Err((fault, partial))))) => {
                            active.remove(&server.addr);
                            bad_stage_b.insert(server.addr);
                            if let Some(p) = partial {
                                if p.key_block.id().seqno > known.id().seqno {
                                    known = p.key_block;
                                    record_kb(&mut best_partial_kb, known);
                                }
                                if best_proven
                                    .as_ref()
                                    .is_none_or(|(b, _)| p.last.id().seqno > b.last.id().seqno)
                                {
                                    best_proven = Some((p, Vec::new()));
                                }
                            }
                            proof_failed.push((server, fault));
                            push_proof(
                                &infos,
                                &mut next_idx,
                                known,
                                highest_stale_seqno,
                                &mut active,
                                &mut in_flight,
                            );
                        }
                    }
                }
                for (_, (server, started)) in active {
                    bad_stage_b.insert(server.addr);
                    if Instant::now() >= deadline || started.elapsed() >= HEAD_GRACE {
                        proof_failed.push((server, Fault::Unavailable));
                    }
                }
            }
            if let Some((_, peers)) = &mut best_proven {
                peers.retain(|s| !bad_stage_b.contains(&s.addr));
            }
            if let Some(kb) = best_partial_kb {
                self.trust.record_key_block(kb);
            }
            for addr in succeeded {
                self.record_success(&addr);
            }
            for (server, fault) in proof_failed {
                self.miss(&server, fault, &mut misses);
            }
            if found_fresh || found_clock {
                break;
            }
        }

        let Some((best, peers)) = best_proven else {
            return Err(misses.error());
        };
        let head = match self.trust.head() {
            Some(saved) if saved.id().seqno >= best.last.id().seqno => *saved,
            _ => self.trust.record(best)?,
        };
        fresh(&head, now, need)?;
        if self
            .head
            .as_ref()
            .is_none_or(|(prev, ..)| prev.id().seqno != head.id().seqno)
        {
            self.accounts = None;
        }
        let peers: Vec<LiteServer> = peers
            .into_iter()
            .filter(|s| !self.is_banned(&s.addr))
            .collect();
        self.head = Some((head, peers, Instant::now()));
        Ok(head)
    }

    /// Walks `getBlockProof(known, Some(target))` on `server` from `from` to
    /// `target`. Returns any forward progress (`partial`) on `Unavailable` so
    /// the caller can save it in `TrustStore` and continue on another server.
    async fn proof_chain(
        &self,
        server: &LiteServer,
        from: BlockRef,
        target: BlockIdExt,
        step: Duration,
        deadline: Instant,
    ) -> Result<ChainEnd, (Fault, Option<ChainEnd>)> {
        if target.seqno == from.id().seqno {
            return if target == *from.id() {
                Ok(ChainEnd {
                    key_block: from,
                    last: from,
                })
            } else {
                Err((Fault::Forged, None))
            };
        }
        let mut known = from;
        let mut reached = None;
        for _ in 0..MAX_PROOF_CALLS {
            let now = Instant::now();
            if now >= deadline {
                return Err((Fault::Unavailable, reached));
            }
            let call_deadline = deadline.min(now + step);
            let request = LiteRequest::BlockProof {
                known: *known.id(),
                target: Some(target),
            };
            let proof: PartialBlockProof =
                match self.ask(server, request.to_bytes(), call_deadline).await {
                    Ok(proof) => proof,
                    Err(fault) => return Err((fault, reached)),
                };
            let complete = proof.complete;
            let end = tokio::task::spawn_blocking(move || verify_proof(&known, &proof))
                .await
                .map_err(|_| (Fault::Unavailable, reached))?
                .map_err(|e| (Fault::of(&e), reached))?;
            if complete {
                return Ok(end);
            }
            if end.key_block.id().seqno <= known.id().seqno {
                return Err((Fault::Unavailable, Some(end)));
            }
            known = end.key_block;
            reached = Some(end);
        }
        Err((Fault::Unavailable, reached))
    }

    /// One request to one server, answered before `deadline` or not at all.
    async fn ask<R: LiteResponse>(
        &self,
        server: &LiteServer,
        request: Vec<u8>,
        deadline: Instant,
    ) -> Result<R, Fault> {
        let Ok(Ok(bytes)) = timeout_at(deadline, self.transport.query(server, request)).await
        else {
            return Err(Fault::Unavailable);
        };
        R::from_bytes(&bytes).map_err(|e| match e {
            TlError::Server { .. } => Fault::Unavailable,
            e => Fault::of(&e.into()),
        })
    }

    /// Account state at the head for `need`. Proven answers on the same
    /// `head.seqno` are immutable and served from the in-memory cache.
    pub async fn account(
        &mut self,
        address: &TonAddress,
        need: Freshness,
    ) -> Result<ProvenAccount, ReadError> {
        let account = account_id(address)?;
        let head = self.head(need).await?;
        let seqno = head.id().seqno;
        if let Some((cached_seqno, map)) = &self.accounts {
            if *cached_seqno == seqno {
                if let Some(cached) = map.get(&account) {
                    return Ok(cached.clone());
                }
            }
        }
        let request = LiteRequest::AccountState {
            block: *head.id(),
            account,
        };
        let request = tl::wait_for(seqno, WAIT_MS, &request);
        let proven = self
            .verified(request, per_server(need), |answer: &tl::AccountState| {
                verify_account(&head, address, answer)
            })
            .await?;
        let map = match &mut self.accounts {
            Some((cached_seqno, map)) if *cached_seqno == seqno => map,
            slot => {
                *slot = Some((seqno, HashMap::new()));
                &mut slot.as_mut().unwrap().1
            }
        };
        if map.len() >= MAX_ACCOUNT_CACHE {
            map.clear();
        }
        map.insert(account, proven.clone());
        Ok(proven)
    }

    /// Configuration parameters `params` of the state at the head for `need`
    /// (the prices of the purchase budgets, protocol §3.9). Network
    /// configuration changes only in key blocks, so parameter cells are cached
    /// by `head.config_key_seqno()` (proven in `BlockInfo`) while always
    /// returning the current `head` (`gen_utime`/`seqno`).
    pub async fn config(
        &mut self,
        params: &[u32],
        need: Freshness,
    ) -> Result<ProvenConfig, ReadError> {
        let head = self.head(need).await?;
        let kb_seqno = if head.config_key_seqno() != 0 {
            head.config_key_seqno()
        } else {
            head.id().seqno
        };
        let mut key = params.to_vec();
        key.sort_unstable();
        key.dedup();
        if let Some((cached_kb, map)) = &self.configs {
            if *cached_kb == kb_seqno {
                if let Some(cached) = map.get(&key) {
                    return Ok(ProvenConfig {
                        block: head,
                        params: cached.clone(),
                    });
                }
            }
        }
        let request = LiteRequest::ConfigParams {
            block: *head.id(),
            params: params.iter().map(|&n| n as i32).collect(),
        };
        let request = tl::wait_for(head.id().seqno, WAIT_MS, &request);
        let proven = self
            .verified(request, per_server(need), |answer: &tl::ConfigInfo| {
                verify_config(&head, params, answer)
            })
            .await?;
        let map = match &mut self.configs {
            Some((cached_kb, map)) if *cached_kb == kb_seqno => map,
            slot => {
                *slot = Some((kb_seqno, HashMap::new()));
                &mut slot.as_mut().unwrap().1
            }
        };
        if map.len() >= MAX_CONFIG_CACHE {
            map.clear();
        }
        map.insert(key, proven.params.clone());
        Ok(proven)
    }

    /// Up to `count` transactions of `address` from the proven point `from`
    /// (`ProvenAccount::last_tx` or `ProvenTx::prev`), newest first.
    pub async fn transactions(
        &mut self,
        address: &TonAddress,
        from: (u64, [u8; 32]),
        count: u32,
    ) -> Result<Vec<ProvenTx>, ReadError> {
        let request = LiteRequest::Transactions {
            count,
            account: account_id(address)?,
            lt: from.0,
            hash: from.1,
        };
        self.verified(request.to_bytes(), PER_SERVER_ACTION, |list: &tl::TransactionList| {
            verify_transactions(address, from, list)
        })
        .await
    }

    /// Asks servers (rotating over the healthy ones at the head first) until
    /// one answer passes `check`, within [`READ_DEADLINE`]; a server whose
    /// answer fails verification is banned, and an unavailable server rests.
    async fn verified<R: LiteResponse, V>(
        &mut self,
        request: Vec<u8>,
        per_server: Duration,
        check: impl Fn(&R) -> anyhow::Result<V>,
    ) -> Result<V, ReadError> {
        let deadline = Instant::now() + READ_DEADLINE;
        let mut misses = Misses::default();
        for server in self.order() {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let step_deadline = deadline.min(now + per_server);
            let fault = match self.ask::<R>(&server, request.clone(), step_deadline).await {
                Ok(answer) => match check(&answer) {
                    Ok(value) => {
                        self.record_success(&server.addr);
                        return Ok(value);
                    }
                    Err(e) => Fault::of(&e),
                },
                Err(fault) => fault,
            };
            self.miss(&server, fault, &mut misses);
        }
        Err(misses.error())
    }

    /// Hands a signed external message BoC to up to [`HEAD_SERVERS`] servers
    /// at once (§5.5); when none take it, runs a second wave across the next
    /// [`HEAD_SERVERS`] servers before returning. Taking it proves nothing:
    /// the caller reads the result back with proofs. A `liteServer.error`
    /// rejection (contract / seqno / duplicate) does not cool down or ban a
    /// healthy server — only transport / timeout failures cool down. Once at
    /// least one server accepts, the wave waits at most [`HEAD_GRACE`] for the
    /// remaining servers. The session head is dropped, so the next read proves
    /// a block after the send.
    pub async fn broadcast(&mut self, boc: &[u8]) -> usize {
        enum SendOutcome {
            Taken,
            Rejected,
            Transport,
        }
        let deadline = Instant::now() + READ_DEADLINE;
        let request = LiteRequest::SendMessage { body: boc.to_vec() }.to_bytes();
        let all = self.order();
        let mut taken = 0usize;
        for wave in all.chunks(HEAD_SERVERS).take(2) {
            if Instant::now() >= deadline {
                break;
            }
            let step_deadline = deadline.min(Instant::now() + PER_SERVER_ACTION);
            let mut transport_failed: Vec<LiteServer> = Vec::new();
            let mut succeeded: Vec<SocketAddr> = Vec::new();
            {
                let reader: &Self = &*self;
                let mut in_flight = FuturesUnordered::new();
                for s in wave {
                    let s = s.clone();
                    let req = request.clone();
                    in_flight.push(async move {
                        let outcome = match timeout_at(
                            step_deadline,
                            reader.transport.query(&s, req),
                        )
                        .await
                        {
                            Ok(Ok(bytes)) => match tl::SendMsgStatus::from_bytes(&bytes) {
                                Ok(_) => SendOutcome::Taken,
                                Err(TlError::Server { .. }) => SendOutcome::Rejected,
                                Err(_) => SendOutcome::Transport,
                            },
                            _ => SendOutcome::Transport,
                        };
                        (s, outcome)
                    });
                }
                let mut stop = step_deadline;
                while !in_flight.is_empty() {
                    let Ok(Some((server, outcome))) = timeout_at(stop, in_flight.next()).await
                    else {
                        break;
                    };
                    match outcome {
                        SendOutcome::Taken => {
                            if taken == 0 {
                                stop = step_deadline.min(Instant::now() + HEAD_GRACE);
                            }
                            taken += 1;
                            succeeded.push(server.addr);
                        }
                        SendOutcome::Rejected => {}
                        SendOutcome::Transport => transport_failed.push(server),
                    }
                }
            }
            for addr in succeeded {
                self.record_success(&addr);
            }
            let mut misses = Misses::default();
            for server in transport_failed {
                self.miss(&server, Fault::Unavailable, &mut misses);
            }
            if taken > 0 {
                break;
            }
        }
        self.forget_head();
        taken
    }

    /// The next read proves a new head (after a send, while waiting for it).
    pub fn forget_head(&mut self) {
        self.head = None;
        self.accounts = None;
    }

    /// [`Self::forget_head`] when the head was proven `age` ago or earlier:
    /// a poll that waits for a new block proves a new head at most this often.
    pub fn forget_head_older_than(&mut self, age: Duration) {
        if self.head.as_ref().is_none_or(|h| h.2.elapsed() >= age) {
            self.head = None;
            self.accounts = None;
        }
    }

    /// Healthy user priority servers first (round-robin), then healthy public
    /// servers at the head (round-robin), then the other ready candidates,
    /// then cooling servers; none banned.
    fn order(&mut self) -> Vec<LiteServer> {
        let now = Instant::now();
        let is_ready = |addr: &SocketAddr| {
            !self.is_banned(addr)
                && self
                    .cooldown
                    .get(addr)
                    .is_none_or(|(until, _)| *until <= now)
        };
        let priority_addrs: HashSet<SocketAddr> =
            self.priority_servers.iter().map(|s| s.addr).collect();

        let mut priority_ready: Vec<LiteServer> = self
            .priority_servers
            .iter()
            .filter(|s| is_ready(&s.addr))
            .cloned()
            .collect();
        if priority_ready.len() > 1 {
            let shift = self.rr % priority_ready.len();
            priority_ready.rotate_left(shift);
        }

        let mut public_head_ready: Vec<LiteServer> = self
            .head
            .iter()
            .flat_map(|h| h.1.iter())
            .filter(|s| !priority_addrs.contains(&s.addr) && is_ready(&s.addr))
            .cloned()
            .collect();
        if public_head_ready.len() > 1 {
            let shift = self.rr % public_head_ready.len();
            public_head_ready.rotate_left(shift);
        }
        if priority_ready.len() > 1 || public_head_ready.len() > 1 {
            self.rr = self.rr.wrapping_add(1);
        }

        let mut order = priority_ready;
        order.extend(public_head_ready);
        order.extend(self.candidates());
        let mut seen = HashSet::new();
        order.retain(|s| seen.insert(s.addr) && !self.is_banned(&s.addr));
        order
    }

    fn record_success(&mut self, addr: &SocketAddr) {
        self.cooldown.remove(addr);
    }

    /// Records why `server` gave no usable answer; a forger is banned, and an
    /// unavailable server rests briefly in memory.
    fn miss(&mut self, server: &LiteServer, fault: Fault, misses: &mut Misses) {
        match fault {
            Fault::Forged => {
                eprintln!("liteserver {}: answer failed verification", server.addr);
                self.banned.insert(server.addr);
                self.cooldown.remove(&server.addr);
                misses.forged = true;
            }
            Fault::Unsupported => misses.unsupported = true,
            Fault::TooLarge => {}
            Fault::Unavailable => {
                let strikes = self
                    .cooldown
                    .get(&server.addr)
                    .map_or(0, |(_, s)| *s)
                    .saturating_add(1);
                let idx = (strikes as usize).saturating_sub(1).min(COOLDOWN_STEPS.len() - 1);
                self.cooldown
                    .insert(server.addr, (Instant::now() + COOLDOWN_STEPS[idx], strikes));
            }
        }
    }

    /// Servers not banned: user priority servers first, then public servers
    /// shuffled with `/16` then `/24` diversity; cooling servers last (ordered
    /// by earliest recovery so a fully cooling pool still retries).
    fn candidates(&self) -> Vec<LiteServer> {
        let now = Instant::now();
        let mut seen = HashSet::new();
        let mut ready_priority = Vec::new();
        let mut ready_public = Vec::new();
        let mut cooling: Vec<(Instant, LiteServer)> = Vec::new();

        for (is_priority, list) in [(true, &self.priority_servers), (false, &self.servers)] {
            for s in list {
                if self.is_banned(&s.addr) || !seen.insert(s.addr) {
                    continue;
                }
                if let Some((until, _)) = self.cooldown.get(&s.addr).filter(|(u, _)| *u > now) {
                    cooling.push((*until, s.clone()));
                } else if is_priority {
                    ready_priority.push(s.clone());
                } else {
                    ready_public.push(s.clone());
                }
            }
        }

        shuffle(&mut ready_priority);
        shuffle(&mut ready_public);

        // Spread public servers across /16 prefixes first, then /24, then the rest.
        let mut seen16 = HashSet::new();
        let (tier16, rest): (Vec<_>, Vec<_>) = ready_public
            .into_iter()
            .partition(|s| seen16.insert(prefix16(&s.addr)));
        let mut seen24: HashSet<Vec<u8>> = tier16.iter().map(|s| prefix24(&s.addr)).collect();
        let (tier24, tail): (Vec<_>, Vec<_>) = rest
            .into_iter()
            .partition(|s| seen24.insert(prefix24(&s.addr)));

        cooling.sort_by_key(|(until, _)| *until);

        let mut out = ready_priority;
        out.extend(tier16);
        out.extend(tier24);
        out.extend(tail);
        out.extend(cooling.into_iter().map(|(_, s)| s));
        out
    }
}

fn shuffle<T>(list: &mut [T]) {
    for i in (1..list.len()).rev() {
        let mut b = [0u8; 4];
        getrandom::getrandom(&mut b).expect("OS randomness");
        list.swap(i, u32::from_le_bytes(b) as usize % (i + 1));
    }
}

fn prefix16(addr: &SocketAddr) -> Vec<u8> {
    match addr.ip() {
        IpAddr::V4(ip) => ip.octets()[..2].to_vec(),
        IpAddr::V6(ip) => ip.octets()[..4].to_vec(),
    }
}

fn prefix24(addr: &SocketAddr) -> Vec<u8> {
    match addr.ip() {
        IpAddr::V4(ip) => ip.octets()[..3].to_vec(),
        IpAddr::V6(ip) => ip.octets()[..6].to_vec(),
    }
}

/// Only accounts of chain 0 are read: another address is the caller's
/// error, refused before any server is asked (never a server's forgery).
fn account_id(address: &TonAddress) -> anyhow::Result<AccountId> {
    ensure!(address.workchain == 0, "читаются только аккаунты цепи 0");
    Ok(AccountId {
        workchain: address.workchain,
        id: address.hash_part.as_slice().try_into()?,
    })
}

/// §5.3: a head from the future is a clock error; a head older than the limit
/// is stale (all servers behind and a slow clock look the same: both block
/// actions).
fn fresh(head: &BlockRef, now: u64, need: Freshness) -> Result<(), ReadError> {
    let limit = match need {
        Freshness::Display => DISPLAY_AGE,
        Freshness::Action => ACTION_AGE,
    };
    let age = now as i64 - i64::from(head.gen_utime());
    if age < -CLOCK_SKEW {
        Err(ReadError::Clock { skew: age })
    } else if age > limit {
        Err(ReadError::Stale)
    } else {
        Ok(())
    }
}

fn per_server(need: Freshness) -> Duration {
    match need {
        Freshness::Display => PER_SERVER_DISPLAY,
        Freshness::Action => PER_SERVER_ACTION,
    }
}

/// Conservative upper bound on a plausible masterchain `seqno` at `now` given
/// a proven `base` block (`gen_utime > 0`). Catches lying servers advertising
/// absurd seqnos (e.g. `u32::MAX`) even when multiple liars answer together.
fn max_plausible_seqno(base: &BlockRef, now: u64) -> Option<u32> {
    let gen = u64::from(base.gen_utime());
    if gen == 0 {
        return None;
    }
    let span = now.saturating_sub(gen).saturating_add(CLOCK_SKEW as u64);
    let delta = span
        .saturating_mul(2)
        .saturating_add(1024)
        .min(u64::from(u32::MAX));
    Some(base.id().seqno.saturating_add(delta as u32))
}

/// Servers of the embedded snapshot plus up to 64 new ones of a downloaded or
/// user config (`config::liteservers`); when a fresh entry shares an address
/// with an embedded one, its ed25519 key is updated in place. The list never
/// changes the root of trust.
pub fn merge_servers(embedded: Vec<LiteServer>, extra: Vec<LiteServer>) -> Vec<LiteServer> {
    let mut all = embedded;
    let mut added = 0usize;
    for s in extra {
        if let Some(existing) = all.iter_mut().find(|e| e.addr == s.addr) {
            existing.key = s.key;
        } else if added < 64 {
            all.push(s);
            added += 1;
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{bail, Context};

    #[test]
    fn unsupported_formats_survive_context_and_others_are_forgeries() {
        let link = |e: anyhow::Error| Err::<(), _>(e).context("link #3").unwrap_err();
        let new_format = || -> anyhow::Result<()> { bail!(Unsupported("ValidatorDescr".into())) };
        let new_tl = || -> anyhow::Result<()> { Err(TlError::UnknownConstructor(1))? };
        for e in [new_format().unwrap_err(), new_tl().unwrap_err()] {
            assert!(matches!(Fault::of(&link(e)), Fault::Unsupported));
        }
        let bad = anyhow::anyhow!("signed weight is not above 2/3");
        assert!(matches!(Fault::of(&link(bad)), Fault::Forged));
        // An answer over the cell bound is no forgery and triggers no cooldown.
        let large = || -> anyhow::Result<()> { bail!(TooLarge) };
        assert!(matches!(
            Fault::of(&link(large().unwrap_err())),
            Fault::TooLarge
        ));
        assert!(matches!(
            Fault::of(&TlError::Truncated.into()),
            Fault::Forged
        ));
    }

    #[test]
    fn merge_servers_updates_keys_and_counts_new_after_dedup() {
        let mk = |a: u8, b: u8, k: u8| LiteServer {
            addr: SocketAddr::from(([a, b, 1, 1], 4000)),
            key: [k; 32],
        };
        let embedded = vec![mk(1, 1, 1), mk(1, 2, 2)];
        // Extra refreshes key of (1,1) and adds 70 brand new servers:
        // merged must keep updated key for (1,1), original (1,2), plus 64 new = 66 total.
        let mut extra = vec![mk(1, 1, 99)];
        for i in 0..70u8 {
            extra.push(mk(2, i, 7));
        }
        let merged = merge_servers(embedded, extra);
        assert_eq!(merged.len(), 66);
        assert_eq!(merged[0].key, [99; 32], "key rotation updated in place");
        assert_eq!(merged[1].key, [2; 32], "untouched embedded server preserved");
    }

    #[test]
    fn candidates_spread_across_slash16_then_slash24() {
        // 3 servers in 10.1.x.x (two in /24 10.1.1.x, one in 10.1.2.x) + 1 in 20.1.1.1:
        // first two candidates must be from different /16 networks, third from the
        // remaining /24, fourth the duplicate /24.
        let servers = vec![
            LiteServer { addr: "10.1.1.1:4000".parse().unwrap(), key: [0; 32] },
            LiteServer { addr: "10.1.1.2:4000".parse().unwrap(), key: [0; 32] },
            LiteServer { addr: "10.1.2.1:4000".parse().unwrap(), key: [0; 32] },
            LiteServer { addr: "20.1.1.1:4000".parse().unwrap(), key: [0; 32] },
        ];
        let dir = std::env::temp_dir().join("dodged-ton-candidates-diversity");
        let r = TonReader::new(Network::Testnet, dir, servers, Adnl::default());
        for _ in 0..20 {
            let c = r.candidates();
            assert_eq!(c.len(), 4);
            assert_ne!(prefix16(&c[0].addr), prefix16(&c[1].addr), "top 2 span /16");
            let first_three_24: HashSet<_> = c[..3].iter().map(|s| prefix24(&s.addr)).collect();
            assert_eq!(first_three_24.len(), 3, "top 3 span distinct /24");
        }
    }
}
