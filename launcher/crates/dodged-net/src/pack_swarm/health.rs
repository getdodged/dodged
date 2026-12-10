//! Здоровье пиров роя (§8): три отказа подряд — пир отложен на 5 минут,
//! неверные данные — бан на сутки, недоступный возвращается по расписанию
//! переподключения. Одно состояние на все загрузки сессии роли.

use iroh::EndpointId;
use std::{
    collections::{hash_map::Entry, HashMap},
    sync::Mutex,
    time::Instant,
};
use tokio::time::Duration;

const PEER_FAILURE_DEPRIORITIZE_AFTER: u8 = 3;
const PEER_DEPRIORITIZE_FOR: Duration = Duration::from_secs(5 * 60);
const PEER_CORRUPTION_BAN_FOR: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PeerPenalty {
    Eligible,
    Deferred(Duration),
    Banned(Duration),
}

/// Failures, deferrals and bans of providers. One instance is shared by all
/// downloads of a role session (§8): a provider banned for bad data is not
/// asked again for the next pack.
#[derive(Debug, Default)]
pub struct PeerHealth(Mutex<HealthState>);

impl PeerHealth {
    pub fn is_banned(&self, peer: EndpointId) -> bool {
        matches!(self.lock().penalty(peer), PeerPenalty::Banned(_))
    }

    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, HealthState> {
        self.0.lock().expect("peer health lock")
    }
}

#[derive(Debug, Default)]
pub(super) struct HealthState {
    failures: HashMap<EndpointId, u8>,
    deferred_until: HashMap<EndpointId, Instant>,
    banned_until: HashMap<EndpointId, Instant>,
    reconnects: HashMap<EndpointId, usize>,
    /// Last broken connection `stable_id` already accounted for each peer, so
    /// sibling downloads sharing a pooled connection count one drop once.
    accounted_conn: HashMap<EndpointId, u64>,
}

impl HealthState {
    pub(super) fn penalty(&mut self, peer: EndpointId) -> PeerPenalty {
        let now = Instant::now();
        if let Some(until) = self.banned_until.get(&peer).copied() {
            if until > now {
                return PeerPenalty::Banned(until.duration_since(now));
            }
            self.banned_until.remove(&peer);
        }
        if let Some(until) = self.deferred_until.get(&peer).copied() {
            if until > now {
                return PeerPenalty::Deferred(until.duration_since(now));
            }
            self.deferred_until.remove(&peer);
        }
        PeerPenalty::Eligible
    }

    pub(super) fn is_eligible(&mut self, peer: EndpointId) -> bool {
        matches!(self.penalty(peer), PeerPenalty::Eligible)
    }

    /// When the first of `peers` deferred now becomes eligible again.
    pub(super) fn next_eligible(&self, peers: impl Iterator<Item = EndpointId>) -> Option<Instant> {
        let now = Instant::now();
        peers
            .filter_map(|peer| self.deferred_until.get(&peer).copied())
            .filter(|until| *until > now)
            .min()
    }

    pub(super) fn note_failure(&mut self, peer: EndpointId) -> PeerPenalty {
        let failures = self.failures.entry(peer).or_default();
        *failures = failures.saturating_add(1);
        if *failures >= PEER_FAILURE_DEPRIORITIZE_AFTER {
            *failures = 0;
            let until = Instant::now() + PEER_DEPRIORITIZE_FOR;
            self.deferred_until.insert(peer, until);
            PeerPenalty::Deferred(PEER_DEPRIORITIZE_FOR)
        } else {
            self.penalty(peer)
        }
    }

    pub(super) fn note_corruption(&mut self, peer: EndpointId) -> PeerPenalty {
        self.failures.remove(&peer);
        self.deferred_until.remove(&peer);
        self.banned_until
            .insert(peer, Instant::now() + PEER_CORRUPTION_BAN_FOR);
        PeerPenalty::Banned(PEER_CORRUPTION_BAN_FOR)
    }

    /// No connection: the provider is deferred until its next
    /// reconnect attempt of `schedule`; the last delay repeats.
    pub(super) fn note_unreachable(
        &mut self,
        peer: EndpointId,
        schedule: &[Duration; 3],
    ) -> Duration {
        let attempt = self.reconnects.entry(peer).or_default();
        let delay = schedule[(*attempt).min(schedule.len() - 1)];
        *attempt += 1;
        self.deferred_until.insert(peer, Instant::now() + delay);
        delay
    }

    /// The connection ended: a provider without failed reconnects comes back
    /// at once, one that keeps dropping follows `schedule`.
    pub(super) fn note_disconnected(
        &mut self,
        peer: EndpointId,
        schedule: &[Duration; 3],
    ) -> Duration {
        if let Entry::Vacant(entry) = self.reconnects.entry(peer) {
            entry.insert(0);
            return Duration::ZERO;
        }
        self.note_unreachable(peer, schedule)
    }

    /// Deduplicates a lost pooled connection (`conn_id`) across concurrent
    /// downloads so one connection drop does not stack `reconnects` or
    /// `failures` N times.
    pub(super) fn note_connection_lost(
        &mut self,
        peer: EndpointId,
        conn_id: u64,
        schedule: &[Duration; 3],
    ) -> Duration {
        if self.accounted_conn.get(&peer) == Some(&conn_id) {
            return match self.penalty(peer) {
                PeerPenalty::Eligible => Duration::ZERO,
                PeerPenalty::Deferred(delay) | PeerPenalty::Banned(delay) => delay,
            };
        }
        self.accounted_conn.insert(peer, conn_id);
        match self.penalty(peer) {
            PeerPenalty::Eligible => self.note_disconnected(peer, schedule),
            PeerPenalty::Deferred(delay) | PeerPenalty::Banned(delay) => delay,
        }
    }

    /// Banned, or every reconnect of `schedule` failed (§4.5): the download
    /// stops waiting for this provider.
    pub(super) fn gave_up(&mut self, peer: EndpointId, schedule: &[Duration; 3]) -> bool {
        matches!(self.penalty(peer), PeerPenalty::Banned(_))
            || self
                .reconnects
                .get(&peer)
                .is_some_and(|attempts| *attempts > schedule.len())
    }

    pub(super) fn note_success(&mut self, peer: EndpointId) {
        self.failures.remove(&peer);
        self.deferred_until.remove(&peer);
        self.reconnects.remove(&peer);
    }
}
