//! Status and limits of the role: measured transfer rates, the cadence of
//! `Status` and `DownloadProgress`, the serving and receiving limits (the
//! download limit is halved while a game runs, policy §5).

use std::{
    collections::{HashMap, VecDeque},
    io::{self, BufWriter, Write},
    time::{Duration, Instant},
};

use dodged_ipc::{write_frame, Event, Limits, Message, Mode, Rates, Reachability};

use crate::ServeController;

use super::session::Session;

/// Status cadence while a download runs or a peer is connected; idle roles
/// send `Status` only in reply to requests.
pub(super) const STATUS_INTERVAL: Duration = Duration::from_secs(1);
/// `DownloadProgress` cadence per request (about 4/s); the final state goes
/// with `DownloadComplete`.
pub(super) const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
/// A session this old whose lookup node still knows no other node reports
/// `dht_unreachable`: a bootstrap node that is there answers within seconds.
pub(super) const DHT_ENTRY_TIME: Duration = Duration::from_secs(30);

/// Sliding window depth (in ~1 s samples) for smoothed transfer rates.
const RATE_WINDOW_SAMPLES: usize = 3;

/// Measured transfer rates: verified download bytes and served payload
/// bytes over a smoothed sliding window of up to [`RATE_WINDOW_SAMPLES`] ticks.
#[derive(Default)]
pub(super) struct RateMeter {
    pub(super) sampled_at: Option<Instant>,
    sent: u64,
    pub(super) received: u64,
    /// Verified bytes and the last `DownloadProgress` time per request.
    pub(super) verified: HashMap<u64, (u64, Option<Instant>)>,
    /// Recent `(elapsed_ms, received_bytes, sent_bytes)` buckets.
    history: VecDeque<(u64, u64, u64)>,
    last: Rates,
    /// Highest measured download rate of the role session (no limit set).
    pub(super) peak_download: u64,
}

impl RateMeter {
    /// Counts newly verified bytes; true when the request's progress event is
    /// due (at most one per [`PROGRESS_INTERVAL`]).
    #[cfg(test)]
    pub(super) fn progress(&mut self, request_id: u64, verified_bytes: u64) -> bool {
        self.advance(request_id, verified_bytes, verified_bytes)
    }

    /// Monotonically advances the per-request verified baseline so only bytes
    /// actually downloaded over the network (`<= downloaded_bytes`) count toward
    /// download rate/peak, while local imports or coalesced waiters rebase safely.
    pub(super) fn advance(
        &mut self,
        request_id: u64,
        verified_bytes: u64,
        downloaded_bytes: u64,
    ) -> bool {
        let now = Instant::now();
        let baseline = verified_bytes.saturating_sub(downloaded_bytes);
        let (previous, sent) = self
            .verified
            .entry(request_id)
            .or_insert((baseline, None));
        *previous = (*previous).max(baseline);
        self.received = self
            .received
            .saturating_add(verified_bytes.saturating_sub(*previous));
        *previous = (*previous).max(verified_bytes);
        let due = sent.is_none_or(|at| now.duration_since(at) >= PROGRESS_INTERVAL);
        if due {
            *sent = Some(now);
        }
        due
    }

    pub(super) fn sample(&mut self, sent_total: u64) -> Rates {
        let now = Instant::now();
        let Some(elapsed) = self.sampled_at.map(|at| now.duration_since(at)) else {
            self.sampled_at = Some(now);
            self.sent = sent_total;
            return self.last.clone();
        };
        if elapsed < STATUS_INTERVAL {
            return self.last.clone();
        }
        let max_window = STATUS_INTERVAL * RATE_WINDOW_SAMPLES as u32;
        if elapsed > max_window {
            // An idle gap (no active status ticks) must not poison the next
            // active transfer's rate window for several ticks.
            self.history.clear();
            let millis = elapsed.as_millis().max(1) as u64;
            let sent_delta = sent_total.saturating_sub(self.sent);
            let per_second = |bytes: u64| bytes.saturating_mul(1000) / millis;
            self.last = Rates {
                download_bytes_per_second: per_second(self.received),
                upload_bytes_per_second: per_second(sent_delta),
            };
            self.peak_download = self.peak_download.max(self.last.download_bytes_per_second);
            self.sampled_at = Some(now);
            self.sent = sent_total;
            self.received = 0;
            return self.last.clone();
        }
        let millis = elapsed.as_millis().max(1) as u64;
        let sent_delta = sent_total.saturating_sub(self.sent);
        self.history.push_back((millis, self.received, sent_delta));
        while self.history.len() > RATE_WINDOW_SAMPLES {
            self.history.pop_front();
        }
        let (total_ms, total_recv, total_sent) = self
            .history
            .iter()
            .fold((0u64, 0u64, 0u64), |(ms, r, s), &(dm, dr, ds)| {
                (ms.saturating_add(dm), r.saturating_add(dr), s.saturating_add(ds))
            });
        let denom = total_ms.max(1);
        let per_second = |bytes: u64| bytes.saturating_mul(1000) / denom;
        self.last = Rates {
            download_bytes_per_second: per_second(total_recv),
            upload_bytes_per_second: per_second(total_sent),
        };
        self.peak_download = self.peak_download.max(self.last.download_bytes_per_second);
        self.sampled_at = Some(now);
        self.sent = sent_total;
        self.received = 0;
        self.last.clone()
    }
}

pub(super) fn serve_config(limits: Limits) -> crate::ServeConfig {
    let max_slots = u32::from(limits.slots.max(1));
    crate::ServeConfig {
        max_slots,
        // Half the node up to `MAX_PEER_SLOTS`: desktop (16 slots -> 8/peer)
        // and dedicated `dodged-seed` (32 slots -> 16/peer) both saturate
        // high-BDP links while always keeping half the slots open for others.
        max_slots_per_peer: (max_slots / 2).clamp(1, crate::MAX_PEER_SLOTS),
        upload_kib_per_second: limits.upload_bytes_per_second.div_ceil(1024),
    }
}

/// Download limit (policy §5). While a game runs: half the user's limit or, without one,
/// half the highest measured rate of the session; 0 stays unlimited until a
/// rate is measured.
pub(super) fn receive_config(limit: u64, game_running: bool, peak: u64) -> crate::ServeConfig {
    let bytes = match (game_running, limit) {
        (false, limit) => limit,
        (true, 0) => peak / 2,
        (true, limit) => limit / 2,
    };
    crate::ServeConfig {
        upload_kib_per_second: bytes.div_ceil(1024),
        ..Default::default()
    }
}

pub(super) async fn status_event(
    session: Option<&Session>,
    controller: &ServeController,
    meter: &mut RateMeter,
) -> Event {
    let public = session.and_then(|session| session.public.as_ref());
    Event::Status {
        mode: session.map_or(Mode::Invisible, Session::mode),
        public_node_id: public.map(|router| *router.endpoint().id().as_bytes()),
        // The invisible endpoint refuses all incoming connections.
        reachability: session.map_or(Reachability::Closed, Session::reachability),
        peers: session.map_or(0, Session::peers),
        rates: meter.sample(controller.stats().await.bytes_sent),
        dht_unreachable: session.is_some_and(|session| session.dht_unreachable(DHT_ENTRY_TIME)),
    }
}

pub(super) async fn send_status(
    output: &mut BufWriter<impl io::Write>,
    session: Option<&Session>,
    controller: &ServeController,
    meter: &mut RateMeter,
) -> anyhow::Result<()> {
    let event = status_event(session, controller, meter).await;
    write_frame(output, &Message::Event(event))?;
    output.flush()?;
    Ok(())
}
