//! How a server is found (protocol §5.2, §9): it announces
//! `serverKey(GameKey)` in the Mainline DHT with `implied_port = 1` and
//! answers the `DGSRV1` beacon on the same UDP socket. The DHT layer is the
//! launcher's (`vendor/librqbit-dht`); the beacon's format is
//! `dodged_sdk_proto::beacon`.
use crate::Error;
use dodged_sdk_proto::dht::SourceLimiter;
use dodged_sdk_proto::ids::GameKey;
use dodged_sdk_proto::{beacon, dht, text};
use ed25519_dalek::SigningKey;
use futures_util::StreamExt;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The longest server name, in UTF-8 bytes: a beacon with it fits the
/// smallest request a launcher sends.
pub const MAX_NAME_BYTES: usize = 128;
/// The announce is repeated this often; DHT nodes keep it for 30 minutes.
const ANNOUNCE_INTERVAL: Duration = Duration::from_secs(15 * 60);
/// Beacons signed for one source (an IPv4 address or an IPv6 /64) a minute
/// ([`SourceLimiter`]); this host is not limited.
const BEACONS_PER_MINUTE: u32 = 20;
/// Signed beacons of the server in all, per second: spoofed sources each
/// pass their own limit, this one bounds the signing (22.11, like `DGWHO1`).
const BEACONS_PER_SECOND: u32 = 2000;

/// What the beacon tells the server browser. The launcher shows the name
/// through its own filter; the player counts are the server's word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// The server's name: developer's text of at most [`MAX_NAME_BYTES`]
    /// bytes without hidden characters.
    pub name: String,
    pub players: u32,
    pub max_players: u32,
    /// The release the server runs (`game.releaseId` of `context.json`), in
    /// the beacon as `releaseId`.
    pub release_id: Option<u32>,
}

impl Status {
    fn check(&self) -> Result<(), Error> {
        let fits = !self.name.is_empty() && self.name.len() <= MAX_NAME_BYTES;
        if fits && !self.name.chars().any(text::is_hidden) {
            Ok(())
        } else {
            Err(Error::BadStatus)
        }
    }
}

/// The running announce: dropped, it stops answering and re-announcing.
pub(crate) struct Announce {
    dht: librqbit_dht::Dht,
    task: tokio::task::JoinHandle<()>,
    told: Arc<Mutex<Told>>,
}

/// The game port and the status the beacon answers with.
struct Told {
    game_port: u16,
    status: Status,
}

impl Drop for Announce {
    fn drop(&mut self) {
        self.task.abort();
        self.dht.cancellation_token().cancel();
    }
}

impl Announce {
    /// Starts the DHT node on `listen` inside the current Tokio runtime and
    /// announces `game` there.
    pub async fn start(
        listen: SocketAddr,
        bootstrap: &[String],
        key: SigningKey,
        game: GameKey,
        game_port: u16,
        status: Status,
    ) -> Result<Self, Error> {
        status.check()?;
        if game_port == 0 {
            return Err(Error::BadStatus);
        }
        let told = Arc::new(Mutex::new(Told { game_port, status }));
        let dht = librqbit_dht::DhtBuilder::with_config(librqbit_dht::DhtConfig {
            listen_addr: Some(listen),
            bootstrap_addrs: Some(bootstrap.to_vec()),
            raw_handler: Some(responder(key, game, told.clone())),
            announce_interval: Some(ANNOUNCE_INTERVAL),
            ..Default::default()
        })
        .await
        .map_err(Error::Dht)?;
        // The layer announces with `implied_port = 1`: a DHT node stores the
        // port this socket is seen at, which is where the beacon answers.
        let port = dht.listen_addr().port();
        let mut found = dht.get_peers(librqbit_dht::Id20::new(dht::server_key(&game)), Some(port));
        // The stream names the other servers of the game; nobody needs them.
        let task = tokio::spawn(async move { while found.next().await.is_some() {} });
        Ok(Self { dht, task, told })
    }

    pub fn listen_addr(&self) -> SocketAddr {
        self.dht.listen_addr()
    }

    pub fn set_status(&self, status: Status) -> Result<(), Error> {
        status.check()?;
        self.told.lock().unwrap_or_else(|e| e.into_inner()).status = status;
        Ok(())
    }
}

/// The signed beacon info: the required fields of §9 and `releaseId`.
fn info(game: &GameKey, told: &Told) -> Vec<u8> {
    let mut info = serde_json::json!({
        "gameKey": game.to_hex(),
        "gamePort": told.game_port,
        "name": told.status.name,
        "players": told.status.players,
        "maxPlayers": told.status.max_players,
    });
    if let Some(release) = told.status.release_id {
        info["releaseId"] = release.into();
    }
    info.to_string().into_bytes()
}

