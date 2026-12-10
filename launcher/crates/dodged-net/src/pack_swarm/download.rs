//! Цикл загрузки одного объекта: подключение кандидатов и подписка Observe,
//! раздача кусков пирам в пределах окна, endgame, остановка без прогресса,
//! замена пира, который даёт слишком мало, ожидание занятого.
//! Каждую группу проверяет декодер bao до записи; запрос к пиру — `fetch_piece`.

use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    hash::RandomState,
    pin::Pin,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};

use anyhow::{ensure, Context, Result};
use futures_lite::{Stream, StreamExt};
use iroh::{endpoint::Connection, Endpoint, EndpointAddr, EndpointId};
use iroh_blobs::{
    api::{blobs::Bitfield, remote::GetProgressItem},
    get::{fsm::DecodeError, GetError},
    protocol::{ChunkRanges, ChunkRangesExt, GetRequest, ObserveRequest, ERR_LIMIT},
    Hash,
};
use tokio::{
    sync::{Notify, Semaphore},
    task::{AbortHandle, JoinSet},
    time::{sleep, timeout, Duration},
};

use crate::{
    connect, direct_ip,
    pack_swarm::{PeerBudget, PeerPermit, DEFAULT_PIECE_SIZE, MAX_PEER_WINDOW},
    wire::direct_rtt,
    ByteRange, ObjectId, PackBlobStore, ServeController,
};

use super::health::PeerPenalty;
use super::pieces::{
    availability, available_groups, endgame_extra_copies, missing, observed, rarest_first,
};
use super::{
    AllProvidersFailed, ConnectionPool, NoProgress, PackSwarmDownloader, PackSwarmProgress,
    PackSwarmReport, PackVerifiedPiece, ACTIVE_CANDIDATES, MAX_OPEN_CANDIDATES, MIN_PROVIDER_RATE,
};

/// A request without progress for this long is reassigned (§8).
pub(super) const PIECE_TIMEOUT: Duration = Duration::from_secs(15);
/// Pieces assigned in random order before rarest-first starts (§8).
const RANDOM_FIRST_PIECES: usize = 4;
/// Rarest-first order is recomputed from Observe at most this often.
const REORDER_INTERVAL: Duration = Duration::from_secs(1);
/// Swarm connections of the node (§8).
const MAX_SWARM_CONNECTIONS: usize = 40;

/// A provider that refused a request for its slots with none of ours in
/// flight is asked again after this pause, doubled on every refusal in a
/// row up to [`SLOT_RETRY_MAX`]. Kept local to this download so sibling
/// downloads sharing `PeerHealth` are never stalled by one busy slot.
const SLOT_RETRY_AFTER: Duration = Duration::from_millis(500);
const SLOT_RETRY_MAX: Duration = Duration::from_secs(8);
/// Short local retry delay for a sole provider after a non-corruption fault so
/// transient hiccups do not stall a single-source download for 5 minutes.
const SOLE_PEER_RETRY: Duration = Duration::from_secs(5);
/// Observe updates of one provider wake the scheduler at most this often.
const OBSERVE_WAKE: Duration = Duration::from_secs(1);
/// Per-second Observe delta budget of one provider (DoS guard): an honest
/// partial seeder adds at most 2 boundaries per 1 MiB batch, so 64 updates
/// and 65,536 boundaries per second leave huge headroom while stopping
/// CPU/lock spam from alternating huge diffs.
const MAX_OBSERVE_UPDATES_PER_SEC: u32 = 64;
const MAX_OBSERVE_BOUNDARIES_PER_SEC: usize = 65_536;

/// Verified payload bytes the requests to each provider read in a download.
type Received = Arc<Vec<AtomicU64>>;

/// `pause` now; the next one is twice as long, up to `max`.
fn grow(pause: &mut Duration, max: Duration) -> Duration {
    let now = *pause;
    *pause = (now * 2).min(max);
    now
}

type ObserveStream = Pin<Box<dyn Stream<Item = std::io::Result<Bitfield>> + Send>>;

/// Why one piece request failed.
struct Fault {
    /// The data failed bao verification: the provider is banned.
    corrupt: bool,
    /// The provider refused the request for its slot limit (`ERR_LIMIT`).
    busy: bool,
    /// The underlying QUIC connection closed (shared drop across siblings).
    connection_closed: bool,
    error: anyhow::Error,
}

impl Fault {
    fn request(error: anyhow::Error) -> Self {
        Self {
            corrupt: false,
            busy: false,
            connection_closed: false,
            error,
        }
    }
}

/// What the task of one provider reports to the download loop.
pub(super) enum PeerEvent {
    /// A connection with the provider's first bitfield; `empty` when it has
    /// no group of the object yet.
    Connected { conn: CloseOnDrop, empty: bool },
    /// No connection or no first bitfield in time.
    Unreachable(anyhow::Error),
    /// Connected, but the provider has nothing of this object: its
    /// subscription ended over a live connection without a group. Not a
    /// fault of the provider; this download does not come back to it.
    Absent,
    /// The provider refused the subscription for its limits (`ERR_LIMIT`):
    /// it is busy, not absent, and is asked again after a pause.
    Busy,
    /// Its Observe ranges are no bitfield of the object: banned like a
    /// provider of bad data.
    Invalid,
    /// The connection ended; a new one subscribes to Observe again.
    Disconnected { conn_id: u64 },
}

/// A provider connection of a download. When unpooled, closed when its task
/// ends or is aborted so standalone downloads leave no connection open. When
/// pooled, the shared connection stays warm for sibling and subsequent packs.
pub(super) struct CloseOnDrop {
    pub(super) conn: Connection,
    pooled: bool,
}

impl CloseOnDrop {
    fn unpooled(conn: Connection) -> Self {
        Self {
            conn,
            pooled: false,
        }
    }

    fn pooled(conn: Connection) -> Self {
        Self { conn, pooled: true }
    }
}

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        if !self.pooled {
            self.conn.close(0u32.into(), b"download ended");
        }
    }
}

