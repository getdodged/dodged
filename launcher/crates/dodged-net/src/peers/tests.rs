//! Tests of the directory: its limits, the three requests over real
//! connections on loopback, and `find`. The whole path, with sessions and a
//! download, is in `net_role::tests::peers`.

use std::net::Ipv4Addr;

use iroh::{
    endpoint::{presets, ReadError, ReadToEndError},
    protocol::Router,
    RelayMap, RelayMode, SecretKey,
};

use super::*;
use crate::{
    discovery::WhoamiRecord, serve::REQUESTS_PER_MINUTE, whoami_responder, MainlineBackend,
};

const KEEP: Duration = Duration::from_secs(600);
const ROOT: [u8; 32] = [9; 32];

fn key(seed: u8) -> SecretKey {
    SecretKey::from_bytes(&[seed; 32])
}

fn id(seed: u8) -> [u8; 32] {
    *key(seed).public().as_bytes()
}

/// The record of key `seed` with `relay`, signed by key `signer`.
fn signed_by(seed: u8, signer: u8, expires: u64, relay: Option<&str>) -> Vec<u8> {
    let record = proto::Record {
        endpoint_id: id(seed),
        expires,
        tip_wallet: Some([seed; 32]),
        relay_url: relay.map(String::from),
    }
    .encode();
    let signature = key(signer).sign(&proto::signed_message(&record));
    proto::signed(&record, &signature.to_bytes())
}

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

/// Registers the one-byte "record" `[seed]` of key `seed` for `root` from
/// `from`; whether the root was taken.
fn add(directory: &Directory, root: [u8; 32], seed: u8, from: &str, now: Instant) -> bool {
    directory.register(&[root], id(seed), &[seed], ip(from), KEEP, now)
}

/// The `index`-th of the roots a test registers many of.
fn numbered(index: u32) -> [u8; 32] {
    let mut root = [0; 32];
    root[..4].copy_from_slice(&index.to_le_bytes());
    root
}

/// The seeds of all records of `root`, oldest first.
fn kept(directory: &Directory, root: [u8; 32]) -> Vec<u8> {
    let state = directory.0.lock().unwrap();
    let entries = state.roots.get(&root).into_iter().flatten();
    entries.map(|entry| entry.signed[0]).collect()
}

/// A record lives for its time and is named only for its roots; a root
/// without a live record is not announced.
#[test]
fn records_expire_and_belong_to_their_roots() {
    let (directory, now) = (Directory::default(), Instant::now());
    let (a, b, c) = ([1; 32], [2; 32], [3; 32]);
    directory.register(&[a, b], id(1), &[1], ip("8.8.8.1"), KEEP, now);
    directory.register(&[b], id(2), &[2], ip("8.8.9.1"), 2 * KEEP, now);
    assert_eq!(directory.find(&a, now), [[1]]);
    let mut both = directory.find(&b, now);
    both.sort();
    assert_eq!(both, [[1], [2]]);
    assert!(directory.find(&c, now).is_empty());
    let mut roots = directory.roots(now);
    roots.sort();
    assert_eq!(roots, [a, b]);

    let later = now + KEEP;
    assert!(directory.find(&a, later).is_empty(), "expired");
    assert_eq!(directory.find(&b, later), [[2]]);
    assert_eq!(directory.roots(later), [b]);
    assert!(directory.roots(now + 2 * KEEP).is_empty());
    assert!(directory.0.lock().unwrap().roots.is_empty());
}

/// Two records per root from one IPv4 /24 or IPv6 /48; a further record of
/// the network is not taken while theirs live, other networks and other
/// roots keep theirs. A node that registers again keeps its place.
#[test]
fn records_of_one_network_are_limited() {
    let (directory, now) = (Directory::default(), Instant::now());
    let other = [8; 32];
    add(&directory, other, 1, "8.8.8.1", now);
    for (seed, from) in [
        (1, "8.8.8.1"),
        (2, "8.8.8.2"),
        (3, "8.8.8.3"),
        (4, "8.8.9.1"),
    ] {
        add(&directory, ROOT, seed, from, now);
    }
    assert_eq!(kept(&directory, ROOT), [1, 2, 4], "the third of the /24");
    // An IPv4 source seen through a dual-stack socket is the same network.
    add(&directory, ROOT, 5, "::ffff:8.8.8.9", now);
    assert_eq!(kept(&directory, ROOT), [1, 2, 4]);
    for (seed, from) in [
        (6, "2a00:1450:1::1"),
        (7, "2a00:1450:1:ffff::1"),
        (8, "2a00:1450:1:2::1"),
        (9, "2a00:1450:2::1"),
    ] {
        add(&directory, ROOT, seed, from, now);
    }
    assert_eq!(kept(&directory, ROOT), [1, 2, 4, 6, 7, 9], "a /48");

    // The same node again: one record, in its place.
    let later = now + KEEP / 2;
    add(&directory, ROOT, 2, "8.8.8.7", later);
    add(&directory, ROOT, 3, "8.8.8.3", later);
    assert_eq!(kept(&directory, ROOT), [1, 2, 4, 6, 7, 9]);
    // A node that moved to another network takes its record along, and the
    // place it left in its network is free.
    add(&directory, ROOT, 1, "9.9.9.9", later);
    add(&directory, ROOT, 3, "8.8.8.3", later);
    assert_eq!(kept(&directory, ROOT), [1, 2, 4, 6, 7, 9, 3]);
    assert_eq!(kept(&directory, other), [1]);
    // When the records of the network expire, a new one is taken.
    add(&directory, ROOT, 29, "8.8.9.2", now + KEEP);
    assert_eq!(kept(&directory, ROOT), [1, 2, 3, 29]);
}

