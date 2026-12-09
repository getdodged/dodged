// DODGED: modified 2026-11-16 — announces expire, the oldest is evicted when the store is full, one announce per IPv4 address or IPv6 /64 and info_hash, at most 16 announces per source and 64 per IPv4 /24 or IPv6 /48, at most 32 values of the asker's family, stateless tokens. See launcher/vendor/PATCHES.md.
use std::{
    hash::Hasher,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    str::FromStr,
    sync::atomic::AtomicU32,
    time::{Duration, Instant},
};

use bencode::ByteBufOwned;
use chrono::{DateTime, Utc};
use librqbit_core::{compact_ip::CompactSocketAddr, hash_id::Id20};
use parking_lot::Mutex;
use rand::seq::IteratorRandom;
use serde::{
    Deserialize, Serialize,
    ser::{SerializeMap, SerializeStruct},
};
use tracing::trace;

use crate::bprotocol::AnnouncePeer;

/// How long an announce is kept and returned without being repeated.
const PEER_TTL: chrono::TimeDelta = chrono::TimeDelta::minutes(30);

/// At most this many values in one `get_peers` answer (a random sample):
/// the answer stays one datagram. The usual Mainline amplification stays:
/// with both node lists and 32 values an answer is several times the size
/// of the request (up to about 1.2 KB for about 120 bytes).
const MAX_VALUES: usize = 32;

/// At most this many announces of one source (an IPv4 address or an IPv6
/// /64) over all info_hashes.
const MAX_PER_SOURCE: usize = 16;

/// At most this many announces of one network (an IPv4 /24 or an IPv6
/// /48) over all info_hashes: a host with a whole /48 has 65 536 sources.
const MAX_PER_NETWORK: usize = 64;

/// The token secret changes this often; a token is accepted while its
/// secret is the current or the previous one (BEP 5).
const TOKEN_SECRET_PERIOD: Duration = Duration::from_secs(5 * 60);

#[derive(Serialize, Deserialize)]
struct StoredPeer {
    addr: SocketAddr,
    time: DateTime<Utc>,
}

/// Token secrets, in memory only: current, previous, and when they changed.
struct TokenSecrets {
    changed: Instant,
    current: [u64; 2],
    previous: [u64; 2],
}

impl TokenSecrets {
    fn new() -> Self {
        Self {
            changed: Instant::now(),
            current: rand::random(),
            previous: rand::random(),
        }
    }

    fn rotate(&mut self) {
        self.previous = std::mem::replace(&mut self.current, rand::random());
        self.changed = Instant::now();
    }
}

pub struct PeerStore {
    self_id: Id20,
    max_remembered_peers: u32,
    max_distance: Id20,
    secrets: Mutex<TokenSecrets>,
    peers: dashmap::DashMap<Id20, Vec<StoredPeer>>,
    peers_len: AtomicU32,
}

impl Serialize for PeerStore {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        struct SerializePeers<'a> {
            peers: &'a dashmap::DashMap<Id20, Vec<StoredPeer>>,
        }

        impl Serialize for SerializePeers<'_> {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: serde::Serializer,
            {
                let mut m = serializer.serialize_map(None)?;
                for entry in self.peers.iter() {
                    m.serialize_entry(&entry.key().as_string(), &entry.value())?;
                }
                m.end()
            }
        }

        let mut s = serializer.serialize_struct("PeerStore", 5)?;
        s.serialize_field("self_id", &self.self_id.as_string())?;
        s.serialize_field("max_remembered_peers", &self.max_remembered_peers)?;
        s.serialize_field("max_distance", &self.max_distance.as_string())?;
        s.serialize_field("peers", &SerializePeers { peers: &self.peers })?;
        s.serialize_field(
            "peers_len",
            &self.peers_len.load(std::sync::atomic::Ordering::SeqCst),
        )?;
        s.end()
    }
}

impl<'de> Deserialize<'de> for PeerStore {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Tmp {
            self_id: Id20,
            max_remembered_peers: u32,
            max_distance: Id20,
            peers: dashmap::DashMap<Id20, Vec<StoredPeer>>,
        }

