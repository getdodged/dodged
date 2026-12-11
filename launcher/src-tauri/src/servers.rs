//! Server browser (protocol §9). For a game of the library — or all library
//! games when none is chosen — main asks the role `net` for the sockets their
//! dedicated servers announced under `serverKey(GameKey)` in the Mainline DHT,
//! adds the addresses the user entered, and polls them all at once with the
//! signed `DGSRV1` beacon. The beacon's format and acceptance are
//! `dodged_sdk_proto::beacon`; here are only the sockets and what the browser
//! lists. No built-in address.
use crate::work::blocking;
use dodged_sdk_proto::{beacon, ids::GameKey, whoami::is_global_unicast};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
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
/// At most this many library games are looked up in the DHT in one «Все игры»
/// refresh so a large library does not flood the read-only lookup node.
const MAX_ALL_GAMES_LOOKUPS: usize = 16;
/// One shared deadline for all queries of a refresh.
const SERVER_QUERY_TIMEOUT: Duration = Duration::from_millis(600);
/// The role's DHT lookup for a game's servers (one 3 s `get_peers` round).
const SERVER_LOOKUP_TIMEOUT: Duration = Duration::from_secs(4);

/// With `game_key` (a library game) the browser looks up that game's servers
/// in the DHT and lists only beacons that name it. Without `game_key` («Все
/// игры») it looks up servers across the player's library games in parallel
/// (plus any entered addresses, which may answer for any game).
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
        let (found, lookup_error, allowed_games) = if let Some(game) = game {
            sharing.ensure_library_game(game)?;
            match sharing.find_servers(game, SERVER_LOOKUP_TIMEOUT) {
                Ok(sockets) => (sockets, None, BTreeSet::new()),
                Err(error) => (Vec::new(), Some(error), BTreeSet::new()),
            }
        } else {
            let (lookup_games, all_games) = library_games_for_lookup(&sharing);
            let (sockets, error) = lookup_all_servers(&sharing, &lookup_games);
            (sockets, error, all_games)
        };
        let addresses = server_query_addresses(&entered, &found);
        let mut servers =
            probe_game_servers(&addresses, game, SERVER_QUERY_TIMEOUT, random_nonce);
        if game.is_none() {
            servers = filter_all_games_servers(servers, &entered, &allowed_games);
        }
        if servers.is_empty() {
            if let Some(error) = lookup_error {
                return Err(error);
            }
        }
        Ok(servers)
    })
    .await
}

/// Library games to look up in «Все игры» mode (installed games first, capped
/// to [`MAX_ALL_GAMES_LOOKUPS`]) along with the full set of library games
/// accepted from DHT lookups.
fn library_games_for_lookup(
    sharing: &crate::delivery::Delivery,
) -> (Vec<GameKey>, BTreeSet<GameKey>) {
    sharing
        .library(|library| {
            let mut installed = Vec::new();
            let mut other = Vec::new();
            let mut all = BTreeSet::new();
            for (&key, release) in library.releases() {
                all.insert(key);
                if release.installed {
                    installed.push(key);
                } else {
                    other.push(key);
                }
            }
            installed.extend(other);
            installed.truncate(MAX_ALL_GAMES_LOOKUPS);
            Ok((installed, all))
        })
        .unwrap_or_default()
}

/// Looks up DHT server sockets across `games` in parallel (sharing one
/// [`SERVER_LOOKUP_TIMEOUT`] window) and interleaves results so one busy game
/// cannot crowd out the rest. Returns an error only when every lookup failed.
fn lookup_all_servers(
    sharing: &crate::delivery::Delivery,
    games: &[GameKey],
) -> (Vec<SocketAddr>, Option<String>) {
    if games.is_empty() {
        return (Vec::new(), None);
    }
    if let [only] = games {
        return match sharing.find_servers(*only, SERVER_LOOKUP_TIMEOUT) {
            Ok(sockets) => (sockets, None),
            Err(error) => (Vec::new(), Some(error)),
        };
    }
    thread::scope(|scope| {
        let handles: Vec<_> = games
            .iter()
            .map(|&game| scope.spawn(move || sharing.find_servers(game, SERVER_LOOKUP_TIMEOUT)))
            .collect();
        let mut groups = Vec::with_capacity(handles.len());
        let mut any_ok = false;
        let mut first_error = None;
        for handle in handles {
            match handle.join() {
                Ok(Ok(sockets)) => {
                    any_ok = true;
                    if !sockets.is_empty() {
                        groups.push(sockets);
                    }
                }
                Ok(Err(error)) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
                Err(_) => {}
            }
        }
        let error = if any_ok { None } else { first_error };
        (interleave_sockets(groups), error)
    })
}