/// 33 networks re-announce two records each, again and again: 66 records
/// for 64 places. The honest record registered before them keeps its
/// place by registering again, and none of theirs pushes it out.
#[test]
fn re_announcing_networks_leave_an_honest_record() {
    let (directory, now) = (Directory::default(), Instant::now());
    add(&directory, ROOT, 1, "7.7.7.7", now);
    for round in 0..5u64 {
        let at = now + Duration::from_secs(round * 120);
        add(&directory, ROOT, 1, "7.7.7.7", at);
        for network in 0..33u8 {
            for host in 0..2u8 {
                let seed = 10 + 2 * network + host;
                let from = Ipv4Addr::new(9, network, 0, 1 + host).into();
                directory.register(&[ROOT], id(seed), &[seed], from, KEEP, at);
            }
        }
        let held = kept(&directory, ROOT);
        assert_eq!(held.len(), RECORDS_PER_ROOT, "{round}");
        assert_eq!(held[0], 1, "{round}");
    }
}

/// 64 records per root: a further one is not taken while they live. `Find`
/// names 32 of them at random.
#[test]
fn records_of_a_root_are_bounded() {
    let (directory, now) = (Directory::default(), Instant::now());
    for seed in 0..=RECORDS_PER_ROOT as u8 {
        let from = Ipv4Addr::new(9, seed, 0, 1).to_string();
        add(&directory, ROOT, seed, &from, now);
    }
    let all = (0..RECORDS_PER_ROOT as u8).collect::<Vec<_>>();
    assert_eq!(kept(&directory, ROOT), all, "the 65th is not taken");
    let mut named = std::collections::BTreeSet::new();
    for _ in 0..8 {
        let found = directory.find(&ROOT, now);
        assert_eq!(found.len(), proto::MAX_RECORDS);
        named.extend(found);
    }
    assert!(
        named.len() > proto::MAX_RECORDS,
        "not the same 32 every time"
    );
}

/// One network — a /24 — stands under 200 roots at most, whatever its
/// keys and addresses: thousands of random roots from it push out no root
/// of another network.
#[test]
fn one_network_cannot_push_out_the_roots_of_another() {
    let (directory, now) = (Directory::default(), Instant::now());
    let honest = (0..10).map(numbered).collect::<Vec<_>>();
    assert!(directory.register(&honest, id(1), &[1], ip("8.8.8.1"), KEEP, now));
    let junk = (1000..6000).map(numbered).collect::<Vec<_>>();
    for (turn, roots) in junk.chunks(MAX_ROOTS).enumerate() {
        let (seed, at) = (turn as u8, now + Duration::from_secs(turn as u64));
        let from = Ipv4Addr::new(9, 9, 9, seed).into();
        let taken = directory.register(roots, id(seed), &[seed], from, KEEP, at);
        assert_eq!(taken, turn * MAX_ROOTS < ROOTS_PER_NETWORK, "{turn}");
        // Other roots from another /24: one more network.
        let others = roots.iter().map(|root| [root[0], root[1], 1].repeat(11));
        let others = others.map(|root| root[..32].try_into().unwrap());
        let others = others.collect::<Vec<[u8; 32]>>();
        let from = Ipv4Addr::new(9, 9, 10, seed).into();
        directory.register(&others, id(seed), &[seed], from, KEEP, at);
    }
    for root in &honest {
        assert_eq!(directory.find(root, now), [[1]]);
    }
    let held = directory.0.lock().unwrap().roots.len();
    assert_eq!(held, honest.len() + 2 * ROOTS_PER_NETWORK);
}