        Tmp::deserialize(deserializer).map(|tmp| Self {
            self_id: tmp.self_id,
            max_remembered_peers: tmp.max_remembered_peers,
            max_distance: tmp.max_distance,
            secrets: Mutex::new(TokenSecrets::new()),
            peers_len: AtomicU32::new(tmp.peers.iter().map(|e| e.value().len() as u32).sum()),
            peers: tmp.peers,
        })
    }
}

/// The source an announce is counted by: an IPv4 address or an IPv6 /64.
fn source(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(ip) => IpAddr::V6(Ipv6Addr::from_bits(ip.to_bits() & !u128::from(u64::MAX))),
        v4 => v4,
    }
}

/// The network an announce is counted by: an IPv4 /24 or an IPv6 /48.
fn network(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V4(ip) => IpAddr::V4(Ipv4Addr::from_bits(ip.to_bits() & !0xff)),
        IpAddr::V6(ip) => IpAddr::V6(Ipv6Addr::from_bits(ip.to_bits() & !(u128::MAX >> 48))),
    }
}

/// Token of `node_id` at `ip` under `secret`: SipHash keyed by the secret.
fn token(secret: [u64; 2], ip: IpAddr, node_id: Id20) -> [u8; 4] {
    #[allow(deprecated)] // std's keyed SipHash-2-4; no new dependency
    let mut h = std::hash::SipHasher::new_with_keys(secret[0], secret[1]);
    match ip.to_canonical() {
        IpAddr::V4(ip) => h.write(&ip.octets()),
        IpAddr::V6(ip) => h.write(&ip.octets()),
    }
    h.write(&node_id.0);
    (h.finish() as u32).to_be_bytes()
}

impl PeerStore {
    pub fn new(self_id: Id20) -> Self {
        Self {
            self_id,
            max_remembered_peers: 1000,
            max_distance: Id20::from_str("00000fffffffffffffffffffffffffffffffffff").unwrap(),
            secrets: Mutex::new(TokenSecrets::new()),
            peers: dashmap::DashMap::new(),
            peers_len: AtomicU32::new(0),
        }
    }

    /// Current and previous secret, changed first when their time is up.
    fn secrets(&self) -> [[u64; 2]; 2] {
        let mut s = self.secrets.lock();
        let age = s.changed.elapsed();
        if age >= TOKEN_SECRET_PERIOD {
            s.rotate();
            if age >= 2 * TOKEN_SECRET_PERIOD {
                s.rotate();
            }
        }
        [s.current, s.previous]
    }

    /// Stateless token (BEP 5): nothing is remembered per asker, so no
    /// number of `get_peers` pushes an honest token out.
    pub fn gen_token_for(&self, node_id: Id20, addr: SocketAddr) -> [u8; 4] {
        token(self.secrets()[0], addr.ip(), node_id)
    }

    fn token_is_valid(&self, given: &[u8], node_id: Id20, addr: SocketAddr) -> bool {
        self.secrets()
            .iter()
            .any(|secret| token(*secret, addr.ip(), node_id)[..] == *given)
    }

