//! Server browser (protocol §9). For a game of the library main asks the
//! role `net` for the sockets its dedicated servers announced under
//! `serverKey(GameKey)` in the Mainline DHT, adds the addresses the user
//! entered, and polls them all at once with the signed `DGSRV1` beacon. The
//! beacon's format and acceptance are `dodged_sdk_proto::beacon`; here are
//! only the sockets and what the browser lists. No built-in address.
use crate::work::blocking;
use dodged_sdk_proto::{beacon, ids::GameKey, whoami::is_global_unicast};
use serde::{Deserialize, Serialize};
use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    thread,
    time::{Duration, Instant},
};
use tauri::State;

/// A server as the browser lists it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameServerEntry {
    /// SHA-256 fingerprint of the server key (§9), 64 hex digits.
    pub fingerprint: String,
    pub name: String,
    /// The polled IP.
    pub host: String,
    pub game_port: u16,
    pub query_port: u16,
    pub players: u32,
    pub max_players: u32,
    pub ping_ms: u32,
    /// The GameKey of the server's signed info, 64 hex digits.
    pub game_key: String,
    /// Game socket to join: the polled IP with the signed game port.
    pub address: String,
}

/// Entered addresses polled per refresh; the role's DHT finds come on top
/// ([`server_query_addresses`]).
const MAX_SERVER_QUERIES: usize = 32;
/// One shared deadline for all queries of a refresh.
const SERVER_QUERY_TIMEOUT: Duration = Duration::from_millis(600);
/// The role's DHT lookup for a game's servers (one 3 s `get_peers` round).
const SERVER_LOOKUP_TIMEOUT: Duration = Duration::from_secs(4);

/// With `game_key` (a library game) the browser looks up that game's servers
/// in the DHT and lists only beacons that name it; without it, only the
/// entered addresses, of any game (joining still needs a chosen game).
#[tauri::command]
pub async fn servers_query(
    sharing: State<'_, crate::delivery::Delivery>,
    extra_addresses: Option<Vec<String>>,
    game_key: Option<GameKey>,
) -> Result<Vec<GameServerEntry>, String> {
    let sharing = sharing.inner().clone();
    blocking(move || {
        let entered = extra_addresses.unwrap_or_default();
        let game = game_key;
        if let Some(game) = game {
            sharing.ensure_library_game(game)?;
        }
        let (mut found, mut lookup_error) = (Vec::new(), None);
        if let Some(game) = game {
            match sharing.find_servers(game, SERVER_LOOKUP_TIMEOUT) {
                Ok(sockets) => found = sockets,
                Err(error) => lookup_error = Some(error),
            }
        }
        let addresses = server_query_addresses(&entered, &found);
        let servers = probe_game_servers(&addresses, game, SERVER_QUERY_TIMEOUT, random_nonce);
        if servers.is_empty() {
            if let Some(error) = lookup_error {
                return Err(error);
            }
        }
        Ok(servers)
    })
    .await
}

fn random_nonce() -> Option<[u8; 16]> {
    let mut nonce = [0u8; 16];
    getrandom::getrandom(&mut nonce).ok()?;
    Some(nonce)
}

/// The sockets one refresh polls, each once: at most [`MAX_SERVER_QUERIES`]
/// of the `entered` addresses, then the role's `found` ones (it chose at
/// most as many, policy §5): entered addresses never push them out. Of
/// `found` only global unicast sockets with a port: main, outside the
/// sandbox, sends no datagram for the role into a local network.
fn server_query_addresses(entered: &[String], found: &[SocketAddr]) -> Vec<SocketAddr> {
    let entered = entered.iter().filter_map(|text| text.trim().parse().ok());
    let entered = entered.map(|addr| (addr, MAX_SERVER_QUERIES));
    let global =
        |addr: &&SocketAddr| addr.port() != 0 && is_global_unicast(addr.ip().to_canonical());
    let found = found
        .iter()
        .filter(global)
        .map(|addr| (*addr, 2 * MAX_SERVER_QUERIES));
    let mut addresses = Vec::new();
    for (addr, limit) in entered.chain(found) {
        if !addresses.contains(&addr) && addresses.len() < limit {
            addresses.push(addr);
        }
    }
    addresses
}

fn probe_game_servers(
    addresses: &[SocketAddr],
    game: Option<GameKey>,
    timeout: Duration,
    nonce: fn() -> Option<[u8; 16]>,
) -> Vec<GameServerEntry> {
    let deadline = Instant::now() + timeout;
    let mut results: Vec<GameServerEntry> = thread::scope(|scope| {
        let probes = addresses
            .iter()
            .map(|addr| scope.spawn(move || probe_game_server(*addr, game, deadline, nonce()?)))
            .collect::<Vec<_>>();
        probes
            .into_iter()
            .filter_map(|probe| probe.join().ok().flatten())
            .collect()
    });
    results.sort_by_key(|s| (std::cmp::Reverse(s.players), s.ping_ms));
    results
}