/// A network at its 200 roots registers again under each of them, also
/// with another of its nodes; a further root is taken only after earlier
/// records of the network expired.
#[test]
fn a_network_at_its_limit_refreshes_its_roots() {
    let (directory, now) = (Directory::default(), Instant::now());
    let roots = (0..ROOTS_PER_NETWORK as u32)
        .map(numbered)
        .collect::<Vec<_>>();
    assert!(directory.register(&roots, id(1), &[1], ip("8.8.8.1"), KEEP, now));
    let further = numbered(5000);
    assert!(!add(&directory, further, 1, "8.8.8.1", now), "the 201st");
    assert!(!add(&directory, further, 2, "8.8.8.2", now), "one network");
    assert!(directory.find(&further, now).is_empty());
    let later = now + KEEP / 2;
    assert!(directory.register(&roots, id(1), &[1], ip("8.8.8.1"), KEEP, later));
    assert!(directory.register(&roots, id(2), &[2], ip("8.8.8.2"), KEEP, later));
    assert!(roots.iter().all(|root| kept(&directory, *root) == [1, 2]));
    // A request with a root beyond the limit still refreshes the others.
    let mixed = [further, roots[0]];
    assert!(directory.register(&mixed, id(1), &[1], ip("8.8.8.1"), KEEP, later));
    assert_eq!(kept(&directory, roots[0]), [1, 2], "its place");
    assert!(directory.find(&further, later).is_empty());
    assert!(add(&directory, further, 3, "8.8.9.1", later), "another one");
    // The records of the network under one of its roots expire.
    add(&directory, numbered(6000), 4, "7.7.7.7", now);
    add(&directory, roots[1], 4, "7.7.7.7", later + KEEP);
    assert_eq!(kept(&directory, roots[1]), [4]);
    assert!(add(&directory, numbered(5001), 1, "8.8.8.1", later + KEEP));
}

/// A full directory of 1000 roots. The network 9.0.0.0/24 stands under 200
/// (roots 0 to 199, registered in this order), four networks under 199
/// each, single roots of other networks fill the rest. The first `shared`
/// roots of the crowded network are also roots of the second one.
fn full(shared: u32, now: Instant) -> Directory {
    let directory = Directory::default();
    let at = |index: u32| now + Duration::from_millis(index.into());
    for index in 0..ROOTS_PER_NETWORK as u32 {
        assert!(add(&directory, numbered(index), 1, "9.0.0.1", at(index)));
    }
    for network in 1..=4u8 {
        let from = Ipv4Addr::new(9, 0, network, 1).to_string();
        for index in 0..ROOTS_PER_NETWORK as u32 - 1 {
            let own = u32::from(network) * 1000 + index;
            let root = if network == 1 && index < shared {
                index
            } else {
                own
            };
            assert!(add(&directory, numbered(root), 1 + network, &from, now));
        }
    }
    for index in 0..4 + shared {
        let from = Ipv4Addr::new(10, index as u8, 0, 1).to_string();
        assert!(add(&directory, numbered(9000 + index), 9, &from, now));
    }
    assert_eq!(directory.0.lock().unwrap().roots.len(), MAX_DIRECTORY_ROOTS);
    directory
}

/// A new root of a small network is taken by a full directory: the network
/// with the most roots loses its oldest records until one of its roots is
/// empty and goes. A root it shares with another network stays, with the
/// record of the other.
#[test]
fn a_full_directory_takes_a_root_from_the_most_crowded_network() {
    let now = Instant::now();
    let directory = full(1, now);
    let new = numbered(5000);
    assert!(add(&directory, new, 20, "11.0.0.1", now + KEEP / 2));
    assert_eq!(kept(&directory, new), [20]);
    assert_eq!(kept(&directory, numbered(0)), [2], "shared: it stays");
    assert!(kept(&directory, numbered(1)).is_empty(), "the oldest went");
    assert_eq!(kept(&directory, numbered(2)), [1]);
    let state = directory.0.lock().unwrap();
    assert_eq!(state.roots.len(), MAX_DIRECTORY_ROOTS);
    assert!(!state.roots.contains_key(&numbered(1)));
}

/// The crowded network loses 64 records at most for one new root: when
/// none of them was the last of its root, the new root is not taken.
#[test]
fn a_full_directory_gives_up_after_64_records() {
    let now = Instant::now();
    let directory = full(EVICTED_FOR_A_ROOT as u32, now);
    let new = numbered(5000);
    assert!(!add(&directory, new, 20, "11.0.0.1", now + KEEP / 2));
    assert!(kept(&directory, new).is_empty());
    for index in 0..EVICTED_FOR_A_ROOT as u32 {
        assert_eq!(kept(&directory, numbered(index)), [2], "{index}");
    }
    assert_eq!(kept(&directory, numbered(EVICTED_FOR_A_ROOT as u32)), [1]);
    let state = directory.0.lock().unwrap();
    assert_eq!(state.roots.len(), MAX_DIRECTORY_ROOTS);
    assert!(!state.roots.contains_key(&new));
}