/// Peer, lead piece, connection generation at spawn, connection id, budget epoch, result.
type PieceResult = (usize, u64, u64, u64, u64, Result<(), Fault>);

/// Cancels every in-flight piece copy belonging to `peer` and requeues any
/// piece that has no surviving copy on another peer.
fn abort_peer_copies(
    peer: usize,
    copies: &mut HashMap<u64, PieceRequests>,
    inflight: &mut [usize],
    queue: &mut VecDeque<u64>,
    in_queue: &mut [bool],
    queued_live: &mut usize,
) {
    let mut freed = Vec::new();
    for (&lead, active) in copies.iter_mut() {
        let mut kept = Vec::with_capacity(active.copies.len());
        for (owner, handle, permit) in active.copies.drain(..) {
            if owner == peer {
                handle.abort();
                drop(permit);
                inflight[peer] = inflight[peer].saturating_sub(1);
            } else {
                kept.push((owner, handle, permit));
            }
        }
        active.copies = kept;
        if active.copies.is_empty() {
            freed.push(lead);
        }
    }
    for lead in freed {
        if let Some(abandoned) = copies.remove(&lead) {
            for piece in abandoned.pieces.into_iter().rev() {
                if !in_queue[piece as usize] {
                    in_queue[piece as usize] = true;
                    *queued_live += 1;
                    queue.push_front(piece);
                }
            }
        }
    }
}

/// One coalesced piece (or contiguous run of pieces). Endgame copies request
/// this exact subset, so their winner is credited once and the remainder can be
/// assigned to another partial provider without duplicating completed work.
struct PieceRequests {
    pieces: Vec<u64>,
    wanted: Vec<ByteRange>,
    copies: Vec<(usize, AbortHandle, Option<PeerPermit>)>,
}

/// Swarm connections of the node over all its downloads (§8).
static CONNECTIONS: Semaphore = Semaphore::const_new(MAX_SWARM_CONNECTIONS);

impl PackSwarmDownloader {
    fn piece_range(&self, piece: u64, size: u64) -> ByteRange {
        let start = piece * self.piece_size;
        ByteRange {
            start,
            end: (start + self.piece_size).min(size),
        }
    }

    /// The end of a stalled download; `providers` sent verified pieces. Only
    /// the candidates it asked (`asked`) that were not `busy` are silent.
    fn no_progress(
        &self,
        providers: &BTreeSet<EndpointId>,
        progressed: bool,
        asked: &[bool],
        busy: &[bool],
    ) -> anyhow::Error {
        let silent = (0..self.peers.len()).filter(|peer| asked[*peer] && !busy[*peer]);
        let silent = silent.map(|peer| self.peers[peer].id);
        anyhow::Error::new(NoProgress {
            silent: silent.filter(|id| !providers.contains(id)).collect(),
            busy: busy.contains(&true),
            progressed,
            after: self.no_progress_after,
        })
    }