/// Round-robin merge of per-game DHT results so no single game can fill the
/// whole query budget before other games are sampled.
fn interleave_sockets(groups: Vec<Vec<SocketAddr>>) -> Vec<SocketAddr> {
    let total: usize = groups.iter().map(Vec::len).sum();
    let mut merged = Vec::with_capacity(total);
    let mut iters: Vec<_> = groups.into_iter().map(Vec::into_iter).collect();
    loop {
        let mut progressed = false;
        for iter in &mut iters {
            if let Some(addr) = iter.next() {
                merged.push(addr);
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
    merged
}

/// In «Все игры» mode, manually entered addresses may answer for any game,
/// while DHT-discovered sockets must belong to a game in the player's library.
fn filter_all_games_servers(
    servers: Vec<GameServerEntry>,
    entered: &[String],
    allowed_games: &BTreeSet<GameKey>,
) -> Vec<GameServerEntry> {
    let entered_sockets: BTreeSet<SocketAddr> = entered
        .iter()
        .filter_map(|text| text.trim().parse().ok())
        .collect();
    servers
        .into_iter()
        .filter(|srv| {
            let query_socket = srv
                .host
                .parse()
                .ok()
                .map(|ip| SocketAddr::new(ip, srv.query_port));
            if query_socket.is_some_and(|addr| entered_sockets.contains(&addr)) {
                return true;
            }
            GameKey::from_hex(&srv.game_key)
                .is_some_and(|key| allowed_games.contains(&key))
        })
        .collect()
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

    #[test]
    fn interleave_sockets_prevents_one_game_from_crowding_out_others() {
        let crowded: Vec<SocketAddr> = (1..=40)
            .map(|port| SocketAddr::from(([8, 8, 8, 8], port)))
            .collect();
        let second = vec![
            SocketAddr::from(([1, 1, 1, 1], 27018)),
            SocketAddr::from(([1, 1, 1, 1], 27019)),
        ];
        let merged = interleave_sockets(vec![crowded, second.clone()]);
        let polled = server_query_addresses(&[], &merged);
        assert!(second.iter().all(|addr| polled.contains(addr)));
        assert_eq!(polled[0], SocketAddr::from(([8, 8, 8, 8], 1)));
        assert_eq!(polled[1], second[0]);
        assert_eq!(polled[3], second[1]);
    }

    #[test]
    fn all_games_filter_keeps_library_games_and_entered_but_drops_spoofed_dht_games() {
        let game_a = GameKey([0x50; 32]);
        let game_b = GameKey([0x51; 32]);
        let foreign = GameKey([0x52; 32]);
        let sock_a = UdpSocket::bind("127.0.0.1:0").unwrap();
        let sock_b = UdpSocket::bind("127.0.0.1:0").unwrap();
        let sock_foreign = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (addr_a, addr_b, addr_foreign) = (
            sock_a.local_addr().unwrap(),
            sock_b.local_addr().unwrap(),
            sock_foreign.local_addr().unwrap(),
        );
        let serve = |socket: UdpSocket, packet: Vec<u8>| {
            thread::spawn(move || {
                let mut buf = [0u8; 2048];
                let (_, from) = socket.recv_from(&mut buf).unwrap();
                socket.send_to(&packet, from).unwrap();
            })
        };
        let threads = [
            serve(sock_a, beacon(&game_a, "Game A Server")),
            serve(sock_b, beacon(&game_b, "Game B Server")),
            serve(sock_foreign, beacon(&foreign, "Foreign Server")),
        ];
        let probed = probe_game_servers(
            &[addr_a, addr_b, addr_foreign],
            None,
            Duration::from_millis(400),
            vector_nonce,
        );
        threads.into_iter().for_each(|t| t.join().unwrap());
        assert_eq!(probed.len(), 3);

        let allowed = BTreeSet::from([game_a, game_b]);
        // Without manual entry, the foreign DHT beacon is dropped.
        let filtered = filter_all_games_servers(probed.clone(), &[], &allowed);
        let names: BTreeSet<_> = filtered.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, BTreeSet::from(["Game A Server", "Game B Server"]));

        // If the player explicitly entered the foreign server's query socket, it is kept.
        let entered = [addr_foreign.to_string()];
        let with_entered = filter_all_games_servers(probed, &entered, &allowed);
        let names: BTreeSet<_> = with_entered.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            BTreeSet::from(["Game A Server", "Game B Server", "Foreign Server"])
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