/// The network of the honest record is the most crowded of a full
/// directory. The honest record registered first and refreshed since is
/// the newest of its network: a new root takes the place of an older one.
#[test]
fn a_refreshed_record_is_the_newest_of_its_network() {
    let now = Instant::now();
    let directory = Directory::default();
    let at = |index: u32| now + Duration::from_millis(index.into());
    add(&directory, numbered(0), 1, "9.0.0.1", now);
    for index in 1..ROOTS_PER_NETWORK as u32 {
        add(&directory, numbered(index), 2, "9.0.0.2", at(index));
    }
    for network in 1..=4u8 {
        let from = Ipv4Addr::new(9, 0, network, 1).to_string();
        for index in 0..ROOTS_PER_NETWORK as u32 - 1 {
            let root = numbered(u32::from(network) * 1000 + index);
            assert!(add(&directory, root, 2 + network, &from, now));
        }
    }
    for index in 0..4 {
        let from = Ipv4Addr::new(10, index, 0, 1).to_string();
        let root = numbered(9000 + u32::from(index));
        assert!(add(&directory, root, 9, &from, now));
    }
    assert_eq!(directory.0.lock().unwrap().roots.len(), MAX_DIRECTORY_ROOTS);
    let later = now + KEEP / 2;
    add(&directory, numbered(0), 1, "9.0.0.1", later);
    assert!(add(&directory, numbered(5000), 20, "11.0.0.1", later));
    assert_eq!(kept(&directory, numbered(0)), [1], "the honest one stays");
    assert!(kept(&directory, numbered(1)).is_empty(), "the oldest went");
}

/// One probe per minute for an IPv4 address or an IPv6 /64, within a
/// bounded table of sources ([`SourceLimiter`]): a new source is still
/// admitted when the table is full.
#[test]
fn probes_are_limited_per_source() {
    const MINUTE: Duration = Duration::from_secs(60);
    let (directory, now) = (Directory::default(), Instant::now());
    let ip = |text: &str| text.parse::<IpAddr>().unwrap();
    assert!(directory.admit_probe(ip("8.8.8.8"), now));
    assert!(!directory.admit_probe(ip("8.8.8.8"), now + MINUTE / 2));
    assert!(!directory.admit_probe(ip("::ffff:8.8.8.8"), now + MINUTE / 2));
    assert!(directory.admit_probe(ip("8.8.8.9"), now));
    assert!(directory.admit_probe(ip("2a00:1450::1"), now));
    assert!(!directory.admit_probe(ip("2a00:1450::2"), now), "one /64");
    assert!(directory.admit_probe(ip("2a00:1450:0:1::1"), now));
    assert!(directory.admit_probe(ip("8.8.8.8"), now + MINUTE));

    let directory = Directory::default();
    let source = |index: u32| IpAddr::from(Ipv4Addr::from(0x0900_0000 + index));
    for index in 0..SourceLimiter::ENTRIES as u32 {
        assert!(directory.admit_probe(source(index), now));
    }
    let later = now + Duration::from_secs(1);
    assert!(!directory.admit_probe(source(1), later), "known and recent");
    assert!(directory.admit_probe(ip("8.8.4.4"), later), "a full table");
    let probes = directory.0.lock().unwrap().probes.len();
    assert_eq!(probes, SourceLimiter::ENTRIES);
}

/// An endpoint with key `seed`: without a relay, or on the local test relay
/// `relays`, there without an IP transport unless `direct`. Its only socket
/// is on loopback: on a host with several interfaces iroh would move the
/// path to another of its addresses, and the open node would see that one.
async fn endpoint(seed: u8, relays: Option<&RelayMap>, direct: bool) -> Result<Endpoint> {
    let builder = Endpoint::builder(presets::Minimal)
        .secret_key(key(seed))
        .clear_address_lookup()
        .clear_ip_transports();
    let builder = match direct {
        true => builder.bind_addr((Ipv4Addr::LOCALHOST, 0))?,
        false => builder,
    };
    let Some(relays) = relays else {
        let builder = builder.relay_mode(RelayMode::Disabled);
        return Ok(builder.clear_relay_transports().bind().await?);
    };
    let builder = builder
        .relay_mode(RelayMode::Custom(relays.clone()))
        .ca_tls_config(iroh::tls::CaTlsConfig::insecure_skip_verify());
    let endpoint = builder.bind().await?;
    timeout(Duration::from_secs(20), endpoint.online()).await?;
    Ok(endpoint)
}

/// An open node on `endpoint` and its directory.
fn open_node(endpoint: Endpoint) -> (Router, Arc<Directory>) {
    let directory = Arc::<Directory>::default();
    let router = Router::builder(endpoint)
        .accept(PEERS_ALPN, PeersProtocol::new(directory.clone()))
        .spawn();
    (router, directory)
}

fn loopback(endpoint: &Endpoint) -> EndpointAddr {
    let bound = endpoint.bound_sockets();
    let port = bound
        .iter()
        .find(|addr| addr.is_ipv4())
        .expect("ipv4")
        .port();
    EndpointAddr::new(endpoint.id()).with_ip_addr((Ipv4Addr::LOCALHOST, port).into())
}

