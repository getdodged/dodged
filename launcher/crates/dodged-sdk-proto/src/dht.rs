//! Mainline DHT keys v2 (protocol §5.2). A public node announces the root of
//! a release (BEP 5, `implied_port = 1`), never its single objects, and
//! serves by `dodged/blobs/1` the objects of that release it has. A game
//! server announces the key of its game, an open node (§5.4) the one key
//! of open nodes. Here, too, are what every DHT socket of DODGED shares: the
//! public entry nodes and the limiter of request sources.

use crate::ids::GameKey;
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv6Addr};
use std::time::{Duration, Instant};

/// Domain label of [`content_key`].
pub const CONTENT_LABEL: &[u8] = b"dodged/content/2\0";
/// Domain label of [`server_key`].
pub const SERVERS_LABEL: &[u8] = b"dodged/servers/2\0";

/// Domain label of [`open_key`].
pub const OPEN_LABEL: &[u8] = b"dodged/open/1\0";

/// A 20-byte Mainline DHT key.
pub type DhtKey = [u8; 20];

/// `contentKey(R) = SHA-1("dodged/content/2\0" ‖ R)`, where `R` is the
/// release root (`manifestHash`).
pub fn content_key(root: &[u8; 32]) -> DhtKey {
    sha1(CONTENT_LABEL, root)
}

/// `serverKey(G) = SHA-1("dodged/servers/2\0" ‖ G)`, where `G` is the
/// GameKey.
pub fn server_key(game: &GameKey) -> DhtKey {
    sha1(SERVERS_LABEL, &game.0)
}

/// `openKey = SHA-1("dodged/open/1\0")`: every open node announces it.
pub fn open_key() -> DhtKey {
    sha1(OPEN_LABEL, &[])
}

fn sha1(label: &[u8], value: &[u8]) -> DhtKey {
    let mut digest = sha1_smol::Sha1::new();
    digest.update(label);
    digest.update(value);
    digest.digest().bytes()
}

/// Public Mainline DHT entry nodes, `host:port`: the launcher's, the network
/// role's and a game server's default. They belong to nobody of DODGED.
pub const MAINLINE_BOOTSTRAP: [&str; 4] = [
    "dht.transmissionbt.com:6881",
    "dht.libtorrent.org:25401",
    "router.bittorrent.com:6881",
    "router.utorrent.com:6881",
];

/// The source a request is counted by: an IPv4 address (also as mapped IPv6
/// from a dual-stack socket) or an IPv6 /64.
pub fn source_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => Ipv6Addr::from_bits(v6.to_bits() & !u128::from(u64::MAX)).into(),
        v4 => v4,
    }
}

/// Requests of one source ([`source_key`]) in its running
/// minute, at most `per_minute`; loopback (this host) is not limited. At
/// most [`Self::ENTRIES`] sources are kept: a new one beyond them takes the
/// place of the oldest, so a flood of forged sources cannot fill the table
/// and silence everybody else. Sources of past minutes are swept at most
/// once a second.
pub struct SourceLimiter {
    per_minute: u32,
    sources: HashMap<IpAddr, (Instant, u32, u64)>,
    order: VecDeque<(u64, IpAddr)>,
    next_seq: u64,
    swept: Option<Instant>,
}

impl SourceLimiter {
    pub const ENTRIES: usize = 4096;

    pub fn new(per_minute: u32) -> Self {
        Self {
            per_minute,
            sources: HashMap::new(),
            order: VecDeque::new(),
            next_seq: 0,
            swept: None,
        }
    }