/// The first beacon from `query_addr` that answers our nonce; forged or
/// foreign replies are skipped until the deadline.
fn probe_game_server(
    query_addr: SocketAddr,
    game: Option<GameKey>,
    deadline: Instant,
    nonce: [u8; 16],
) -> Option<GameServerEntry> {
    let local: SocketAddr = if query_addr.is_ipv4() {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    } else {
        (Ipv6Addr::UNSPECIFIED, 0).into()
    };
    let sock = UdpSocket::bind(local).ok()?;
    let started = Instant::now();
    let query = beacon::request(&nonce);
    sock.send_to(&query, query_addr).ok()?;
    let mut buf = [0u8; 2048];
    loop {
        let left = deadline.checked_duration_since(Instant::now())?;
        sock.set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .ok()?;
        let (len, from) = sock.recv_from(&mut buf).ok()?;
        if from != query_addr {
            continue;
        }
        let Ok(beacon) = beacon::accept(&buf[..len], &nonce, query.len(), game.as_ref()) else {
            continue;
        };
        let fingerprint = hex::encode(beacon.fingerprint);
        return Some(GameServerEntry {
            name: shown_name(beacon.name, &fingerprint),
            fingerprint,
            host: query_addr.ip().to_string(),
            game_port: beacon.game_port,
            query_port: query_addr.port(),
            players: beacon.players,
            max_players: beacon.max_players,
            ping_ms: started.elapsed().as_millis().min(9999) as u32,
            game_key: beacon.game_key.to_hex(),
            address: SocketAddr::new(query_addr.ip(), beacon.game_port).to_string(),
        });
    }
}