    pub async fn download(&self, object: ObjectId, size: u64) -> Result<PackSwarmReport> {
        ensure!(size > 0, "cannot download an empty object");
        // Resume from the in-memory map: no full validate on the async path.
        let store = self.store.clone();
        // `create` also preallocates the file before any piece is taken.
        // `size` may be a publisher's word, and so may the size of a download
        // of this object that runs already. While neither has a verified
        // group the later request wins: `create` registers the object anew
        // and the earlier download ends with "local object was removed", to
        // be asked again. From the first verified group the size is proven:
        // a request with another one fails here, and nothing it could send
        // stops the download. No download waits for another.
        let verified = tokio::task::spawn_blocking(move || {
            store.create(object, size)?;
            store.verified_ranges(object)
        })
        .await
        .context("pack store task panicked")??;
        let resumed_bytes = verified.iter().map(|range| range.len()).sum::<u64>();
        let mut local = self.store.subscribe(object)?;
        ensure!(
            local.borrow().status.size == size,
            "local object was registered anew with another size"
        );
        let credited = self.credit.lock().expect("credit lock").len();

        let piece_count = size.div_ceil(self.piece_size);
        let mut report = PackSwarmReport {
            object,
            size,
            piece_count,
            bytes: size,
            downloaded_bytes: 0,
            providers_used: 0,
            pieces: Vec::new(),
        };
        let mut queue = (0..piece_count)
            .filter(|piece| !missing(&verified, self.piece_range(*piece, size)).is_empty())
            .collect::<VecDeque<_>>();
        if queue.is_empty() {
            return Ok(report);
        }
        let mut in_queue = vec![false; piece_count as usize];
        for &piece in &queue {
            in_queue[piece as usize] = true;
        }
        let mut queued_live = queue.len();
        ensure!(
            !self.peers.is_empty(),
            "at least one direct peer is required"
        );
        // Until the first pieces are assigned the order is random (§8).
        let random = RandomState::new();
        rarest_first(
            queue.make_contiguous(),
            &vec![0; piece_count as usize],
            &random,
        );

        // Every peer: one task owns its connection and the Observe
        // subscription on it; the Get requests share the connection. The
        // download starts with the first peer that answers.
        let hash = Hash::from_bytes(object.0);
        let blobs = PackBlobStore::new(self.store.clone());
        let budget = self
            .budget
            .clone()
            .unwrap_or_else(|| Arc::new(PeerBudget::default()));
        let budget_notify = budget.notifier();
        let max_window = if self.explicit_window {
            self.window
        } else {
            MAX_PEER_WINDOW
        };
        let have = Arc::new(Mutex::new(vec![ChunkRanges::empty(); self.peers.len()]));
        let changed = Arc::new(Notify::new());
        let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel();
        let open = |index: usize, watch_gen: u64, delay: Duration| {
            let (endpoint, addr, blobs, pool) = (
                self.endpoint.clone(),
                self.peers[index].addr.clone(),
                blobs.clone(),
                self.pool.clone(),
            );
            let peer_id = addr.id;
            let (have, changed, events) = (have.clone(), changed.clone(), events_tx.clone());
            async move {
                sleep(delay).await;
                let Ok(_connection_slot) = CONNECTIONS.acquire().await else {
                    return;
                };
                let tell = |event| {
                    let _ = events.send((index, watch_gen, event));
                    changed.notify_one();
                };
                let (connection, first, mut observe) =
                    match open_peer_pooled(&endpoint, addr, &blobs, hash, pool.as_deref()).await {
                        Ok(open) => open,
                        Err(event) => return tell(event),
                    };
                let watch_conn = connection.conn.clone();
                let Some(first) = observed(&ChunkRanges::empty(), &first.ranges, size) else {
                    if let Some(pool) = &pool {
                        pool.evict(peer_id, &watch_conn);
                    }
                    watch_conn.close(0u32.into(), b"invalid observe bitfield");
                    return tell(PeerEvent::Invalid);
                };
                let empty = first.is_empty();
                let full = first.is_superset(&ChunkRanges::bytes(0..size));
                have.lock().expect("availability lock")[index] = first;
                if full {
                    // Complete objects are immutable: drop Observe immediately
                    // to free the server's observer slot and QUIC stream, then
                    // monitor the connection's closed future until eviction.
                    drop(observe);
                    tell(PeerEvent::Connected {
                        conn: connection,
                        empty: false,
                    });
                    let conn_id = watch_conn.stable_id() as u64;
                    watch_conn.closed().await;
                    if let Some(pool) = &pool {
                        pool.evict(peer_id, &watch_conn);
                    }
                    have.lock().expect("availability lock")[index] = ChunkRanges::empty();
                    tell(PeerEvent::Disconnected { conn_id });
                    return;
                }
                tell(PeerEvent::Connected {
                    conn: connection,
                    empty,
                });
                // Each later item is the difference to the previous bitfield.
                // Items are applied as they come; the scheduler is woken for
                // them at most once per `OBSERVE_WAKE`.
                let (mut woke, mut news, mut invalid) = (tokio::time::Instant::now(), false, false);
                let (mut obs_sec, mut obs_updates, mut obs_boundaries) =
                    (tokio::time::Instant::now(), 0u32, 0usize);
                loop {
                    tokio::select! {
                        item = observe.next() => {
                            let Some(Ok(diff)) = item else {
                                break;
                            };
                            let now = tokio::time::Instant::now();
                            if now.saturating_duration_since(obs_sec) >= Duration::from_secs(1) {
                                (obs_sec, obs_updates, obs_boundaries) = (now, 0, 0);
                            }
                            obs_updates = obs_updates.saturating_add(1);
                            obs_boundaries =
                                obs_boundaries.saturating_add(diff.ranges.boundaries().len());
                            if obs_updates > MAX_OBSERVE_UPDATES_PER_SEC
                                || obs_boundaries > MAX_OBSERVE_BOUNDARIES_PER_SEC
                            {
                                invalid = true;
                                break;
                            }
                            let mut have = have.lock().expect("availability lock");
                            match observed(&have[index], &diff.ranges, size) {
                                Some(next) => have[index] = next,
                                None => {
                                    invalid = true;
                                    break;
                                }
                            }
                            news = true;
                        }
                        _ = tokio::time::sleep_until(woke + OBSERVE_WAKE), if news => {
                            changed.notify_one();
                            (woke, news) = (tokio::time::Instant::now(), false);
                        }
                    }
                }
                let absent = {
                    let mut have = have.lock().expect("availability lock");
                    let absent = watch_conn.close_reason().is_none() && have[index].is_empty();
                    have[index] = ChunkRanges::empty();
                    absent
                };
                if let Some(pool) = &pool {
                    if invalid {
                        pool.evict(peer_id, &watch_conn);
                        watch_conn.close(0u32.into(), b"invalid availability stream");
                    } else if watch_conn.close_reason().is_some() {
                        pool.evict(peer_id, &watch_conn);
                    }
                } else {
                    watch_conn.close(0u32.into(), b"availability stream ended");
                }
                tell(match (invalid, absent) {
                    (true, _) => PeerEvent::Invalid,
                    (false, true) => PeerEvent::Absent,
                    (false, false) => PeerEvent::Disconnected {
                        conn_id: watch_conn.stable_id() as u64,
                    },
                });
            }
        };
        let mut watchers = JoinSet::new();
        let mut watcher_handles = vec![None::<AbortHandle>; self.peers.len()];
        let mut watcher_gen = vec![0u64; self.peers.len()];
        let spawn_watcher = |peer: usize,
                             delay: Duration,
                             watchers: &mut JoinSet<()>,
                             watcher_handles: &mut [Option<AbortHandle>],
                             watcher_gen: &mut [u64]| {
            if let Some(handle) = watcher_handles[peer].take() {
                handle.abort();
            }
            watcher_gen[peer] = watcher_gen[peer].wrapping_add(1);
            let gen = watcher_gen[peer];
            watcher_handles[peer] = Some(watchers.spawn(open(peer, gen, delay)));
        };
        // The first candidates; each one that drops out lets the next in.
        let mut next = ACTIVE_CANDIDATES.min(self.peers.len());
        let mut asked = (0..self.peers.len())
            .map(|index| index < next)
            .collect::<Vec<_>>();
        for index in 0..next {
            spawn_watcher(
                index,
                Duration::ZERO,
                &mut watchers,
                &mut watcher_handles,
                &mut watcher_gen,
            );
        }

        let mut connections: Vec<Option<CloseOnDrop>> =
            (0..self.peers.len()).map(|_| None).collect();
        let mut jobs = JoinSet::<PieceResult>::new();
        let mut copies = HashMap::<u64, PieceRequests>::new();
        let mut inflight = vec![0usize; self.peers.len()];
        // Bumped when a connection breaks, so the sibling requests that fail
        // with it are not counted as further faults.
        let mut generation = vec![0u64; self.peers.len()];
        let counters = (0..self.peers.len()).map(|_| AtomicU64::new(0));
        let received: Received = Arc::new(counters.collect());
        let mut mark = vec![None::<(Instant, u64)>; self.peers.len()];
        let mut back_after = vec![self.idle_after; self.peers.len()];
        let mut observe_retry = vec![SLOT_RETRY_AFTER; self.peers.len()];
        let mut busy_until = vec![None::<Instant>; self.peers.len()];
        let mut busy = vec![false; self.peers.len()];
        let mut out = vec![false; self.peers.len()];
        let mut waits = vec![false; self.peers.len()];
        let mut counts = vec![0usize; piece_count as usize];
        let floor = MIN_PROVIDER_RATE * self.idle_after.as_secs().max(1);
        let mut providers = BTreeSet::new();
        let mut last_error = None;
        let (mut assigned, mut reordered) = (0usize, None::<Instant>);
        // When the verified bytes last grew: without growth for
        // `no_progress_after` the download stops, whatever its providers do.
        let (mut progress_bytes, mut progress_at) = (resumed_bytes, Instant::now());
        while queued_live > 0 || !copies.is_empty() {
            // A failed/cancelled Get can still leave bao-verified groups in
            // the shared store. The published snapshot, not successful jobs
            // alone, determines what remains to request.
            let snapshot = local.borrow_and_update().clone();
            let verified = &snapshot.ranges;
            if snapshot.status.verified_bytes > progress_bytes {
                (progress_bytes, progress_at) = (snapshot.status.verified_bytes, Instant::now());
            }
            if snapshot.status.state == crate::ObjectState::Complete {
                queue.clear();
                in_queue.fill(false);
                queued_live = 0;
            } else {
                // Failed subsets are requeued at the front. Do not rescan
                // every pending piece on each group written to the store.
                while let Some(&piece) = queue.front() {
                    if !in_queue[piece as usize] {
                        queue.pop_front();
                    } else if missing(verified, self.piece_range(piece, size)).is_empty() {
                        queue.pop_front();
                        in_queue[piece as usize] = false;
                        queued_live -= 1;
                    } else {
                        break;
                    }
                }
            }
            if queued_live == 0 && copies.is_empty() {
                break;
            }
            let progressed = progress_bytes > resumed_bytes;
            // Our own download limit, not the providers, sets the pace then.
            let limited = match &self.receive_limit {
                Some(limit) => limit.is_limited().await,
                None => false,
            };
            // Register before `budget.try_acquire` so a concurrent
            // `PeerPermit::drop` (`notify_waiters`) cannot slip between
            // checking budget and entering `select!`.
            let budget_ready = budget_notify.notified();
            tokio::pin!(budget_ready);
            budget_ready.as_mut().enable();
            // The session's provider health is locked only between awaits.
            let (all_gave_up, wake) = {
                let mut health = self.health.lock();
                let now = Instant::now();
                while let Ok((peer, event_gen, event)) = events_rx.try_recv() {
                    if event_gen != watcher_gen[peer] {
                        continue; // stale event from an already-replaced watcher
                    }
                    let peer_id = self.peers[peer].id;
                    let counts = matches!(event, PeerEvent::Connected { empty: false, .. });
                    out[peer] = matches!(event, PeerEvent::Absent | PeerEvent::Invalid);
                    (connections[peer], mark[peer]) = (None, None);
                    // The delay before a reconnect, when there is one.
                    let reconnect = match event {
                        PeerEvent::Connected { conn, .. } => {
                            connections[peer] = Some(conn);
                            observe_retry[peer] = SLOT_RETRY_AFTER;
                            mark[peer] = Some((now, received[peer].load(Ordering::Relaxed)));
                            None
                        }
                        PeerEvent::Unreachable(error) => {
                            last_error =
                                Some(error.context(format!("provider {}", peer_id.fmt_short())));
                            Some(match health.penalty(peer_id) {
                                PeerPenalty::Eligible => {
                                    health.note_unreachable(peer_id, &self.reconnect_after)
                                }
                                PeerPenalty::Deferred(delay) | PeerPenalty::Banned(delay) => delay,
                            })
                        }
                        // Health is for faults: a provider without this
                        // object stays eligible for the others it has.
                        PeerEvent::Absent => None,
                        PeerEvent::Invalid => {
                            health.note_corruption(peer_id);
                            None
                        }
                        PeerEvent::Busy => {
                            busy[peer] = true;
                            Some(grow(&mut observe_retry[peer], SLOT_RETRY_MAX))
                        }
                        // One that lost its place comes back after its pause;
                        // sibling downloads sharing a pooled connection count
                        // the broken connection once, and in-flight pieces on
                        // the broken connection move immediately without
                        // cancelling the reconnect watcher.
                        PeerEvent::Disconnected { conn_id } => {
                            generation[peer] += 1;
                            abort_peer_copies(
                                peer,
                                &mut copies,
                                &mut inflight,
                                &mut queue,
                                &mut in_queue,
                                &mut queued_live,
                            );
                            Some(health.note_connection_lost(
                                peer_id,
                                conn_id,
                                &self.reconnect_after,
                            ))
                        }
                    };
                    // A peer without data, or one that failed, does not
                    // count: the next candidate is asked (policy §5) while
                    // fewer than `MAX_OPEN_CANDIDATES` are connected.
                    let connected = connections.iter().flatten().count();
                    if !counts && next < self.peers.len() && connected < MAX_OPEN_CANDIDATES {
                        asked[next] = true;
                        spawn_watcher(
                            next,
                            Duration::ZERO,
                            &mut watchers,
                            &mut watcher_handles,
                            &mut watcher_gen,
                        );
                        next += 1;
                    }
                    if let Some(delay) = reconnect {
                        if !health.gave_up(peer_id, &self.reconnect_after) {
                            spawn_watcher(
                                peer,
                                delay,
                                &mut watchers,
                                &mut watcher_handles,
                                &mut watcher_gen,
                            );
                        }
                    }
                }
                // Every provider answered that it has no such object: the
                // round ends now, not after the no-progress time. One that
                // could not be reached is still waited for (§4.5).
                if out.iter().all(|out| *out) {
                    return Err(self.no_progress(&providers, progressed, &asked, &busy));
                }
                // A connected provider that gave too little in its window
                // loses its place; its in-flight pieces are aborted and
                // reassigned to others. A provider actively serving sibling
                // downloads in `PeerBudget` is not falsely evicted.
                for peer in 0..self.peers.len() {
                    let Some((since, before)) = mark[peer] else {
                        continue;
                    };
                    let peer_id = self.peers[peer].id;
                    let total = received[peer].load(Ordering::Relaxed);
                    let slot_paused = (busy_until[peer].is_some_and(|until| until > now)
                        || budget.is_busy_elsewhere(peer_id, inflight[peer]))
                        && inflight[peer] == 0;
                    let paused = limited || slot_paused || (waits[peer] && inflight[peer] == 0);
                    if paused {
                        mark[peer] = Some((now, total));
                    }
                    if paused || now.duration_since(since) < self.idle_after {
                        continue;
                    }
                    let alone = connections.iter().flatten().count() == 1;
                    if total == before || (total - before < floor && !alone) {
                        let pause = grow(&mut back_after[peer], self.idle_after * 16);
                        if let Some(connection) = connections[peer].take() {
                            // Abort this peer's stalled requests so its pieces
                            // move immediately to healthy peers (even on a
                            // pooled connection that stays open for siblings).
                            abort_peer_copies(
                                peer,
                                &mut copies,
                                &mut inflight,
                                &mut queue,
                                &mut in_queue,
                                &mut queued_live,
                            );
                            if self.pool.is_none() {
                                connection.conn.close(0u32.into(), b"provider gave too little");
                            }
                            spawn_watcher(
                                peer,
                                pause,
                                &mut watchers,
                                &mut watcher_handles,
                                &mut watcher_gen,
                            );
                            let connected = connections.iter().flatten().count();
                            if next < self.peers.len() && connected < MAX_OPEN_CANDIDATES {
                                asked[next] = true;
                                spawn_watcher(
                                    next,
                                    Duration::ZERO,
                                    &mut watchers,
                                    &mut watcher_handles,
                                    &mut watcher_gen,
                                );
                                next += 1;
                            }
                        }
                        generation[peer] += 1;
                        mark[peer] = None;
                    } else {
                        mark[peer] = Some((now, total));
                    }
                }
                // Rarest-first by the current Observe state, at most once a second.
                if assigned >= RANDOM_FIRST_PIECES
                    && reordered.is_none_or(|at| at.elapsed() >= REORDER_INTERVAL)
                {
                    queue.retain(|piece| {
                        let keep = in_queue[*piece as usize]
                            && !missing(verified, self.piece_range(*piece, size)).is_empty();
                        if !keep && in_queue[*piece as usize] {
                            in_queue[*piece as usize] = false;
                            queued_live -= 1;
                        }
                        keep
                    });
                    counts = availability(
                        &have.lock().expect("availability lock"),
                        verified,
                        self.piece_size,
                        size,
                    );
                    rarest_first(queue.make_contiguous(), &counts, &random);
                    reordered = Some(Instant::now());
                }
                let eligible = self
                    .peers
                    .iter()
                    .enumerate()
                    .map(|(index, peer)| {
                        health.is_eligible(peer.id)
                            && busy_until[index].is_none_or(|until| now >= until)
                    })
                    .collect::<Vec<_>>();
                let extra = endgame_extra_copies(
                    queued_live + copies.len(),
                    eligible.iter().filter(|value| **value).count(),
                );
                let have = have.lock().expect("availability lock");
                let direct_flags: Vec<bool> = connections
                    .iter()
                    .map(|conn| conn.as_ref().is_some_and(|c| direct_ip(&c.conn).is_some()))
                    .collect();
                let any_direct = direct_flags.iter().any(|&d| d);
                let active_direct = direct_flags.iter().filter(|&&d| d).count().max(1);
                // Round-robin over the peer window so work spreads across
                // peers while `PeerBudget` enforces the session-wide cap.
                for _ in 0..max_window {
                    let mut dispatched = false;
                    while queue.front().is_some_and(|&p| !in_queue[p as usize]) {
                        queue.pop_front();
                    }
                    for peer in 0..self.peers.len() {
                        let sources = inflight.iter().filter(|count| **count > 0).count();
                        let Some(connection) = connections[peer].as_ref().map(|c| c.conn.clone()) else {
                            continue;
                        };
                        let direct = direct_flags[peer];
                        waits[peer] =
                            eligible[peer] && inflight[peer] == 0 && sources >= self.max_parallel;
                        if waits[peer] || !eligible[peer] {
                            continue;
                        }
                        if self.explicit_window && inflight[peer] >= self.window {
                            continue;
                        }
                        // Check if there is work for this peer before claiming
                        // a session-wide `PeerBudget` permit.
                        let selected = queue.iter().enumerate().find_map(|(position, &piece)| {
                            if !in_queue[piece as usize] {
                                return None;
                            }
                            let wanted = missing(verified, self.piece_range(piece, size));
                            let wanted = available_groups(&wanted, &have[peer]);
                            (!wanted.is_empty()).then_some((position, wanted))
                        });
                        let endgame_piece = if selected.is_none() && extra > 0 && inflight[peer] == 0
                        {
                            copies
                                .iter()
                                .find(|(_, active)| {
                                    active.copies.len() <= extra
                                        && active.copies.iter().all(|(other, ..)| *other != peer)
                                        && active.wanted.iter().all(|range| {
                                            have[peer].is_superset(&ChunkRanges::bytes(
                                                range.start..range.end,
                                            ))
                                        })
                                })
                                .map(|(piece, _)| *piece)
                        } else {
                            None
                        };
                        if selected.is_none() && endgame_piece.is_none() {
                            continue;
                        }
                        let Some((permit, request_epoch)) = budget.try_acquire(
                            self.peers[peer].id,
                            self.window,
                            max_window,
                            direct,
                            any_direct,
                            now,
                        ) else {
                            continue;
                        };
                        let lead_piece = match selected {
                            Some((position, mut wanted)) => {
                                let lead = queue.remove(position).expect("selected piece");
                                in_queue[lead as usize] = false;
                                queued_live -= 1;
                                let mut batch = vec![lead];
                                // Coalesce contiguous full pieces of the same
                                // rarity tier into one multi-MiB Get on proven
                                // high-RTT direct peers to fill BDP cleanly.
                                let full_lead = wanted.len() == 1
                                    && wanted[0] == self.piece_range(lead, size);
                                let batch_max = if !direct
                                    || !full_lead
                                    || self.piece_size != DEFAULT_PIECE_SIZE
                                    || received[peer].load(Ordering::Relaxed) == 0
                                    || queued_live + copies.len() <= 8
                                {
                                    1
                                } else {
                                    let rtt_ms =
                                        direct_rtt(&connection).map_or(0, |d| d.as_millis() as usize);
                                    let by_rtt = ((rtt_ms + 20) / 40).clamp(1, 8);
                                    let by_tail = (queued_live / (active_direct * 2)).max(1);
                                    by_rtt.min(by_tail).clamp(1, 8)
                                };
                                if batch_max > 1 {
                                    let lead_rarity = counts.get(lead as usize).copied().unwrap_or(0);
                                    let mut next_piece = lead + 1;
                                    while batch.len() < batch_max && next_piece < piece_count {
                                        if !in_queue[next_piece as usize] {
                                            break;
                                        }
                                        if counts.get(next_piece as usize).copied().unwrap_or(0)
                                            != lead_rarity
                                        {
                                            break;
                                        }
                                        let range = self.piece_range(next_piece, size);
                                        let next_missing = missing(verified, range);
                                        if next_missing.len() != 1 || next_missing[0] != range {
                                            break;
                                        }
                                        let avail = available_groups(&next_missing, &have[peer]);
                                        if avail.len() != 1 || avail[0] != range {
                                            break;
                                        }
                                        in_queue[next_piece as usize] = false;
                                        queued_live -= 1;
                                        batch.push(next_piece);
                                        if let Some(last) = wanted.last_mut() {
                                            if last.end == range.start {
                                                last.end = range.end;
                                            } else {
                                                wanted.push(range);
                                            }
                                        }
                                        next_piece += 1;
                                    }
                                }
                                copies.insert(
                                    lead,
                                    PieceRequests {
                                        pieces: batch,
                                        wanted,
                                        copies: Vec::new(),
                                    },
                                );
                                lead
                            }
                            None => endgame_piece.expect("checked above"),
                        };
                        dispatched = true;
                        inflight[peer] += 1;
                        assigned += 1;
                        let conn_id = connection.stable_id() as u64;
                        let job = fetch_piece(
                            blobs.clone(),
                            connection,
                            hash,
                            copies[&lead_piece].wanted.clone(),
                            self.receive_limit.clone(),
                            (received.clone(), peer),
                            self.pool.clone(),
                            self.peers[peer].id,
                        );
                        let spawned = generation[peer];
                        let handle = jobs.spawn(async move {
                            let result = job.await;
                            (peer, lead_piece, spawned, conn_id, request_epoch, result)
                        });
                        copies
                            .get_mut(&lead_piece)
                            .expect("assigned piece")
                            .copies
                            .push((peer, handle, Some(permit)));
                    }
                    if !dispatched {
                        break;
                    }
                }
                let ids = self.peers.iter().map(|peer| peer.id);
                let all_gave_up =
                    (self.peers.iter()).all(|peer| health.gave_up(peer.id, &self.reconnect_after));
                let windows = mark.iter().flatten();
                let windows = windows.map(|(since, _)| *since + self.idle_after);
                let busy_wakes = busy_until
                    .iter()
                    .flatten()
                    .copied()
                    .filter(|until| *until > now);
                let budget_wakes = self
                    .peers
                    .iter()
                    .filter_map(|peer| budget.next_wake(peer.id, now));
                let wake = health
                    .next_eligible(ids)
                    .into_iter()
                    .chain(windows)
                    .chain(busy_wakes)
                    .chain(budget_wakes)
                    .min();
                (all_gave_up, wake)
            };
            // A deferred provider (busy slots, failures) comes back by timer;
            // the same timer ends the window of a connected provider.
            let woken = async move {
                match wake {
                    Some(at) => tokio::time::sleep_until(at.into()).await,
                    None => std::future::pending().await,
                }
            };
            let deadline = progress_at.checked_add(self.no_progress_after);
            let stalled = async move {
                match deadline {
                    Some(at) => tokio::time::sleep_until(at.into()).await,
                    None => std::future::pending().await,
                }
            };

            if jobs.is_empty() && all_gave_up {
                return Err(last_error
                    .unwrap_or_else(|| anyhow::anyhow!("no direct provider has the data")))
                .context(AllProvidersFailed);
            }
            let joined = tokio::select! {
                joined = jobs.join_next_with_id(), if !jobs.is_empty() => joined,
                _ = changed.notified() => continue,
                _ = &mut budget_ready => continue,
                _ = woken => continue,
                _ = stalled => {
                    let now = Instant::now();
                    for (index, peer) in self.peers.iter().enumerate() {
                        if asked[index]
                            && (budget.is_cooling_down(peer.id, now)
                                || budget.is_busy_elsewhere(peer.id, inflight[index]))
                        {
                            busy[index] = true;
                        }
                    }
                    return Err(self.no_progress(&providers, progressed, &asked, &busy));
                }
                change = local.changed() => {
                    change.context("local object was removed")?;
                    continue;
                }
            };
            // An aborted endgame copy has already been released.
            let Some(Ok((id, (peer, lead_piece, spawned, conn_id, request_epoch, result)))) = joined else {
                continue;
            };
            let Some(active) = copies
                .get_mut(&lead_piece)
                .filter(|active| active.copies.iter().any(|(_, handle, _)| handle.id() == id))
            else {
                continue; // a duplicate that finished after the winner
            };
            inflight[peer] -= 1;
            let current = spawned == generation[peer];
            let peer_id = self.peers[peer].id;
            let now = Instant::now();
            match result {
                Ok(()) => {
                    let completed = copies.remove(&lead_piece).expect("completed piece");
                    for (other, handle, permit) in completed.copies {
                        if handle.id() != id {
                            handle.abort();
                            inflight[other] -= 1;
                        }
                        drop(permit);
                    }
                    self.health.lock().note_success(peer_id);
                    budget.note_success(peer_id, max_window, now);
                    observe_retry[peer] = SLOT_RETRY_AFTER;
                    busy_until[peer] = None;
                    let fetched = completed.wanted;
                    let snapshot = local.borrow_and_update().clone();
                    for piece in completed.pieces.into_iter().rev() {
                        if !missing(&snapshot.ranges, self.piece_range(piece, size)).is_empty()
                            && !in_queue[piece as usize]
                        {
                            in_queue[piece as usize] = true;
                            queued_live += 1;
                            queue.push_front(piece);
                        }
                    }
                    // Only this coalesced subset counts for its first
                    // successful request, never the rest or endgame copies.
                    providers.insert(peer_id);
                    report.downloaded_bytes =
                        snapshot.status.verified_bytes.saturating_sub(resumed_bytes);
                    let credit = fetched.into_iter().map(|range| PackVerifiedPiece {
                        peer_id,
                        start: range.start,
                        end: range.end,
                    });
                    self.credit.lock().expect("credit lock").extend(credit);
                    if let Some(sender) = &self.progress_tx {
                        let _ = sender.try_send(PackSwarmProgress {
                            request_id: self.progress_request_id,
                            task_id: tokio::task::try_id(),
                            object,
                            size,
                            piece_count,
                            verified_bytes: snapshot.status.verified_bytes,
                            downloaded_bytes: report.downloaded_bytes,
                            providers_used: providers.len(),
                        });
                    }
                }
                Err(fault) => {
                    // Drop the failed request's permit BEFORE calling
                    // `budget.note_busy` so `inflight` reflects surviving slots.
                    if let Some(pos) = active
                        .copies
                        .iter()
                        .position(|(_, handle, _)| handle.id() == id)
                    {
                        let (_, _, permit) = active.copies.remove(pos);
                        drop(permit);
                    }
                    if active.copies.is_empty() {
                        let failed = copies.remove(&lead_piece).expect("failed piece");
                        for piece in failed.pieces.into_iter().rev() {
                            if !in_queue[piece as usize] {
                                in_queue[piece as usize] = true;
                                queued_live += 1;
                                queue.push_front(piece);
                            }
                        }
                    }
                    // A slot refusal is not a fault (§9): let PeerBudget
                    // tighten the shared cap or enter cooldown when empty.
                    if fault.busy {
                        busy[peer] = true;
                        budget.note_busy(peer_id, request_epoch, self.no_progress_after, now);
                        continue;
                    }
                    if !current && !fault.corrupt {
                        continue; // failed with a connection break counted already
                    }
                    let delay = {
                        let mut health = self.health.lock();
                        if fault.corrupt {
                            health.note_corruption(peer_id);
                            None
                        } else if fault.connection_closed {
                            let delay =
                                health.note_connection_lost(peer_id, conn_id, &self.reconnect_after);
                            (!health.gave_up(peer_id, &self.reconnect_after)).then_some(delay)
                        } else if self.peers.len() == 1 {
                            busy_until[peer] = Some(now + SOLE_PEER_RETRY);
                            Some(SOLE_PEER_RETRY)
                        } else {
                            match health.penalty(peer_id) {
                                PeerPenalty::Eligible => {
                                    health.note_failure(peer_id);
                                    match health.penalty(peer_id) {
                                        PeerPenalty::Eligible => Some(Duration::ZERO),
                                        PeerPenalty::Deferred(d) | PeerPenalty::Banned(d) => {
                                            (!health.gave_up(peer_id, &self.reconnect_after))
                                                .then_some(d)
                                        }
                                    }
                                }
                                PeerPenalty::Deferred(d) | PeerPenalty::Banned(d) => {
                                    (!health.gave_up(peer_id, &self.reconnect_after)).then_some(d)
                                }
                            }
                        }
                    };
                    // Drop this download's view of `peer`, cancel any sibling
                    // streams on the broken connection, and re-run Observe on
                    // reconnect so a remote peer that deleted/GC'd the object
                    // cleanly transitions to `PeerEvent::Absent`.
                    if fault.corrupt || fault.connection_closed {
                        abort_peer_copies(
                            peer,
                            &mut copies,
                            &mut inflight,
                            &mut queue,
                            &mut in_queue,
                            &mut queued_live,
                        );
                    }
                    generation[peer] += 1;
                    connections[peer] = None;
                    mark[peer] = None;
                    have.lock().expect("availability lock")[peer] = ChunkRanges::empty();
                    if let Some(delay) = delay {
                        spawn_watcher(
                            peer,
                            delay,
                            &mut watchers,
                            &mut watcher_handles,
                            &mut watcher_gen,
                        );
                    } else if let Some(handle) = watcher_handles[peer].take() {
                        handle.abort();
                        watcher_gen[peer] = watcher_gen[peer].wrapping_add(1);
                    }
                    last_error = Some(fault.error.context(format!(
                        "piece {lead_piece} from provider {}",
                        peer_id.fmt_short()
                    )));
                }
            }
        }
        drop(watchers);

        // The write that completed the object already checked the root.
        let final_state = self.store.status(object)?;
        ensure!(
            final_state.state == crate::ObjectState::Complete,
            "pack swarm ended with an incomplete or invalid object"
        );
        report.providers_used = providers.len();
        report.downloaded_bytes = final_state.verified_bytes.saturating_sub(resumed_bytes);
        report.pieces = self.credit.lock().expect("credit lock")[credited..].to_vec();
        // Neighbouring ranges of one source merge into one record (R2.5).
        report.pieces.sort_unstable_by_key(|piece| piece.start);
        report.pieces.dedup_by(|next, last| {
            let joins = last.peer_id == next.peer_id && last.end == next.start;
            if joins {
                last.end = next.end;
            }
            joins
        });
        Ok(report)
    }
}