    pub fn store_peer(&self, announce: &AnnouncePeer<ByteBufOwned>, mut addr: SocketAddr) -> bool {
        // If the info_hash in announce is too far away from us, don't store it.
        // If the token doesn't match, don't store it.
        // If we are out of capacity, drop expired announces, then the oldest.
        // Otherwise, store it.
        if announce.info_hash.distance(&self.self_id) > self.max_distance {
            trace!("peer store: info_hash too far to store");
            return false;
        }
        if !self.token_is_valid(announce.token.as_ref(), announce.id, addr) {
            trace!("peer store: token does not match this node id and address");
            return false;
        }

        if announce.implied_port == 0 {
            addr.set_port(announce.port);
        }

        let now = Utc::now();
        // One announce per source and info_hash: with `implied_port = 0`
        // the port is the sender's choice, and an IPv6 host has a whole /64
        // of addresses; either would fill the store alone. A new address
        // of a known source replaces the old.
        // The map guard is released before the store is cleaned: the
        // cleaning walks every shard.
        if let Some(mut peers) = self.peers.get_mut(&announce.info_hash)
            && let Some(s) = peers
                .iter_mut()
                .find(|s| source(s.addr.ip()) == source(addr.ip()))
        {
            s.addr = addr;
            s.time = now;
            return true;
        }
        // A source holds at most MAX_PER_SOURCE announces over all
        // info_hashes, and its network at most MAX_PER_NETWORK: a new one
        // replaces the oldest of its own source, or else of its network, so
        // one host, or one IPv6 /48 of /64s, never pushes out the announces
        // of others.
        let held = self
            .peers
            .iter()
            .flat_map(|e| {
                let info_hash = *e.key();
                let ours = e
                    .value()
                    .iter()
                    .filter(|p| network(p.addr.ip()) == network(addr.ip()));
                ours.map(|p| (p.time, info_hash, p.addr))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let mine = held
            .iter()
            .filter(|(_, _, a)| source(a.ip()) == source(addr.ip()))
            .collect::<Vec<_>>();
        let oldest = if mine.len() >= MAX_PER_SOURCE {
            mine.into_iter().min_by_key(|(time, ..)| *time)
        } else if held.len() >= MAX_PER_NETWORK {
            held.iter().min_by_key(|(time, ..)| *time)
        } else {
            None
        };
        if let Some((_, info_hash, old)) = oldest {
            self.remove(*info_hash, *old);
        } else if self.peers_len.load(std::sync::atomic::Ordering::SeqCst)
            >= self.max_remembered_peers
        {
            self.garbage_collect_peers(now);
        }
        self.peers
            .entry(announce.info_hash)
            .or_default()
            .push(StoredPeer { addr, time: now });
        self.peers_len
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        true
    }

    /// Values for a `get_peers` from `asker`: live announces of the asker's
    /// address family (BEP 32), a random sample of at most [`MAX_VALUES`].
    pub fn get_for_info_hash(&self, info_hash: Id20, asker: SocketAddr) -> Vec<CompactSocketAddr> {
        let Some(stored_peers) = self.peers.get(&info_hash) else {
            return Vec::new();
        };
        let now = Utc::now();
        stored_peers
            .iter()
            .filter(|p| now.signed_duration_since(p.time) < PEER_TTL)
            .filter(|p| p.addr.is_ipv6() == asker.is_ipv6())
            .map(|p| p.addr.into())
            .sample(&mut rand::rng(), MAX_VALUES)
    }

    /// Makes room in a full store: announces older than [`PEER_TTL`] go,
    /// and when none has expired, the oldest one does.
    fn garbage_collect_peers(&self, now: DateTime<Utc>) {
        use std::sync::atomic::Ordering::SeqCst;
        let mut removed = 0;
        self.peers.retain(|_, peers| {
            let before = peers.len();
            peers.retain(|p| now.signed_duration_since(p.time) < PEER_TTL);
            removed += (before - peers.len()) as u32;
            !peers.is_empty()
        });
        if removed == 0 {
            let oldest = self
                .peers
                .iter()
                .flat_map(|e| {
                    let info_hash = *e.key();
                    let peers = e.value().iter().map(|p| (p.time, info_hash, p.addr));
                    peers.collect::<Vec<_>>()
                })
                .min_by_key(|(time, ..)| *time);
            if let Some((_, info_hash, addr)) = oldest {
                self.remove(info_hash, addr);
            }
        }
        self.peers_len.fetch_sub(removed, SeqCst);
    }

    /// Removes the announce of `addr` under `info_hash`.
    fn remove(&self, info_hash: Id20, addr: SocketAddr) {
        let mut removed = 0;
        self.peers.remove_if_mut(&info_hash, |_, peers| {
            let before = peers.len();
            peers.retain(|p| p.addr != addr);
            removed = (before - peers.len()) as u32;
            peers.is_empty()
        });
        self.peers_len
            .fetch_sub(removed, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn announce(store: &PeerStore, info_hash: Id20, addr: SocketAddr) -> bool {
        let id = Id20::new([9; 20]);
        let token = store.gen_token_for(id, addr);
        store.store_peer(
            &AnnouncePeer {
                id,
                implied_port: 1,
                info_hash,
                port: 0,
                token: ByteBufOwned::from(&token[..]),
            },
            addr,
        )
    }

    /// Announcer `n`, each in a /24 of its own.
    fn addr(n: u16) -> SocketAddr {
        SocketAddr::from(([192, 0, n as u8, 2], 1000 + n))
    }

    fn v4_asker() -> SocketAddr {
        SocketAddr::from(([198, 51, 100, 1], 6881))
    }

    fn len(store: &PeerStore) -> u32 {
        let counted = store.peers_len.load(std::sync::atomic::Ordering::SeqCst);
        let stored: usize = store.peers.iter().map(|e| e.value().len()).sum();
        assert_eq!(counted as usize, stored);
        counted
    }

    /// DODGED: a full store keeps accepting announces. Expired ones are
    /// dropped, otherwise the oldest is evicted; an expired announce is not
    /// returned.
    #[test]
    fn full_store_drops_expired_then_oldest() {
        let key = Id20::new([0; 20]);
        let mut store = PeerStore::new(key);
        store.max_remembered_peers = 4;
        for n in 0..4 {
            assert!(announce(&store, key, addr(n)));
        }
        // A repeated announce refreshes its entry and needs no room.
        assert!(announce(&store, key, addr(0)));
        assert_eq!(len(&store), 4);

        // Nothing has expired: the oldest (1; 0 was refreshed) is evicted.
        assert!(announce(&store, key, addr(4)));
        let stored = |store: &PeerStore| {
            let mut ports = store
                .get_for_info_hash(key, v4_asker())
                .into_iter()
                .map(|a| a.0.port() - 1000)
                .collect::<Vec<_>>();
            ports.sort();
            ports
        };
        assert_eq!(stored(&store), [0, 2, 3, 4]);
        assert_eq!(len(&store), 4);

        // Two announces expire: they are not returned, and the next
        // announce to the full store removes both and nothing else.
        for peer in store.peers.get_mut(&key).unwrap().iter_mut() {
            if peer.addr == addr(2) || peer.addr == addr(3) {
                peer.time = Utc::now() - PEER_TTL - chrono::TimeDelta::seconds(1);
            }
        }
        assert_eq!(stored(&store), [0, 4]);
        let other = Id20::new([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        assert!(announce(&store, other, addr(5)));
        assert_eq!(stored(&store), [0, 4]);
        assert_eq!(len(&store), 3);
    }

    /// DODGED: one announce per IP and info_hash. A host that announces
    /// many ports (`implied_port = 0`) holds one entry, its last port.
    #[test]
    fn one_ip_holds_one_announce_per_info_hash() {
        let key = Id20::new([0; 20]);
        let store = PeerStore::new(key);
        let id = Id20::new([9; 20]);
        let from = SocketAddr::from(([192, 0, 2, 1], 6881));
        for port in 1..=500 {
            let token = store.gen_token_for(id, from);
            let announce = AnnouncePeer {
                id,
                implied_port: 0,
                info_hash: key,
                port,
                token: ByteBufOwned::from(&token[..]),
            };
            assert!(store.store_peer(&announce, from));
        }
        assert_eq!(len(&store), 1);
        let stored = store.get_for_info_hash(key, v4_asker());
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].0, SocketAddr::from(([192, 0, 2, 1], 500)));
        // Another IP and another info_hash are other entries.
        assert!(announce(&store, key, addr(2)));
        let other = Id20::new([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        assert!(announce(&store, other, from));
        assert_eq!(len(&store), 3);
    }

    /// DODGED: an IPv6 /64 is one source; an answer holds at most 32
    /// values, all of the asker's address family.
    #[test]
    fn a_slash_64_is_one_source_and_answers_are_bounded() {
        let key = Id20::new([0; 20]);
        let store = PeerStore::new(key);
        for n in 0..1000u16 {
            let ip = Ipv6Addr::new(0x2001, 0xdb8, 0, 7, n, n, n, n);
            assert!(announce(&store, key, SocketAddr::from((ip, 6881))));
        }
        assert_eq!(len(&store), 1);
        let v6_asker = SocketAddr::from((Ipv6Addr::new(0x2001, 0xdb8, 1, 0, 0, 0, 0, 1), 6881));
        assert_eq!(store.get_for_info_hash(key, v6_asker).len(), 1);
        assert!(store.get_for_info_hash(key, v4_asker()).is_empty());

        for n in 0..100 {
            assert!(announce(&store, key, addr(n)));
        }
        assert_eq!(len(&store), 101);
        let values = store.get_for_info_hash(key, v4_asker());
        assert_eq!(values.len(), MAX_VALUES);
        assert!(values.iter().all(|v| v.0.is_ipv4()));
        assert_eq!(store.get_for_info_hash(key, v6_asker).len(), 1);
    }

    /// DODGED: one source holds at most MAX_PER_SOURCE announces over all
    /// info_hashes. A host announcing a thousand keys to a store with an
    /// honest announce keeps its own newest 16 and evicts nothing else.
    #[test]
    fn one_source_cannot_evict_others_across_info_hashes() {
        let key = Id20::new([0; 20]);
        let store = PeerStore::new(key);
        assert!(announce(&store, key, addr(1)));
        let attacker = SocketAddr::from(([203, 0, 113, 5], 6881));
        for n in 0..1000u16 {
            let [a, b] = n.to_be_bytes();
            let mut bytes = [0; 20];
            bytes[18] = a;
            bytes[19] = b;
            bytes[17] = 1; // never the honest key
            assert!(announce(&store, Id20::new(bytes), attacker));
        }
        assert_eq!(store.get_for_info_hash(key, v4_asker()).len(), 1);
        let held: usize = store
            .peers
            .iter()
            .map(|e| e.value().iter().filter(|p| p.addr == attacker).count())
            .sum();
        assert_eq!(held, MAX_PER_SOURCE);
        assert_eq!(len(&store), 1 + MAX_PER_SOURCE as u32);
    }

    /// DODGED: one network (an IPv6 /48 of 65 536 sources, or an IPv4 /24)
    /// holds at most MAX_PER_NETWORK announces over all info_hashes. A
    /// thousand announces from different /64s of one /48 under different
    /// keys leave an honest announce in place.
    #[test]
    fn one_network_cannot_evict_others_across_info_hashes() {
        let key = Id20::new([0; 20]);
        let store = PeerStore::new(key);
        assert!(announce(&store, key, addr(1)));
        let attacker =
            |n: u16| SocketAddr::from((Ipv6Addr::new(0x2001, 0xdb8, 7, n, 0, 0, 0, 1), 6881));
        for n in 0..1000u16 {
            let [a, b] = n.to_be_bytes();
            let mut bytes = [0; 20];
            bytes[17] = 1; // never the honest key
            bytes[18] = a;
            bytes[19] = b;
            assert!(announce(&store, Id20::new(bytes), attacker(n)));
        }
        assert_eq!(store.get_for_info_hash(key, v4_asker()).len(), 1);
        assert_eq!(len(&store), 1 + MAX_PER_NETWORK as u32);
        // The newest of the network are the ones kept.
        let newest = Id20::new([
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0x03, 0xe7,
        ]);
        let v6_asker = SocketAddr::from((Ipv6Addr::new(0x2001, 0xdb8, 1, 0, 0, 0, 0, 1), 6881));
        assert_eq!(store.get_for_info_hash(newest, v6_asker).len(), 1);
    }

    /// DODGED: tokens are stateless. Any number of other askers leaves an
    /// earlier token valid; a token is bound to its IP and node id and
    /// lives two secret periods.
    #[test]
    fn tokens_survive_floods_and_expire_with_their_secret() {
        let key = Id20::new([0; 20]);
        let store = PeerStore::new(key);
        let id = Id20::new([9; 20]);
        let honest = SocketAddr::from(([192, 0, 2, 1], 6881));
        let first = store.gen_token_for(id, honest);
        for n in 0..10_000u32 {
            let [a, b, c, d] = n.to_be_bytes();
            store.gen_token_for(Id20::new([a; 20]), SocketAddr::from(([10, b, c, d], 6881)));
        }
        assert!(store.token_is_valid(&first, id, honest));
        // The port is not part of the token, the IP and the node id are.
        assert!(store.token_is_valid(&first, id, SocketAddr::from(([192, 0, 2, 1], 7000))));
        assert!(!store.token_is_valid(&first, id, SocketAddr::from(([192, 0, 2, 2], 6881))));
        assert!(!store.token_is_valid(&first, Id20::new([8; 20]), honest));

        // Accepted under the previous secret, refused after two changes.
        store.secrets.lock().rotate();
        assert!(store.token_is_valid(&first, id, honest));
        store.secrets.lock().rotate();
        assert!(!store.token_is_valid(&first, id, honest));
        let fresh = store.gen_token_for(id, honest);
        assert!(store.token_is_valid(&fresh, id, honest));
    }
}