/// The answer to the bytes `request` on a stream of its own: the response,
/// or the code the open node reset the stream with.
async fn raw(connection: &Connection, request: &[u8]) -> Result<Response, u64> {
    let (mut send, mut recv) = connection.open_bi().await.expect("a stream");
    send.write_all(request).await.expect("written");
    send.finish().expect("finished");
    match recv.read_to_end(MAX_RESPONSE_BYTES + 2).await {
        Ok(bytes) => Ok(Response::decode(&bytes[2..]).expect("a response")),
        Err(ReadToEndError::Read(ReadError::Reset(code))) => Err(code.into_inner()),
        Err(error) => panic!("{error}"),
    }
}

/// `Register` takes only the record of the connection's own key, signed by
/// it and not expired; `Find` names the live records of the root and of no
/// other; a record leaves at its `expires`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_own_record_is_registered() -> Result<()> {
    let (node, _) = open_node(endpoint(100, None, true).await?);
    let seeder = endpoint(1, None, true).await?;
    let connection = open(&seeder, loopback(node.endpoint()), PEERS_ALPN).await?;
    let now = unix_now();
    let register = |record: Vec<u8>| {
        let roots = vec![ROOT, [8; 32]];
        let connection = connection.clone();
        async move { exchange(&connection, &Request::Register { roots, record }).await }
    };
    let found = |root: [u8; 32]| {
        let connection = connection.clone();
        async move { exchange(&connection, &Request::Find { root }).await }
    };
    let refused = Response::Registered { ok: false };
    for (case, record) in [
        (
            "the record of another node",
            signed_by(2, 2, now + 600, None),
        ),
        ("signed by another key", signed_by(1, 2, now + 600, None)),
        ("expired", signed_by(1, 1, now, None)),
        ("too far ahead", signed_by(1, 1, now + 3700, None)),
        ("not a record", vec![1; 80]),
    ] {
        assert_eq!(register(record).await?, refused, "{case}");
    }
    let nobody = Response::Peers { records: vec![] };
    assert_eq!(found(ROOT).await?, nobody);

    let short = signed_by(1, 1, now + 2, None);
    assert_eq!(
        register(short.clone()).await?,
        Response::Registered { ok: true }
    );
    assert_eq!(
        found(ROOT).await?,
        Response::Peers {
            records: vec![short]
        }
    );
    let own = signed_by(1, 1, now + 600, Some("https://relay.example./"));
    assert_eq!(
        register(own.clone()).await?,
        Response::Registered { ok: true }
    );
    tokio::time::sleep(Duration::from_millis(2200)).await;
    let named = Response::Peers { records: vec![own] };
    assert_eq!(
        found(ROOT).await?,
        named,
        "one record of the node, the later"
    );
    assert_eq!(found([8; 32]).await?, named);
    assert_eq!(found([7; 32]).await?, nobody, "another root");

    // A record that lives two seconds leaves after them.
    let other = endpoint(3, None, true).await?;
    let connection = open(&other, loopback(node.endpoint()), PEERS_ALPN).await?;
    let (roots, record) = (vec![[6; 32]], signed_by(3, 3, unix_now() + 2, None));
    let asked = exchange(&connection, &Request::Register { roots, record }).await?;
    assert_eq!(asked, Response::Registered { ok: true });
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert_eq!(found([6; 32]).await?, nobody, "expired");
    seeder.close().await;
    other.close().await;
    node.shutdown().await?;
    Ok(())
}

/// A connection gets 16 answers a minute, then resets with "busy"; what is
/// not a request of `peers/1` is reset with "request".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_are_limited_per_connection() -> Result<()> {
    let (node, _) = open_node(endpoint(100, None, true).await?);
    let client = endpoint(1, None, true).await?;
    let connection = open(&client, loopback(node.endpoint()), PEERS_ALPN).await?;
    let find = proto::frame(&Request::Find { root: ROOT }.encode());
    let unknown_kind = [0xa1, 0x01, 0x09];
    for (case, request) in [
        ("not CBOR", proto::frame(&[0xff])),
        ("an unknown kind", proto::frame(&unknown_kind)),
        (
            "a response",
            proto::frame(&Response::Probed { ok: true }.encode()),
        ),
        (
            "longer than a request",
            (MAX_REQUEST_BYTES as u16 + 1).to_le_bytes().to_vec(),
        ),
        ("cut short", find[..find.len() - 1].to_vec()),
    ] {
        assert_eq!(
            raw(&connection, &request).await,
            Err(RESET_REQUEST.into()),
            "{case}"
        );
    }
    for _ in 5..REQUESTS_PER_MINUTE {
        assert!(raw(&connection, &find).await.is_ok());
    }
    assert_eq!(raw(&connection, &find).await, Err(RESET_BUSY.into()));
    assert_eq!(raw(&connection, &find).await, Err(RESET_BUSY.into()));
    // Another connection has its own budget.
    let connection = open(&client, loopback(node.endpoint()), PEERS_ALPN).await?;
    assert!(raw(&connection, &find).await.is_ok());
    client.close().await;
    node.shutdown().await?;
    Ok(())
}