    /// Sources kept now.
    pub fn len(&self) -> usize {
        self.sources.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    /// Removes stale tombstones and expired entries from the front of `order`.
    fn sweep_front(&mut self, now: Instant, minute: Duration) {
        while let Some(&(seq, key)) = self.order.front() {
            match self.sources.get(&key) {
                Some(&(since, _, cur)) if cur == seq => {
                    if now.saturating_duration_since(since) >= minute {
                        self.sources.remove(&key);
                        self.order.pop_front();
                    } else {
                        break;
                    }
                }
                _ => {
                    self.order.pop_front();
                }
            }
        }
    }

    /// Whether a request of `ip` at `now` is within its source's minute.
    /// Amortized O(1): expired or oldest sources are evicted from the FIFO
    /// `order` queue without scanning all [`Self::ENTRIES`] buckets.
    pub fn admit(&mut self, ip: IpAddr, now: Instant) -> bool {
        if ip.to_canonical().is_loopback() {
            return true;
        }
        let source = source_key(ip);
        let minute = Duration::from_secs(60);
        if self.sources.len() >= Self::ENTRIES && !self.sources.contains_key(&source) {
            let second = Duration::from_secs(1);
            if self
                .swept
                .is_none_or(|at| now.saturating_duration_since(at) >= second)
            {
                self.swept = Some(now);
                self.sweep_front(now, minute);
            }
            while self.sources.len() >= Self::ENTRIES {
                let Some((seq, key)) = self.order.pop_front() else {
                    break;
                };
                if self.sources.get(&key).is_some_and(|&(_, _, cur)| cur == seq) {
                    self.sources.remove(&key);
                }
            }
        }
        if let Some((since, count, entry_seq)) = self.sources.get_mut(&source) {
            if now.saturating_duration_since(*since) >= minute {
                let seq = self.next_seq;
                self.next_seq = self.next_seq.wrapping_add(1);
                (*since, *count, *entry_seq) = (now, 1, seq);
                self.order.push_back((seq, source));
                if self.order.len() > Self::ENTRIES * 2 {
                    self.sweep_front(now, minute);
                }
                return 1 <= self.per_minute;
            }
            *count += 1;
            return *count <= self.per_minute;
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.sources.insert(source, (now, 1, seq));
        self.order.push_back((seq, source));
        1 <= self.per_minute
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One source is an IPv4 address (also as mapped IPv6 from a dual-stack
    /// socket) or an IPv6 /64; loopback is not limited; a new minute is a
    /// new budget.
    #[test]
    fn a_source_is_an_ipv4_address_or_an_ipv6_64() {
        let per_minute = 10;
        let mut limiter = SourceLimiter::new(per_minute);
        let now = Instant::now();
        let remote: IpAddr = "203.0.113.5".parse().unwrap();
        for _ in 0..per_minute {
            assert!(limiter.admit(remote, now));
        }
        assert!(!limiter.admit(remote, now));
        assert!(!limiter.admit("::ffff:203.0.113.5".parse().unwrap(), now));
        assert!(limiter.admit("::ffff:203.0.113.6".parse().unwrap(), now));
        assert!(limiter.admit(remote, now + Duration::from_secs(60)));
        for i in 0..per_minute {
            assert!(limiter.admit(format!("2001:db8::{i:x}").parse().unwrap(), now));
        }
        assert!(!limiter.admit("2001:db8::ffff".parse().unwrap(), now));
        assert!(limiter.admit("2001:db8:0:1::1".parse().unwrap(), now));
        for _ in 0..100 {
            assert!(limiter.admit("127.0.0.1".parse().unwrap(), now));
            assert!(limiter.admit("::1".parse().unwrap(), now));
        }
    }

    /// Forged sources fill the table: a new honest source is still answered
    /// in the place of the oldest, its own budget holds, and sources of past
    /// minutes are dropped.
    #[test]
    fn a_flood_of_forged_sources_does_not_silence_a_new_one() {
        let per_minute = 20;
        let mut limiter = SourceLimiter::new(per_minute);
        let now = Instant::now();
        for i in 0..SourceLimiter::ENTRIES as u32 * 2 {
            limiter.admit(IpAddr::V4((0x0b00_0000 + i).into()), now);
        }
        assert_eq!(limiter.sources.len(), SourceLimiter::ENTRIES);
        let honest: IpAddr = "198.51.100.7".parse().unwrap();
        let next = now + Duration::from_secs(1);
        for _ in 0..per_minute {
            assert!(limiter.admit(honest, next));
        }
        assert!(!limiter.admit(honest, next));
        assert_eq!(limiter.sources.len(), SourceLimiter::ENTRIES);
        // The flood goes on: the honest source of the newest second stays.
        let later = now + Duration::from_secs(2);
        for i in 0..SourceLimiter::ENTRIES as u32 - 1 {
            limiter.admit(IpAddr::V4((0x0c00_0000 + i).into()), later);
        }
        assert!(!limiter.admit(honest, later));
        // A minute on, a new source sweeps the past ones away.
        let expired = later + Duration::from_secs(60);
        assert!(limiter.admit("9.9.9.10".parse().unwrap(), expired));
        assert_eq!(limiter.sources.len(), 1);
    }

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
            .collect()
    }

    /// `spec/vectors/net/dht-keys.json` was computed with Python `hashlib`,
    /// independently of this code.
    #[test]
    fn shared_vectors() {
        let file = include_str!("../../../../spec/vectors/net/dht-keys.json");
        let vectors: serde_json::Value = serde_json::from_str(file).unwrap();
        let content = vectors["content"].as_array().unwrap();
        let servers = vectors["servers"].as_array().unwrap();
        assert!(!content.is_empty() && !servers.is_empty());
        for case in content {
            let root: [u8; 32] = unhex(case["root"].as_str().unwrap()).try_into().unwrap();
            assert_eq!(
                content_key(&root).to_vec(),
                unhex(case["key"].as_str().unwrap())
            );
        }
        for case in servers {
            let game = GameKey(unhex(case["gameKey"].as_str().unwrap()).try_into().unwrap());
            assert_eq!(
                server_key(&game).to_vec(),
                unhex(case["key"].as_str().unwrap())
            );
        }
    }

    /// The labels are in `spec/registry.json`; the keys of the earlier
    /// launcher (`dodged/v1/content`, `dodged/v1/servers`) are retired.
    #[test]
    fn labels_are_registered() {
        let registry: serde_json::Value =
            serde_json::from_str(include_str!("../../../../spec/registry.json")).unwrap();
        for label in [CONTENT_LABEL, SERVERS_LABEL, OPEN_LABEL] {
            let label = std::str::from_utf8(label).unwrap();
            assert!(registry["labels"].get(label).is_some(), "{label:?}");
        }
        for retired in ["dodged/v1/content", "dodged/v1/servers"] {
            assert!(registry["retired"].get(retired).is_some(), "{retired}");
        }
    }
}