/// The server name as the browser shows it: the operator's text only while
/// it passes the text filter (policy §6), otherwise «Сервер» and the start
/// of the fingerprint.
fn shown_name(name: String, fingerprint: &str) -> String {
    match dodged_sdk_proto::text::spam(&name) {
        None => name,
        Some(_) => format!("Сервер {}", &fingerprint[..8]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: GameKey = GameKey([0x50; 32]);

    fn vector_nonce() -> Option<[u8; 16]> {
        Some([9; 16])
    }

    /// A beacon of the public test key (seed `07…07`) to nonce `09…09`.
    fn beacon(game: &GameKey, name: &str) -> Vec<u8> {
        let info = format!(
            r#"{{"gameKey":"{}","gamePort":28990,"name":"{name}","players":3,"maxPlayers":60,"map":"mapPlus"}}"#,
            game.to_hex()
        );
        let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
        beacon::reply(&key, &[9; 16], info.as_bytes())
    }

    /// The first case of the shared vectors is what this browser lists.
    #[test]
    fn the_shared_ok_vector_is_listed() {
        let vectors: serde_json::Value =
            serde_json::from_str(include_str!("../../../spec/vectors/servers/beacon.json"))
                .unwrap();
        let case = &vectors["cases"][0];
        assert_eq!(case["verdict"], "ok");
        let reply = hex::decode(case["reply"].as_str().unwrap()).unwrap();
        let game = GameKey::from_hex(case["game"].as_str().unwrap()).unwrap();
        let beacon =
            beacon::accept(&reply, &[9; 16], beacon::MAX_REQUEST_BYTES, Some(&game)).unwrap();
        assert_eq!(
            hex::encode(beacon.fingerprint),
            case["beacon"]["fingerprint"]
        );
        assert_eq!(beacon.name, case["beacon"]["name"]);
    }

    /// net-correct-4: a server name is a stranger's text. One that fails the
    /// text filter (a link here) is listed as «Сервер» and the start of the
    /// fingerprint, never as sent.
    #[test]
    fn a_server_name_that_fails_the_filter_is_not_shown() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut buf = [0u8; 2048];
            let (_, from) = socket.recv_from(&mut buf).unwrap();
            let reply = beacon(&GAME, "Join t.me/somechannel");
            socket.send_to(&reply, from).unwrap();
        });
        let found = probe_game_servers(
            &[addr],
            Some(GAME),
            Duration::from_millis(400),
            vector_nonce,
        );
        server.join().unwrap();
        assert_eq!(found.len(), 1);
        let expected = format!("Сервер {}", &found[0].fingerprint[..8]);
        assert_eq!(found[0].name, expected);
        assert_eq!(shown_name("Vector".into(), &found[0].fingerprint), "Vector");
    }

    /// A server that does not answer is not listed, the polls share one
    /// deadline, a forged reply is skipped, a server of another game is
    /// dropped, and at most 32 distinct addresses are polled.
    #[test]
    fn server_query_lists_only_signed_answers_of_the_game_to_our_nonce() {
        let responder = UdpSocket::bind("127.0.0.1:0").unwrap();
        let other = UdpSocket::bind("127.0.0.1:0").unwrap();
        let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (live, foreign, quiet) = (
            responder.local_addr().unwrap(),
            other.local_addr().unwrap(),
            silent.local_addr().unwrap(),
        );
        let answer = |socket: UdpSocket, packets: Vec<Vec<u8>>| {
            thread::spawn(move || {
                let mut buf = [0u8; 2048];
                let (len, from) = socket.recv_from(&mut buf).unwrap();
                assert_eq!(len, beacon::MAX_REQUEST_BYTES);
                assert_eq!(beacon::request_nonce(&buf[..len]), Some([9; 16]));
                for packet in packets {
                    socket.send_to(&packet, from).unwrap();
                }
            })
        };
        let reply = beacon(&GAME, "Vector");
        let mut forged = reply.clone();
        forged[60] ^= 1;
        let servers = [
            answer(responder, vec![forged, reply]),
            answer(other, vec![beacon(&GameKey([0x51; 32]), "Other game")]),
        ];
        let started = Instant::now();
        let found = probe_game_servers(
            &[quiet, foreign, live],
            Some(GAME),
            Duration::from_millis(400),
            vector_nonce,
        );
        assert!(
            started.elapsed() < Duration::from_millis(1500),
            "one shared deadline"
        );
        servers.into_iter().for_each(|s| s.join().unwrap());
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            (
                found[0].name.as_str(),
                found[0].host.as_str(),
                found[0].query_port,
                found[0].address.as_str(),
            ),
            ("Vector", "127.0.0.1", live.port(), "127.0.0.1:28990")
        );
        assert_eq!(found[0].game_key, GAME.to_hex());
        let public = ed25519_dalek::SigningKey::from_bytes(&[7; 32])
            .verifying_key()
            .to_bytes();
        assert_eq!(
            found[0].fingerprint,
            hex::encode(beacon::fingerprint(&public))
        );
        drop(silent);

        let many = (1..=40)
            .map(|port| format!("127.0.0.1:{port}"))
            .collect::<Vec<_>>();
        let entered = [many, vec!["127.0.0.1:1".into(), "bad".into()]].concat();
        let parsed = server_query_addresses(&entered, &[]);
        assert_eq!(parsed.len(), MAX_SERVER_QUERIES);
        // net-clean-13: what the role found in the DHT is polled however
        // many addresses were entered.
        let found = (1..=MAX_SERVER_QUERIES as u16)
            .map(|port| SocketAddr::from(([8, 8, 8, 8], port)))
            .collect::<Vec<_>>();
        let parsed = server_query_addresses(&entered, &found);
        assert_eq!(parsed.len(), 2 * MAX_SERVER_QUERIES);
        assert!(found.iter().all(|addr| parsed.contains(addr)));
        // net-correct-r2-04: the role names no socket in a local network
        // or without a port; entered ones are the user's own choice.
        let local = [
            "127.0.0.1:27016",
            "192.168.1.2:27016",
            "[::ffff:10.0.0.1]:27016",
            "8.8.8.8:0",
        ];
        let local = local.map(|addr| addr.parse::<SocketAddr>().unwrap());
        assert!(server_query_addresses(&[], &local).is_empty());
        let entered = ["127.0.0.1:27016".to_owned()];
        assert_eq!(server_query_addresses(&entered, &local), [local[0]]);
        assert!(
            server_query_addresses(&[], &[]).is_empty(),
            "no built-in address"
        );
    }

    /// End to end with a real server: a server example (path in
    /// `DODGED_BEACON_DHT_EXAMPLE`) runs a local DHT and a `DGSRV1` beacon
    /// announced under `serverKey(GameKey)`; its READY
    /// line is `READY <dht entry> <game id> <key fingerprint> <GameKey>`.
    /// The launcher's read-only lookup node finds the socket and the probe
    /// verifies the beacon.
    #[test]
    #[ignore = "needs a game server that speaks serverKey v2 and DGSRV1"]
    fn dht_server_is_found_and_its_beacon_verifies() {
        use std::io::BufRead;
        let exe = std::env::var("DODGED_BEACON_DHT_EXAMPLE").expect("example path");
        let mut child = std::process::Command::new(exe)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let ready: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(ready[0], "READY", "{line}");
        let entry: SocketAddr = ready[1].parse().unwrap();
        let game = ready
            .get(4)
            .and_then(|hex| GameKey::from_hex(hex))
            .expect("the READY line names the GameKey of the server");
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let found = runtime.block_on(async {
            let lookup =
                dodged_net::MainlineBackend::bind((Ipv4Addr::LOCALHOST, 0).into(), &[entry], None)
                    .await
                    .unwrap();
            let key = dodged_net::server_key(&game);
            for _ in 0..10 {
                let found = lookup.find_peers(key, Duration::from_secs(3)).await;
                if !found.is_empty() {
                    return found;
                }
            }
            Vec::new()
        });
        assert_eq!(found.len(), 1, "{found:?}");
        // A loopback server: polled directly, as the role's finds are
        // only global sockets.
        let servers = probe_game_servers(&found, Some(game), Duration::from_secs(2), random_nonce);
        drop(child.stdin.take());
        let _ = child.wait();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].fingerprint, ready[3]);
        assert_eq!(servers[0].game_key, game.to_hex());
        assert_eq!(servers[0].address, "127.0.0.1:28990");
    }
}