/// A DHT socket on loopback that answers `DGWHO1` as key `seed`.
async fn dht_socket(seed: u8) -> Result<MainlineBackend> {
    let listen = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0);
    let dead = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 1);
    let addrs = [SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 4000)];
    let whoami =
        whoami_responder(move |nonce| Some(crate::discovery::tests::answer(seed, &addrs, nonce)));
    MainlineBackend::bind(listen, &[dead], Some(whoami)).await
}

/// `Probe` is true when the DHT port of the asker answers `DGWHO1` with its
/// own key, and false for a silent port and for the answer of another key.
/// The datagram goes to the address of the connection. The limit per source
/// is `probes_are_limited_per_source`: loopback, this host, is not limited.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_tells_whether_the_dht_port_answers() -> Result<()> {
    let asker = endpoint(7, None, true).await?;
    let (own, foreign) = (dht_socket(7).await?, dht_socket(8).await?);
    let silent = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = |dht: &MainlineBackend| dht.listen_addr().port();
    for (case, dht_port, open) in [
        ("the own key answers", port(&own), true),
        ("another key answers", port(&foreign), false),
        ("a silent port", silent.local_addr()?.port(), false),
    ] {
        let (node, _) = open_node(endpoint(100, None, true).await?);
        let addr = loopback(node.endpoint());
        let probed = ask(&asker, addr, Request::Probe { dht_port }).await?;
        assert_eq!(probed, Response::Probed { ok: open }, "{case}");
        node.shutdown().await?;
    }
    asker.close().await;
    Ok(())
}

/// A connection without a direct path has no address to probe: the answer
/// is false although the DHT port answers, and no datagram is sent. Nor
/// does it register a record.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_over_a_relay_is_false() -> Result<()> {
    let (relays, relay_url, _relay) = iroh::test_utils::run_relay_server().await?;
    let (node, directory) = open_node(endpoint(100, Some(&relays), true).await?);
    let asker = endpoint(7, Some(&relays), false).await?;
    let own = dht_socket(7).await?;
    let addr = EndpointAddr::new(node.endpoint().id()).with_relay_url(relay_url);
    let connection = open(&asker, addr, PEERS_ALPN).await?;
    assert_eq!(direct_ip(&connection), None, "the path is the relay");
    let dht_port = own.listen_addr().port();
    let probed = exchange(&connection, &Request::Probe { dht_port }).await?;
    assert_eq!(probed, Response::Probed { ok: false });
    assert!(directory.0.lock().unwrap().probes.is_empty());
    // Nor a network to bound its records: a record is not taken over the relay.
    let roots = vec![ROOT];
    let record = signed_by(7, 7, unix_now() + 600, None);
    let asked = exchange(&connection, &Request::Register { roots, record }).await?;
    assert_eq!(asked, Response::Registered { ok: false });
    assert!(directory.0.lock().unwrap().roots.is_empty());
    asker.close().await;
    node.shutdown().await?;
    Ok(())
}

/// A connection that began through the relay and moved to a direct path
/// counts as direct: the record is registered from its network, and the
/// probe reaches the DHT port. (On loopback the path is direct before the
/// first request: the wait of `direct_path` itself is not measured here.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_that_became_direct_counts_as_direct() -> Result<()> {
    let (relays, relay_url, _relay) = iroh::test_utils::run_relay_server().await?;
    let (node, directory) = open_node(endpoint(100, Some(&relays), true).await?);
    let asker = endpoint(7, Some(&relays), true).await?;
    let own = dht_socket(7).await?;
    let addr = EndpointAddr::new(node.endpoint().id()).with_relay_url(relay_url);
    let connection = open(&asker, addr, PEERS_ALPN).await?;
    let roots = vec![ROOT];
    let record = signed_by(7, 7, unix_now() + 600, None);
    let asked = exchange(&connection, &Request::Register { roots, record }).await?;
    assert_eq!(asked, Response::Registered { ok: true });
    let loopback = network(Ipv4Addr::LOCALHOST.into());
    assert_eq!(
        directory.0.lock().unwrap().roots[&ROOT][0].network,
        loopback
    );
    let dht_port = own.listen_addr().port();
    let probed = exchange(&connection, &Request::Probe { dht_port }).await?;
    assert_eq!(probed, Response::Probed { ok: true });
    asker.close().await;
    node.shutdown().await?;
    Ok(())
}

