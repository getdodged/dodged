//! The announce and the beacon on a loopback Mainline network built from the
//! vendored DHT layer (no Internet: every node binds 127.0.0.1). The other
//! side is the launcher's: a `get_peers` lookup of `serverKey(GameKey)`, then
//! the beacon request and its acceptance by `dodged_sdk_proto::beacon`.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use dodged_sdk_proto::{beacon, dht};
use dodged_serve::{Config, Error, GameKey, Network, Server, Status};
use futures_util::StreamExt;
use librqbit_dht::{Dht, DhtBuilder, DhtConfig, Id20};

const LOOKUP: Duration = Duration::from_secs(30);
const HOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const GAME: GameKey = GameKey([0x50; 32]);

/// Sixteen plain DHT nodes. Node 0 is the entry node, far from `key`; nodes
/// 1..=3 share its 16-bit prefix, which is where the layer sends announces
/// (the stand of `dodged-net`'s `discovery::tests::mainline::network`).
async fn network(key: [u8; 20]) -> Vec<Dht> {
    let mut nodes: Vec<Dht> = Vec::new();
    for index in 0..16u8 {
        let mut id = key;
        match index {
            0 => id[0] ^= 0xff,
            1..=3 => id[19] ^= index,
            _ => id[0] ^= index,
        }
        // The entry node has no network yet: it retries a dead port.
        let entry = nodes
            .first()
            .map_or(SocketAddr::new(HOST, 1), |node| node.listen_addr());
        let node = DhtBuilder::with_config(DhtConfig {
            peer_id: Some(Id20::new(id)),
            listen_addr: Some(SocketAddr::new(HOST, 0)),
            bootstrap_addrs: Some(vec![entry.to_string()]),
            ..Default::default()
        })
        .await
        .unwrap();
        nodes.push(node);
    }
    let joined = async {
        while nodes[0].with_routing_tables(|v4, v6| v4.len() + v6.len()) < 8 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(LOOKUP, joined)
        .await
        .expect("network nodes join the entry node");
    nodes
}

fn status(players: u32) -> Status {
    Status {
        name: "Loopback".into(),
        players,
        max_players: 60,
        release_id: Some(7),
    }
}

/// The launcher's probe (`servers.rs`): one request, the first reply.
async fn ask(server: SocketAddr, request: &[u8]) -> Option<Vec<u8>> {
    let socket = tokio::net::UdpSocket::bind(SocketAddr::new(HOST, 0))
        .await
        .unwrap();
    socket.send_to(request, server).await.unwrap();
    let mut buffer = [0u8; 2048];
    let reply = tokio::time::timeout(Duration::from_secs(2), socket.recv_from(&mut buffer));
    // A closed port answers with an ICMP error on Windows: no reply either.
    let (length, from) = reply.await.ok()?.ok()?;
    assert_eq!(from, server);
    Some(buffer[..length].to_vec())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_announced_server_is_found_in_the_dht_and_answers_the_beacon() {
    let key = dht::server_key(&GAME);
    let nodes = network(key).await;
    let entry = nodes[0].listen_addr();

    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::new(Network::Testnet, GAME, dir.path());
    config.dht_listen = SocketAddr::new(HOST, 0);
    config.dht_bootstrap = vec![entry.to_string()];
    let server = Server::new(config.clone()).unwrap();
    assert!(matches!(
        server.set_status(status(0)),
        Err(Error::NotAnnounced)
    ));
    let beacon_addr = server.announce(2302, status(3)).await.unwrap();
    assert!(matches!(
        server.announce(2302, status(3)).await,
        Err(Error::Announced)
    ));

    // The launcher's side: a node that knows only the entry node looks the
    // game's servers up and gets the socket the server announced — its DHT
    // port, as `implied_port = 1` stores it.
    let searcher = DhtBuilder::with_config(DhtConfig {
        listen_addr: Some(SocketAddr::new(HOST, 0)),
        bootstrap_addrs: Some(vec![entry.to_string()]),
        read_only: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let found = async {
        loop {
            let mut peers = searcher.get_peers(Id20::new(key), None);
            let first = tokio::time::timeout(Duration::from_secs(3), peers.next());
            if let Ok(Some(peer)) = first.await {
                return peer;
            }
        }
    };
    let found = tokio::time::timeout(LOOKUP, found)
        .await
        .expect("the announce reaches the DHT");
    assert_eq!(found, beacon_addr);

    // The beacon on that socket, accepted for this game by the launcher's check.
    let nonce = [9u8; 16];
    let request = beacon::request(&nonce);
    let reply = ask(found, &request).await.expect("the beacon answers");
    let accepted = beacon::accept(&reply, &nonce, request.len(), Some(&GAME)).unwrap();
    assert_eq!(accepted.fingerprint, server.fingerprint());
    assert_eq!(accepted.game_key, GAME);
    assert_eq!(
        (
            accepted.name.as_str(),
            accepted.game_port,
            accepted.players,
            accepted.max_players
        ),
        ("Loopback", 2302, 3, 60)
    );
    // A beacon of another game's browser is refused there.
    let other = GameKey([0x51; 32]);
    assert_eq!(
        beacon::accept(&reply, &nonce, request.len(), Some(&other)),
        Err(beacon::Refusal::GameKey)
    );

    // A player came: the next beacon says so. A bad name changes nothing.
    server.set_status(status(4)).unwrap();
    let mut bad = status(5);
    bad.name = "two\nlines".into();
    assert!(matches!(server.set_status(bad), Err(Error::BadStatus)));
    let reply = ask(found, &request).await.unwrap();
    let accepted = beacon::accept(&reply, &nonce, request.len(), Some(&GAME)).unwrap();
    assert_eq!(accepted.players, 4);

    // A request shorter than the reply gets nothing: no amplification. The
    // DHT on the same socket still answers KRPC.
    assert!(ask(found, &request[..64]).await.is_none());
    let ping = [
        b"d1:ad2:id20:".as_slice(),
        &[1; 20],
        b"e1:q4:ping1:t2:aa1:y1:qe",
    ]
    .concat();
    assert!(ask(found, &ping).await.is_some_and(|r| r[0] == b'd'));

    // The hello of the game connection: the key of the beacon's fingerprint.
    let client_nonce = [5u8; 32];
    let hello = server.server_hello(&client_nonce);
    assert!(beacon::accept_hello(
        &hello,
        &client_nonce,
        &accepted.fingerprint
    ));
    assert!(!beacon::accept_hello(
        &hello,
        &[6; 32],
        &accepted.fingerprint
    ));

    // The key is the server's own file: a restart keeps the fingerprint,
    // and a dropped server stops answering.
    let fingerprint = server.fingerprint();
    drop(server);
    assert_eq!(Server::new(config).unwrap().fingerprint(), fingerprint);
    let silent = async {
        while ask(found, &request).await.is_some() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(LOOKUP, silent)
        .await
        .expect("a dropped server closes its socket");
}

#[tokio::test]
async fn a_nonce_of_the_server_admits_no_garbage_and_only_once() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::new(Config::new(Network::Testnet, GAME, dir.path())).unwrap();
    let local = std::net::IpAddr::from([127, 0, 0, 1]);
    let nonce = server.nonce(local).unwrap();
    assert_ne!(nonce, server.nonce(local).unwrap());
    // A source gets NONCES_PER_MINUTE nonces a minute, then none; this
    // computer (loopback) is not counted.
    for _ in 0..dodged_serve::NONCES_PER_MINUTE {
        assert!(server.nonce(local).is_some());
    }
    let remote = std::net::IpAddr::from([203, 0, 113, 5]);
    for _ in 0..dodged_serve::NONCES_PER_MINUTE {
        assert!(server.nonce(remote).is_some());
    }
    assert_eq!(server.nonce(remote), None);
    assert!(server
        .nonce("::ffff:203.0.113.6".parse().unwrap())
        .is_some());
    assert_eq!(
        server.admit(&[4; 300], &nonce),
        Err(dodged_serve::Refusal::Malformed)
    );
    assert_eq!(
        server.admit(&[4; 300], &nonce),
        Err(dodged_serve::Refusal::UnknownNonce)
    );
    assert!(matches!(
        server.invoice(&dodged_serve::Invoice {
            item: [1; 32],
            amount: 1,
            title: String::new(),
            payer: None,
            valid_until: 1,
            repeatable: false,
        }),
        Err(Error::NoInvoiceKey)
    ));
}