/// Connects and reads the provider's first bitfield. A failure is
/// the event of the provider's task: unreachable, busy when the provider
/// refused the subscription for its limits, or absent when the subscription
/// ended otherwise over a live connection (an unknown hash: the reset that
/// ends it may discard the empty bitfield).
#[cfg(test)]
pub(super) async fn open_peer(
    endpoint: &Endpoint,
    addr: EndpointAddr,
    blobs: &PackBlobStore,
    hash: Hash,
) -> Result<(CloseOnDrop, Bitfield, ObserveStream), PeerEvent> {
    open_peer_pooled(endpoint, addr, blobs, hash, None).await
}

async fn open_peer_pooled(
    endpoint: &Endpoint,
    addr: EndpointAddr,
    blobs: &PackBlobStore,
    hash: Hash,
    pool: Option<&ConnectionPool>,
) -> Result<(CloseOnDrop, Bitfield, ObserveStream), PeerEvent> {
    let peer_id = addr.id;
    let connection = match pool {
        Some(pool) => match pool.get_or_connect(endpoint, addr).await {
            Ok(conn) => CloseOnDrop::pooled(conn),
            Err(error) => return Err(PeerEvent::Unreachable(error)),
        },
        None => match connect(endpoint, addr, crate::BLOBS_ALPN).await {
            Ok(conn) => CloseOnDrop::unpooled(conn),
            Err(error) => return Err(PeerEvent::Unreachable(error)),
        },
    };
    let mut observe: ObserveStream = Box::pin(
        blobs
            .remote()
            .observe(connection.conn.clone(), ObserveRequest::new(hash)),
    );
    match timeout(PIECE_TIMEOUT, observe.next()).await {
        Ok(Some(Ok(first))) => Ok((connection, first, observe)),
        Ok(Some(Err(error))) if refused_for_limit(&error) => Err(PeerEvent::Busy),
        Ok(_) if connection.conn.close_reason().is_none() => Err(PeerEvent::Absent),
        Ok(_) => {
            if let Some(pool) = pool {
                pool.evict(peer_id, &connection.conn);
            }
            Err(PeerEvent::Unreachable(anyhow::anyhow!(
                "observe stream ended"
            )))
        }
        Err(_) => {
            if let Some(pool) = pool {
                pool.evict(peer_id, &connection.conn);
                connection.conn.close(1u32.into(), b"observe timed out");
            }
            Err(PeerEvent::Unreachable(anyhow::anyhow!(
                "observe response timed out"
            )))
        }
    }
}