/// Answers `DGSRV1` requests on the DHT socket: a reply is never longer than
/// its request, so the server amplifies nothing, a source gets at most
/// [`BEACONS_PER_MINUTE`] signatures and the server [`BEACONS_PER_SECOND`].
fn responder(key: SigningKey, game: GameKey, told: Arc<Mutex<Told>>) -> librqbit_dht::RawHandler {
    let limiter = Mutex::new(SourceLimiter::new(BEACONS_PER_MINUTE));
    let second: Mutex<Option<(Instant, u32)>> = Mutex::new(None);
    Arc::new(
        move |datagram: &[u8], from: SocketAddr| -> Option<Vec<u8>> {
            let nonce = beacon::request_nonce(datagram)?;
            if datagram.len() < beacon::reply_len(0) {
                return None;
            }
            let now = Instant::now();
            if second_full(&mut *second.lock().ok()?, now) {
                return None;
            }
            if !limiter.lock().ok()?.admit(from.ip(), now) {
                return None;
            }
            let info = info(&game, &*told.lock().ok()?);
            if beacon::reply_len(info.len()) > datagram.len() {
                return None;
            }
            if !within_second(&mut *second.lock().ok()?, now) {
                return None;
            }
            Some(beacon::reply(&key, &nonce, &info))
        },
    )
}

/// Whether the current second has already reached [`BEACONS_PER_SECOND`].
fn second_full(second: &mut Option<(Instant, u32)>, now: Instant) -> bool {
    let (since, count) = second.get_or_insert((now, 0));
    if now.saturating_duration_since(*since) >= Duration::from_secs(1) {
        (*since, *count) = (now, 0);
    }
    *count >= BEACONS_PER_SECOND
}

/// One more beacon in the current second, while there are fewer than
/// [`BEACONS_PER_SECOND`].
fn within_second(second: &mut Option<(Instant, u32)>, now: Instant) -> bool {
    let (since, count) = second.get_or_insert((now, 0));
    if now.saturating_duration_since(*since) >= Duration::from_secs(1) {
        (*since, *count) = (now, 0);
    }
    *count += 1;
    *count <= BEACONS_PER_SECOND
}

#[cfg(test)]
mod tests {
    use super::*;

    /// At most BEACONS_PER_SECOND signatures a second, whatever the sources.
    #[test]
    fn the_server_signs_a_bounded_number_of_beacons_a_second() {
        let start = Instant::now();
        let mut second = None;
        let signed = (0..BEACONS_PER_SECOND + 10)
            .filter(|_| within_second(&mut second, start))
            .count();
        assert_eq!(signed, BEACONS_PER_SECOND as usize);
        assert!(within_second(&mut second, start + Duration::from_secs(1)));
    }

    fn told(name: &str) -> Arc<Mutex<Told>> {
        Arc::new(Mutex::new(Told {
            game_port: 2302,
            status: Status {
                name: name.to_owned(),
                players: 3,
                max_players: 60,
                release_id: Some(7),
            },
        }))
    }

    #[test]
    fn a_beacon_is_accepted_by_the_launchers_check_and_never_outgrows_its_request() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let game = GameKey([0x50; 32]);
        let name = "Ж".repeat(MAX_NAME_BYTES / 2);
        let answer = responder(key.clone(), game, told(&name));
        let from: SocketAddr = "127.0.0.1:9".parse().unwrap();
        let nonce = [9; 16];
        let request = beacon::request(&nonce);
        let reply = answer(&request, from).unwrap();
        let accepted = beacon::accept(&reply, &nonce, request.len(), Some(&game)).unwrap();
        assert_eq!(accepted.key, key.verifying_key().to_bytes());
        assert_eq!(
            (
                accepted.name.as_str(),
                accepted.game_port,
                accepted.players,
                accepted.max_players
            ),
            (name.as_str(), 2302, 3, 60)
        );
        let info = String::from_utf8_lossy(&reply);
        assert!(info.contains(r#""releaseId":7"#));
        // The shortest request this beacon answers, and one byte less.
        assert_eq!(answer(&request[..reply.len()], from).unwrap(), reply);
        assert!(answer(&request[..reply.len() - 1], from).is_none());
        // Another datagram, and a request over 1200 bytes.
        assert!(answer(b"DGWHO1 and sixteen more bytes..", from).is_none());
        let mut long = request.clone();
        long.push(0);
        assert!(answer(&long, from).is_none());
        // A remote source gets BEACONS_PER_MINUTE signatures a minute.
        let remote: SocketAddr = "203.0.113.5:9".parse().unwrap();
        for _ in 0..BEACONS_PER_MINUTE {
            assert!(answer(&request, remote).is_some());
        }
        assert!(answer(&request, remote).is_none());
    }

    #[test]
    fn a_name_with_a_hidden_character_or_too_long_is_refused() {
        let status = |name: &str| Status {
            name: name.to_owned(),
            players: 0,
            max_players: 1,
            release_id: None,
        };
        status("server #1").check().unwrap();
        for name in ["", "two\nlines", &"x".repeat(MAX_NAME_BYTES + 1)] {
            assert!(matches!(status(name).check(), Err(Error::BadStatus)));
        }
    }
}