/// A downloader takes from `Find` the records that verify and name a relay
/// of its own list, as providers without an address; never the node it
/// asked, a record with a bad signature or one whose relay it did not
/// choose.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn find_takes_verified_records_with_an_own_relay() -> Result<()> {
    let (node, directory) = open_node(endpoint(100, None, true).await?);
    let (now, expires) = (Instant::now(), unix_now() + 600);
    let relay = "https://relay.example./";
    let mut forged = signed_by(4, 4, expires, Some(relay));
    *forged.last_mut().unwrap() ^= 1;
    for (seed, record) in [
        (1, signed_by(1, 1, expires, Some(relay))),
        (2, signed_by(2, 2, expires, Some("https://other.example./"))),
        (3, signed_by(3, 3, expires, None)),
        (4, forged),
        (5, signed_by(5, 5, unix_now() - 1, Some(relay))),
        (100, signed_by(100, 100, expires, Some(relay))),
    ] {
        let from = Ipv4Addr::new(9, seed, 0, 1).into();
        directory.register(&[ROOT], id(seed), &record, from, KEEP, now);
    }
    let asked = loopback(node.endpoint());
    let confirmed = [Provider {
        record: WhoamiRecord {
            endpoint_id: id(100),
            nonce: [0; 16],
            addrs: asked.ip_addrs().copied().collect(),
            tip_wallet: None,
            relay_url: None,
        },
        responder: SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 6881),
    }];
    let client = endpoint(50, None, true).await?;
    let ours: Vec<RelayUrl> = vec![relay.parse()?];
    let found = find(&client, &ours, &confirmed, ROOT).await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].record.endpoint_id, id(1));
    assert_eq!(found[0].record.tip_wallet, Some([1; 32]));
    for addr in [found[0].responder_addr(&ours), found[0].full_addr(&ours)] {
        let addr = addr.expect("reached through the relay");
        assert_eq!(addr.ip_addrs().count(), 0);
        assert_eq!(addr.relay_urls().collect::<Vec<_>>(), [&ours[0]]);
    }
    assert!(found[0].full_addr(&[]).is_none(), "nothing to connect to");
    assert!(find(&client, &[], &confirmed, ROOT).await.is_empty());
    assert!(find(&client, &ours, &confirmed, [8; 32]).await.is_empty());
    assert!(
        find(&client, &ours, &[], ROOT).await.is_empty(),
        "nobody to ask"
    );
    client.close().await;
    node.shutdown().await?;
    Ok(())
}

/// A seeder and a downloader that see the same open nodes of a root, each in
/// its own random order, choose the same first two — the first of the root's
/// order — so a record registered at three nodes is found by a downloader
/// that asks four, however many nodes announce the root. The other places
/// go to the nodes as they came.
#[test]
fn seeder_and_downloader_choose_the_same_first_nodes() {
    let node = |seed: u8| Provider {
        record: WhoamiRecord {
            endpoint_id: id(seed),
            nonce: [0; 16],
            addrs: Vec::new(),
            tip_wallet: None,
            relay_url: None,
        },
        responder: SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 6881),
    };
    let ids = |nodes: &[Provider]| {
        let ids = nodes.iter().map(|node| node.record.endpoint_id);
        ids.collect::<Vec<_>>()
    };
    let nodes = (1..=16).map(node).collect::<Vec<_>>();
    let mut order = ids(&nodes);
    order.sort_by_key(|node| proto::order_key(&ROOT, node));
    let first = &order[..ORDERED_NODES];
    for turn in 0..nodes.len() {
        let mut seen = nodes.clone();
        seen.rotate_left(turn);
        let registered = ids(&choose(&ROOT, seen.clone(), REGISTER_AT));
        seen.reverse();
        let asked = ids(&choose(&ROOT, seen.clone(), NODES_PER_FIND));
        assert_eq!(
            (registered.len(), asked.len()),
            (REGISTER_AT, NODES_PER_FIND)
        );
        for node in first {
            assert!(registered.contains(node) && asked.contains(node));
        }
        let came = ids(&seen);
        let others = came.iter().filter(|node| !first.contains(node));
        let others = others.take(NODES_PER_FIND - ORDERED_NODES).copied();
        assert_eq!(asked[ORDERED_NODES..], others.collect::<Vec<_>>());
    }
    // Another root has another order: its first nodes are not these two.
    let mut other = ids(&nodes);
    other.sort_by_key(|node| proto::order_key(&[8; 32], node));
    assert_ne!(other[..ORDERED_NODES], order[..ORDERED_NODES]);
    // Fewer nodes than places, and none.
    assert_eq!(ids(&choose(&ROOT, nodes[..1].to_vec(), 3)), [id(1)]);
    assert!(choose(&ROOT, Vec::new(), 3).is_empty());
}