/// Whether the provider reset an Observe stream with `ERR_LIMIT`.
fn refused_for_limit(error: &std::io::Error) -> bool {
    let read = error.get_ref().and_then(|inner| inner.downcast_ref());
    matches!(read, Some(iroh::endpoint::ReadError::Reset(code)) if *code == ERR_LIMIT)
}

/// One bao-verified Get of `range` from one provider. The no-progress timer
/// restarts with every received item; the bytes read are added to the
/// provider's counter of `received`. A failure other than a slot refusal
/// closes the connection.
#[allow(clippy::too_many_arguments)]
async fn fetch_piece(
    blobs: PackBlobStore,
    connection: Connection,
    hash: Hash,
    wanted: Vec<ByteRange>,
    receive_limit: Option<ServeController>,
    (counters, peer): (Received, usize),
    pool: Option<Arc<ConnectionPool>>,
    peer_id: EndpointId,
) -> Result<(), Fault> {
    let ranges = wanted.iter().fold(ChunkRanges::empty(), |all, range| {
        all | ChunkRanges::bytes(range.start..range.end)
    });
    let request = GetRequest::blob_ranges(hash, ranges);
    let mut progress = blobs
        .remote()
        .execute_get(connection.clone(), request)
        .stream();
    let transfer = async {
        let mut received = 0;
        loop {
            match timeout(PIECE_TIMEOUT, progress.next()).await {
                Err(_) => {
                    return Err(Fault::request(anyhow::anyhow!(
                        "no progress for {}s",
                        PIECE_TIMEOUT.as_secs()
                    )))
                }
                Ok(None) => return Err(Fault::request(anyhow::anyhow!("get ended early"))),
                Ok(Some(GetProgressItem::Progress(read))) => {
                    let more = read.saturating_sub(received);
                    counters[peer].fetch_add(more, Ordering::Relaxed);
                    if let Some(limit) = &receive_limit {
                        limit.throttle(more).await;
                    }
                    received = read;
                }
                Ok(Some(GetProgressItem::Done(_))) => return Ok(()),
                Ok(Some(GetProgressItem::Error(error))) => {
                    return Err(Fault {
                        corrupt: is_corruption(&error),
                        busy: error.iroh_error_code() == Some(ERR_LIMIT),
                        ..Fault::request(error.into())
                    })
                }
            }
        }
    };
    let mut result = transfer.await;
    if let Err(fault) = &mut result {
        fault.connection_closed = connection.close_reason().is_some();
        if !fault.busy && (fault.corrupt || fault.connection_closed || pool.is_none()) {
            if let Some(pool) = &pool {
                pool.evict(peer_id, &connection);
            }
            connection.close(1u32.into(), b"pack piece failed");
        }
    }
    result
}

fn is_corruption(error: &GetError) -> bool {
    matches!(
        error,
        GetError::Decode {
            source: DecodeError::ParentHashMismatch { .. } | DecodeError::LeafHashMismatch { .. },
            ..
        }
    )
}
