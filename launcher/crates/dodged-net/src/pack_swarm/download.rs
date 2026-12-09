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

use crate::{connect, direct_ip, ByteRange, ObjectId, PackBlobStore, ServeController};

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
    error: anyhow::Error,
}

impl Fault {
    fn request(error: anyhow::Error) -> Self {
        Self {
            corrupt: false,
            busy: false,
            error,
        }
    }
}

/// What the task of one provider reports to the download loop.
pub(super) enum PeerEvent {
    /// A connection with the provider's first bitfield; `empty` when it has
    /// no group of the object yet.
    Connected(Connection, bool),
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
    Disconnected,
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

/// Peer, piece, connection generation at spawn, result.
type PieceResult = (usize, u64, u64, Result<(), Fault>);

/// One coalesced subset of a scheduler piece. Endgame copies request this
/// exact subset, so their winner is credited once and the remainder can be
/// assigned to another partial provider without duplicating completed work.
struct PieceRequests {
    wanted: Vec<ByteRange>,
    copies: Vec<(usize, AbortHandle)>,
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
        let have = Arc::new(Mutex::new(vec![ChunkRanges::empty(); self.peers.len()]));
        let changed = Arc::new(Notify::new());
        let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel();
        let open = |index: usize, delay: Duration| {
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
                    let _ = events.send((index, event));
                    changed.notify_one();
                };
                let (connection, first, mut observe) =
                    match open_peer_pooled(&endpoint, addr, &blobs, hash, pool.as_deref()).await {
                        Ok(open) => open,
                        Err(event) => return tell(event),
                    };
                let conn = &connection.conn;
                let Some(first) = observed(&ChunkRanges::empty(), &first.ranges, size) else {
                    if let Some(pool) = &pool {
                        pool.evict(peer_id, conn);
                    }
                    conn.close(0u32.into(), b"invalid observe bitfield");
                    return tell(PeerEvent::Invalid);
                };
                let empty = first.is_empty();
                have.lock().expect("availability lock")[index] = first;
                tell(PeerEvent::Connected(conn.clone(), empty));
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
                // The stream can end while QUIC stays alive (for example,
                // an unknown hash): a provider without a group of the object
                // is absent. One that had data, or whose connection broke,
                // reconnects through the same bounded policy as a connection
                // failure. Stale availability is discarded.
                let absent = {
                    let mut have = have.lock().expect("availability lock");
                    let absent = conn.close_reason().is_none() && have[index].is_empty();
                    have[index] = ChunkRanges::empty();
                    absent
                };
                if let Some(pool) = &pool {
                    if invalid {
                        pool.evict(peer_id, conn);
                        conn.close(0u32.into(), b"invalid availability stream");
                    } else if conn.close_reason().is_some() {
                        pool.evict(peer_id, conn);
                    }
                } else {
                    conn.close(0u32.into(), b"availability stream ended");
                }
                tell(match (invalid, absent) {
                    (true, _) => PeerEvent::Invalid,
                    (false, true) => PeerEvent::Absent,
                    (false, false) => PeerEvent::Disconnected,
                });
            }
        };
        let mut watchers = JoinSet::new();
        // The first candidates; each one that drops out lets the next in.
        let mut next = ACTIVE_CANDIDATES.min(self.peers.len());
        let mut asked = (0..self.peers.len())
            .map(|index| index < next)
            .collect::<Vec<_>>();
        for index in 0..next {
            watchers.spawn(open(index, Duration::ZERO));
        }

        let mut connections = vec![None; self.peers.len()];
        let mut jobs = JoinSet::<PieceResult>::new();
        let mut copies = HashMap::<u64, PieceRequests>::new();
        let mut inflight = vec![0usize; self.peers.len()];
        // Per-peer window: shrinks to what the provider's slots accept and
        // stays there for this download. Growing it back after a success
        // would cost one refused request per piece.
        let mut window = vec![self.window; self.peers.len()];
        // Bumped when a connection breaks, so the sibling requests that fail
        // with it are not counted as further faults.
        let mut generation = vec![0u64; self.peers.len()];
        // Per provider: its verified bytes; when its current window of
        // `idle_after` began and its bytes then; the pause before it comes
        // back after losing its place, and that pause while it is on its way
        // out; the pause before a refused slot is asked again; whether it
        // refused for its limits; whether it answered "no such object".
        let counters = (0..self.peers.len()).map(|_| AtomicU64::new(0));
        let received: Received = Arc::new(counters.collect());
        let mut mark = vec![None::<(Instant, u64)>; self.peers.len()];
        let mut back_after = vec![self.idle_after; self.peers.len()];
        let mut dropped = vec![None::<Duration>; self.peers.len()];
        let mut slot_retry = vec![SLOT_RETRY_AFTER; self.peers.len()];
        let mut busy_until = vec![None::<Instant>; self.peers.len()];
        let mut busy = vec![false; self.peers.len()];
        let mut out = vec![false; self.peers.len()];
        // Whether the provider was passed over only because `max_parallel`
        // others were sending.
        let mut waits = vec![false; self.peers.len()];
        let floor = MIN_PROVIDER_RATE * self.idle_after.as_secs().max(1);
        let mut providers = BTreeSet::new();
        let mut last_error = None;
        let (mut assigned, mut reordered) = (0usize, None::<Instant>);
        // When the verified bytes last grew: without growth for
        // `no_progress_after` the download stops, whatever its providers do.
        let (mut progress_bytes, mut progress_at) = (resumed_bytes, Instant::now());
        while !queue.is_empty() || !copies.is_empty() {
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
            } else {
                // Failed subsets are requeued at the front. Do not rescan
                // every pending piece on each group written to the store.
                while queue.front().is_some_and(|piece| {
                    missing(verified, self.piece_range(*piece, size)).is_empty()
                }) {
                    queue.pop_front();
                }
            }
            if queue.is_empty() && copies.is_empty() {
                break;
            }
            let progressed = progress_bytes > resumed_bytes;
            // Our own download limit, not the providers, sets the pace then.
            let limited = match &self.receive_limit {
                Some(limit) => limit.is_limited().await,
                None => false,
            };
            // The session's provider health is locked only between awaits.
            let (all_gave_up, wake) = {
                let mut health = self.health.lock();
                let now = Instant::now();
                while let Ok((peer, event)) = events_rx.try_recv() {
                    let peer_id = self.peers[peer].id;
                    let counts = matches!(event, PeerEvent::Connected(_, false));
                    out[peer] = matches!(event, PeerEvent::Absent | PeerEvent::Invalid);
                    (connections[peer], mark[peer]) = (None, None);
                    // The delay before a reconnect, when there is one.
                    let reconnect = match event {
                        PeerEvent::Connected(connection, _) => {
                            connections[peer] = Some(connection);
                            mark[peer] = Some((now, received[peer].load(Ordering::Relaxed)));
                            None
                        }
                        PeerEvent::Unreachable(error) => {
                            last_error =
                                Some(error.context(format!("provider {}", peer_id.fmt_short())));
                            Some(health.note_unreachable(peer_id, &self.reconnect_after))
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
                            Some(grow(&mut slot_retry[peer], SLOT_RETRY_MAX))
                        }
                        // One that lost its place comes back after its pause.
                        PeerEvent::Disconnected => Some(match dropped[peer].take() {
                            Some(pause) => pause,
                            None => match health.penalty(peer_id) {
                                PeerPenalty::Eligible => {
                                    health.note_disconnected(peer_id, &self.reconnect_after)
                                }
                                PeerPenalty::Deferred(delay) | PeerPenalty::Banned(delay) => delay,
                            },
                        }),
                    };
                    // A peer without data, or one that failed, does not
                    // count: the next candidate is asked (policy §5) while
                    // fewer than `MAX_OPEN_CANDIDATES` are connected.
                    let connected = connections.iter().flatten().count();
                    if !counts && next < self.peers.len() && connected < MAX_OPEN_CANDIDATES {
                        asked[next] = true;
                        watchers.spawn(open(next, Duration::ZERO));
                        next += 1;
                    }
                    if let Some(delay) = reconnect {
                        if !health.gave_up(peer_id, &self.reconnect_after) {
                            watchers.spawn(open(peer, delay));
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
                // loses its place; its requests fail with the connection and
                // their pieces go to others. The window of one that waits
                // for its turn (`max_parallel` others send) does not run:
                // it was asked for nothing and takes over when a place frees.
                for peer in 0..self.peers.len() {
                    let Some((since, before)) = mark[peer] else {
                        continue;
                    };
                    let total = received[peer].load(Ordering::Relaxed);
                    let slot_paused = self.peers.len() == 1
                        && busy_until[peer].is_some_and(|until| until > now)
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
                        if let Some(connection) = connections[peer].take() {
                            if self.pool.is_none() {
                                connection.close(0u32.into(), b"provider gave too little");
                            }
                        }
                        generation[peer] += 1;
                        mark[peer] = None;
                        dropped[peer] = Some(grow(&mut back_after[peer], self.idle_after * 16));
                    } else {
                        mark[peer] = Some((now, total));
                    }
                }
                // Rarest-first by the current Observe state, at most once a second.
                if assigned >= RANDOM_FIRST_PIECES
                    && reordered.is_none_or(|at| at.elapsed() >= REORDER_INTERVAL)
                {
                    queue.retain(|piece| {
                        !missing(verified, self.piece_range(*piece, size)).is_empty()
                    });
                    let counts = availability(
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
                    queue.len() + copies.len(),
                    eligible.iter().filter(|value| **value).count(),
                );
                let have = have.lock().expect("availability lock");
                let any_direct = connections
                    .iter()
                    .flatten()
                    .any(|conn| direct_ip(conn).is_some());
                // Round-robin over the window so the rarest pieces spread
                // across peers instead of filling the first peer's window.
                for _ in 0..self.window {
                    for peer in 0..self.peers.len() {
                        let sources = inflight.iter().filter(|count| **count > 0).count();
                        let Some(connection) = connections[peer].clone() else {
                            continue;
                        };
                        // A provider whose path goes through a relay gets one
                        // request while direct paths exist; when relay is the
                        // only reachable path (e.g. ISP blocks UDP/QUIC), allow
                        // up to two pipelined requests to hide relay RTT.
                        let limit = match direct_ip(&connection) {
                            Some(_) => window[peer],
                            None if any_direct => 1,
                            None => window[peer].min(2),
                        };
                        waits[peer] =
                            eligible[peer] && inflight[peer] == 0 && sources >= self.max_parallel;
                        if waits[peer] || inflight[peer] >= limit || !eligible[peer] {
                            continue;
                        }
                        // A partial source contributes all of the missing
                        // groups it has, coalesced into one request. A piece
                        // with remaining groups goes back into the same queue.
                        let selected = queue.iter().enumerate().find_map(|(position, piece)| {
                            let wanted = missing(verified, self.piece_range(*piece, size));
                            let wanted = available_groups(&wanted, &have[peer]);
                            (!wanted.is_empty()).then_some((position, wanted))
                        });
                        let piece = match selected {
                            Some((position, wanted)) => {
                                let piece = queue.remove(position).expect("selected piece");
                                copies.insert(
                                    piece,
                                    PieceRequests {
                                        wanted,
                                        copies: Vec::new(),
                                    },
                                );
                                Some(piece)
                            }
                            None if extra > 0 && inflight[peer] == 0 => copies
                                .iter()
                                .find(|(_, active)| {
                                    active.copies.len() <= extra
                                        && active.copies.iter().all(|(other, _)| *other != peer)
                                        && active.wanted.iter().all(|range| {
                                            have[peer].is_superset(&ChunkRanges::bytes(
                                                range.start..range.end,
                                            ))
                                        })
                                })
                                .map(|(piece, _)| *piece),
                            None => None,
                        };
                        let Some(piece) = piece else {
                            continue;
                        };
                        inflight[peer] += 1;
                        assigned += 1;
                        let job = fetch_piece(
                            blobs.clone(),
                            connection,
                            hash,
                            copies[&piece].wanted.clone(),
                            self.receive_limit.clone(),
                            (received.clone(), peer),
                            self.pool.clone(),
                            self.peers[peer].id,
                        );
                        let spawned = generation[peer];
                        let handle = jobs.spawn(async move {
                            let result = job.await;
                            (peer, piece, spawned, result)
                        });
                        copies
                            .get_mut(&piece)
                            .expect("assigned piece")
                            .copies
                            .push((peer, handle));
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
                let wake = health
                    .next_eligible(ids)
                    .into_iter()
                    .chain(windows)
                    .chain(busy_wakes)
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

            let joined = if jobs.is_empty() {
                if all_gave_up {
                    return Err(last_error
                        .unwrap_or_else(|| anyhow::anyhow!("no direct provider has the data")))
                    .context(AllProvidersFailed);
                }
                // Nothing to request now: wait for an Observe update, a
                // scheduled reconnect (§4.5) or the end of a deferral.
                tokio::select! {
                    _ = changed.notified() => {}
                    _ = woken => {}
                    _ = stalled => {
                        return Err(self.no_progress(&providers, progressed, &asked, &busy));
                    }
                    change = local.changed() => { change.context("local object was removed")?; }
                }
                continue;
            } else {
                tokio::select! {
                    joined = jobs.join_next_with_id() => joined,
                    _ = changed.notified() => continue,
                    _ = woken => continue,
                    _ = stalled => {
                        return Err(self.no_progress(&providers, progressed, &asked, &busy));
                    }
                    change = local.changed() => {
                        change.context("local object was removed")?;
                        continue;
                    }
                }
            };
            // An aborted endgame copy has already been released.
            let Some(Ok((id, (peer, piece, spawned, result)))) = joined else {
                continue;
            };
            let Some(active) = copies
                .get_mut(&piece)
                .filter(|active| active.copies.iter().any(|(_, handle)| handle.id() == id))
            else {
                continue; // a duplicate that finished after the winner
            };
            inflight[peer] -= 1;
            let current = spawned == generation[peer];
            let peer_id = self.peers[peer].id;
            let mut health = self.health.lock();
            match result {
                Ok(()) => {
                    health.note_success(peer_id);
                    slot_retry[peer] = SLOT_RETRY_AFTER;
                    busy_until[peer] = None;
                    let completed = copies.remove(&piece).expect("completed piece");
                    for (other, handle) in completed.copies {
                        if handle.id() != id {
                            handle.abort();
                            inflight[other] -= 1;
                        }
                    }
                    let fetched = completed.wanted;
                    let snapshot = local.borrow().clone();
                    let rest = missing(&snapshot.ranges, self.piece_range(piece, size));
                    if !rest.is_empty() {
                        queue.push_front(piece);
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
                    if let (Some(sender), Ok(status)) =
                        (&self.progress_tx, self.store.status(object))
                    {
                        let _ = sender.try_send(PackSwarmProgress {
                            request_id: self.progress_request_id,
                            task_id: tokio::task::try_id(),
                            object,
                            size,
                            piece_count,
                            verified_bytes: status.verified_bytes,
                            downloaded_bytes: report.downloaded_bytes,
                            providers_used: providers.len(),
                        });
                    }
                }
                Err(fault) => {
                    active.copies.retain(|(_, handle)| handle.id() != id);
                    if active.copies.is_empty() {
                        copies.remove(&piece);
                        queue.push_front(piece);
                    }
                    // A slot refusal is not a fault (§9). With requests in
                    // flight the window shrinks; with none this download waits
                    // locally so sibling downloads on the same seeder keep
                    // running at full speed.
                    if fault.busy {
                        busy[peer] = true;
                        if inflight[peer] > 0 {
                            window[peer] = inflight[peer];
                        } else {
                            let pause = grow(&mut slot_retry[peer], SLOT_RETRY_MAX);
                            busy_until[peer] = Some(Instant::now() + pause);
                        }
                        continue;
                    }
                    if !current && !fault.corrupt {
                        continue; // failed with a connection break counted already
                    }
                    if fault.corrupt {
                        health.note_corruption(peer_id);
                    } else if self.peers.len() == 1 {
                        busy_until[peer] = Some(Instant::now() + SOLE_PEER_RETRY);
                    } else {
                        health.note_failure(peer_id);
                    }
                    // `fetch_piece` closed the connection; its task
                    // reconnects and subscribes to Observe again. A new
                    // connection may already be here and stays.
                    generation[peer] += 1;
                    if connections[peer]
                        .as_ref()
                        .is_some_and(|connection| connection.close_reason().is_some())
                    {
                        connections[peer] = None;
                    }
                    last_error = Some(fault.error.context(format!(
                        "piece {piece} from provider {}",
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
    let result = transfer.await;
    if result.as_ref().is_err_and(|fault| !fault.busy) {
        if let Some(pool) = &pool {
            pool.evict(peer_id, &connection);
        }
        connection.close(1u32.into(), b"pack piece failed");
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