/// One open node decides nothing about another: its state changes only
/// when two nodes in different networks give the same answer and no two
/// such nodes give the opposite one.
#[test]
fn two_open_nodes_in_different_networks_decide() {
    let net = |text: &str| network(text.parse().unwrap());
    let (a, same, b) = (net("8.8.8.1"), net("8.8.8.200"), net("8.8.9.1"));
    let (c, d) = (net("2a00:1450:1::1"), net("2a00:1450:2::1"));
    assert_eq!(agreed(&[]), None);
    for open in [true, false] {
        assert_eq!(agreed(&[(open, a), (open, b)]), Some(open));
        assert_eq!(agreed(&[(open, c), (open, d)]), Some(open));
        assert_eq!(agreed(&[(open, a), (open, same)]), None, "one network");
        assert_eq!(agreed(&[(open, a)]), None, "one answer");
        assert_eq!(agreed(&[(open, a), (!open, b)]), None, "a split");
        let outvoted = [(!open, a), (open, b), (open, c)];
        assert_eq!(agreed(&outvoted), Some(open), "one liar");
        let both = [(open, a), (open, b), (!open, c), (!open, d)];
        assert_eq!(agreed(&both), None, "two pairs");
    }
}

/// What two open nodes agreed on decides for an hour whether the node is
/// open; before it and after it the own address does. A node asks again
/// every half an hour and registers every quarter, or at once for a new
/// root.
#[test]
fn reach_follows_the_probe_then_the_own_address() {
    let now = Instant::now();
    let mut reach = Reach::default();
    assert!(reach.open(true, now) && !reach.open(false, now));
    assert!(reach.probe_due(now) && !reach.confirmed(now));
    assert!(reach.register_due(&[ROOT], now));
    assert!(!reach.register_due(&[], now), "nothing to register");
    for (answer, own_address) in [(false, true), (true, false)] {
        reach.probed = Some((answer, now));
        assert_eq!(reach.open(own_address, now), answer);
        assert_eq!(reach.confirmed(now), answer);
        let stale = now + PROBE_VALID;
        assert_eq!(reach.open(own_address, stale), own_address);
        assert!(!reach.confirmed(stale));
    }
    reach.next_probe = Some(now + PROBE_INTERVAL);
    assert!(!reach.probe_due(now) && reach.probe_due(now + PROBE_INTERVAL));
    (reach.roots, reach.next_register) = (vec![ROOT], Some(now + REGISTER_INTERVAL));
    assert!(!reach.register_due(&[ROOT], now));
    assert!(reach.register_due(&[ROOT, [8; 32]], now), "a new root");
    assert!(reach.register_due(&[ROOT], now + REGISTER_INTERVAL));
    reach.registered = Some(now + KEEP_RECORD);
    assert!(reach.registered(now) && !reach.registered(now + KEEP_RECORD));
    assert_eq!(
        (PROBE_INTERVAL, REGISTER_INTERVAL),
        (KEEP_RECORD, KEEP_RECORD / 2)
    );
}

/// When the directory is full and `free_root` cannot empty a root because
/// another network also holds records on every root of the busiest network,
/// a single 64-root `Register` stops after the first failed `free_root`
/// instead of evicting 64 * EVICTED_FOR_A_ROOT records under the mutex.
#[test]
fn register_stops_evicting_after_first_failed_free_root() {
    let directory = Directory::default();
    let now = Instant::now();
    let record = signed_by(1, 1, unix_now() + 600, None);
    // Fill MAX_DIRECTORY_ROOTS = 1000 roots using 5 networks (200 roots each),
    // and add a second distinct network's record to every root so evicting any
    // single network's records never empties a root.
    for net in 0u8..5 {
        let ip_a = IpAddr::V4(Ipv4Addr::new(198, 51, net, 1));
        let ip_b = IpAddr::V4(Ipv4Addr::new(203, 0, net, 1));
        let roots: Vec<[u8; 32]> = (0..ROOTS_PER_NETWORK)
            .map(|i| {
                let mut r = [0u8; 32];
                r[0] = net;
                r[1..3].copy_from_slice(&(i as u16).to_le_bytes());
                r
            })
            .collect();
        for chunk in roots.chunks(MAX_ROOTS) {
            assert!(directory.register(chunk, [net + 1; 32], &record, ip_a, KEEP_RECORD, now));
            assert!(directory.register(chunk, [net + 101; 32], &record, ip_b, KEEP_RECORD, now));
        }
    }
    let count_entries = || {
        directory
            .0
            .lock()
            .unwrap()
            .roots
            .values()
            .map(Vec::len)
            .sum::<usize>()
    };
    let before = count_entries();
    // Now a fresh network tries to register 64 brand-new roots.
    let attacker_ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
    let attack_roots: Vec<[u8; 32]> = (0..MAX_ROOTS)
        .map(|i| {
            let mut r = [0xff; 32];
            r[0] = i as u8;
            r
        })
        .collect();
    assert!(!directory.register(&attack_roots, [77; 32], &record, attacker_ip, KEEP_RECORD, now));
    let evicted = before - count_entries();
    assert!(
        evicted <= EVICTED_FOR_A_ROOT,
        "evicted {evicted} records (expected at most {EVICTED_FOR_A_ROOT})"
    );
}
