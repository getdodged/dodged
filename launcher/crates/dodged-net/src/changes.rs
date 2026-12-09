//! Change offers of games — `dodged/changes/1` (protocol §5.5;
//! docs/source-changes-design.md §5, §9а). A node gives away the offers it
//! holds for a game: its own first, then the offers of others whose objects
//! it keeps. The asker checks every offer by itself; a node can leave an
//! offer out or name a stale one, but not forge one.
//!
//! - [`Offers`] is what a node gives away; the layer above fills it.
//! - [`ChangesProtocol`] answers requests from it.
//! - [`ask`] is a client asking one node; the role's search of many is
//!   `net_role::session` (`FindOffers`).
//!
//! Formats and acceptance rules are in `dodged_sdk_proto::change`; main
//! applies them, the role only carries the bytes.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use anyhow::{ensure, Context, Result};
pub use dodged_sdk_proto::change::ALPN as CHANGES_ALPN;
use dodged_sdk_proto::change::{self as proto, MAX_RESPONSE_BYTES, RESET_BUSY, RESET_REQUEST};
use iroh::{
    endpoint::{Connection, RecvStream},
    protocol::{AcceptError, ProtocolHandler},
    Endpoint, EndpointAddr,
};
use tokio::time::timeout;

use crate::serve::{open, reply, Requests, ASK_TIMEOUT};

/// The offers of one game a node gives away.
#[derive(Debug, Default)]
struct Held {
    own: Vec<Vec<u8>>,
    others: Vec<Vec<u8>>,
}

/// The offers a node gives away, by GameKey. The layer above fills it.
#[derive(Debug, Default)]
pub struct Offers(Mutex<HashMap<[u8; 32], Held>>);

impl Offers {
    /// Replaces the offers of `game`: `own` are this node's, `others` the
    /// offers of other wallets whose objects it keeps. Both empty: the node
    /// has nothing for the game.
    pub fn set(&self, game: [u8; 32], own: Vec<Vec<u8>>, others: Vec<Vec<u8>>) {
        let mut games = self.0.lock().expect("offers lock");
        if own.is_empty() && others.is_empty() {
            games.remove(&game);
        } else {
            games.insert(game, Held { own, others });
        }
    }

    /// The response for `game`: its own offers first, at most 32 in all.
    fn response(&self, game: &[u8; 32]) -> Vec<u8> {
        let games = self.0.lock().expect("offers lock");
        let offers = games.get(game).map(|held| {
            let all = held.own.iter().chain(&held.others);
            all.take(proto::MAX_OFFERS).cloned().collect::<Vec<_>>()
        });
        proto::response(&offers.unwrap_or_default())
    }
}

/// Serves `changes/1` from [`Offers`], within the limits of [`Requests`].
#[derive(Clone, Debug)]
pub struct ChangesProtocol {
    offers: Arc<Offers>,
    controller: Option<crate::ServeController>,
}

impl ChangesProtocol {
    pub fn new(offers: Arc<Offers>) -> Self {
        Self {
            offers,
            controller: None,
        }
    }

    pub fn with_controller(mut self, controller: crate::ServeController) -> Self {
        self.controller = Some(controller);
        self
    }
}

/// The request on `recv`: exactly 32 bytes, then the end of the stream.
async fn read_request(recv: &mut RecvStream) -> Option<[u8; 32]> {
    let request = timeout(ASK_TIMEOUT, recv.read_to_end(32))
        .await
        .ok()?
        .ok()?;
    request.try_into().ok()
}

impl ProtocolHandler for ChangesProtocol {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let mut requests =
            Requests::new(&connection, RESET_BUSY).with_controller(self.controller.clone());
        while let Some((send, mut recv)) = requests.next().await {
            let game = read_request(&mut recv).await.ok_or(RESET_REQUEST);
            reply(send, game.map(|game| self.offers.response(&game))).await;
        }
        Ok(())
    }
}

/// The response of one stream of `connection` to the request for `game`:
/// at most [`MAX_RESPONSE_BYTES`] within [`ASK_TIMEOUT`].
async fn exchange(connection: &Connection, game: &[u8; 32]) -> Result<Vec<Vec<u8>>> {
    let exchange = async {
        let (mut send, mut recv) = connection.open_bi().await?;
        send.write_all(game).await?;
        send.finish()?;
        let mut len = [0; 2];
        recv.read_exact(&mut len).await?;
        let len = usize::from(u16::from_le_bytes(len));
        ensure!(len + 2 <= MAX_RESPONSE_BYTES, "response too long");
        let mut message = vec![0; len];
        recv.read_exact(&mut message).await?;
        proto::read_response(&message).context("not a response")
    };
    timeout(ASK_TIMEOUT, exchange).await.context("timed out")?
}

/// The offers of `game` the node at `addr` gives away, as it gave them: at
/// most 32, not checked; a connection and a request within [`ASK_TIMEOUT`]
/// each. The one who takes them checks each one (§5.5),
/// the cheap checks first (`sources::offers` of the launcher).
pub async fn ask(endpoint: &Endpoint, addr: EndpointAddr, game: [u8; 32]) -> Result<Vec<Vec<u8>>> {
    let connection = open(endpoint, addr, CHANGES_ALPN).await?;
    let offers = exchange(&connection, &game).await;
    connection.close(0u32.into(), b"done");
    offers
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use iroh::{
        endpoint::{presets, ReadError, ReadToEndError},
        protocol::Router,
        RelayMode, SecretKey,
    };

    use super::*;
    use crate::serve::REQUESTS_PER_MINUTE;

    const GAME: [u8; 32] = [0x50; 32];

    /// An endpoint with key `seed` on loopback, without a relay.
    async fn endpoint(seed: u8) -> Result<Endpoint> {
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::from_bytes(&[seed; 32]))
            .clear_address_lookup()
            .clear_ip_transports()
            .bind_addr((Ipv4Addr::LOCALHOST, 0))?
            .relay_mode(RelayMode::Disabled)
            .clear_relay_transports()
            .bind()
            .await?;
        Ok(endpoint)
    }

    fn loopback(endpoint: &Endpoint) -> EndpointAddr {
        let bound = endpoint.bound_sockets();
        let port = bound.iter().find(|addr| addr.is_ipv4()).unwrap().port();
        EndpointAddr::new(endpoint.id()).with_ip_addr((Ipv4Addr::LOCALHOST, port).into())
    }

    /// A node that serves `protocol` under the ALPN of the offers.
    async fn node<P: ProtocolHandler>(protocol: P) -> Result<Router> {
        let router = Router::builder(endpoint(100).await?)
            .accept(CHANGES_ALPN, protocol)
            .spawn();
        Ok(router)
    }

    /// Two nodes in one process: the asker gets the offers of the game as
    /// the node holds them, its own first, nothing for another game, and
    /// nothing once the node took them back. The checks of an offer are
    /// the taker's (`dodged_sdk_proto::change`, its vectors).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_asker_gets_the_offers_of_the_game() -> Result<()> {
        let offers = Arc::<Offers>::default();
        let (own, others) = (vec![vec![1; 300], vec![2; 40]], vec![vec![3; 1024]]);
        offers.set(GAME, own.clone(), others.clone());
        let router = node(ChangesProtocol::new(offers.clone())).await?;
        let client = endpoint(1).await?;
        let addr = loopback(router.endpoint());

        let found = ask(&client, addr.clone(), GAME).await?;
        assert_eq!(found, [own, others].concat());
        let other = ask(&client, addr.clone(), [0x51; 32]).await?;
        assert!(other.is_empty(), "nothing for another game");
        // The node takes its offers back.
        offers.set(GAME, Vec::new(), Vec::new());
        assert!(ask(&client, addr, GAME).await?.is_empty());
        client.close().await;
        router.shutdown().await?;
        Ok(())
    }

    /// The answer to the bytes `request` on a stream of its own: the offers,
    /// or the code the node reset the stream with.
    async fn raw(connection: &Connection, request: &[u8]) -> Result<Vec<Vec<u8>>, u64> {
        let (mut send, mut recv) = connection.open_bi().await.unwrap();
        send.write_all(request).await.unwrap();
        send.finish().unwrap();
        match recv.read_to_end(MAX_RESPONSE_BYTES).await {
            Ok(bytes) => Ok(proto::read_response(&bytes[2..]).unwrap()),
            Err(ReadToEndError::Read(ReadError::Reset(code))) => Err(code.into_inner()),
            Err(error) => panic!("{error}"),
        }
    }

    /// A response holds 32 offers at most, the node's own first; what is not
    /// 32 bytes is reset with "request", and a connection gets 16 answers a
    /// minute, then "busy".
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_node_keeps_its_limits() -> Result<()> {
        let offers = Arc::<Offers>::default();
        let own = (0..20u8).map(|i| vec![i; 900]).collect::<Vec<_>>();
        let others = (0..20u8).map(|i| vec![100 + i; 900]).collect::<Vec<_>>();
        offers.set(GAME, own.clone(), others.clone());
        let router = node(ChangesProtocol::new(offers)).await?;
        let client = endpoint(1).await?;
        let addr = loopback(router.endpoint());
        let connection = crate::connect(&client, addr, CHANGES_ALPN).await?;
        let full = raw(&connection, &GAME).await.unwrap();
        assert_eq!(full, [own, others[..12].to_vec()].concat());
        for (case, request) in [
            ("short", vec![0x50; 31]),
            ("long", vec![0x50; 33]),
            ("empty", vec![]),
        ] {
            let answer = raw(&connection, &request).await;
            assert_eq!(answer, Err(RESET_REQUEST.into()), "{case}");
        }
        for _ in 4..REQUESTS_PER_MINUTE {
            assert!(raw(&connection, &GAME).await.is_ok());
        }
        assert_eq!(raw(&connection, &GAME).await, Err(RESET_BUSY.into()));
        client.close().await;
        router.shutdown().await?;
        Ok(())
    }

    /// A node that answers every request with the same bytes.
    #[derive(Clone, Debug)]
    struct Liar(Vec<u8>);

    impl ProtocolHandler for Liar {
        async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
            while let Ok((mut send, mut recv)) = connection.accept_bi().await {
                let _ = recv.read_to_end(32).await;
                let _ = send.write_all(&self.0).await;
                let _ = send.finish();
            }
            Ok(())
        }
    }

    /// A response over the limit, garbage, an array of 33 and a cut answer
    /// are errors of the asker, not offers.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_bad_response_is_an_error() -> Result<()> {
        let client = endpoint(1).await?;
        let mut too_many = vec![0x98, 33];
        too_many.extend((0..33).flat_map(|_| [0x41, 7]));
        let framed = |message: &[u8]| {
            let len = (message.len() as u16).to_le_bytes();
            [&len[..], message].concat()
        };
        for (case, answer) in [
            ("over the limit", [&[0xff, 0x80][..], &[0; 64]].concat()),
            ("not CBOR", framed(&[0xff])),
            ("not an array", framed(&[0x41, 7])),
            ("33 offers", framed(&too_many)),
            ("cut short", framed(&[0x81, 0x41, 7])[..4].to_vec()),
        ] {
            let router = node(Liar(answer)).await?;
            let addr = loopback(router.endpoint());
            let asked = ask(&client, addr, GAME).await;
            assert!(asked.is_err(), "{case}");
            router.shutdown().await?;
        }
        let good = node(Liar(proto::response(&[vec![7; 10]]))).await?;
        let addr = loopback(good.endpoint());
        let asked = ask(&client, addr, GAME).await?;
        assert_eq!(asked, [vec![7; 10]]);
        good.shutdown().await?;
        client.close().await;
        Ok(())
    }

    /// A node that never answers costs the asker [`ASK_TIMEOUT`] for the
    /// connection, as at `peers/1` ([`crate::serve::open`]), not the
    /// longer timeout of a download.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_silent_node_is_given_up_after_the_ask_timeout() -> Result<()> {
        let client = endpoint(1).await?;
        let silent = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        let id = SecretKey::from_bytes(&[9; 32]).public();
        let addr = EndpointAddr::new(id).with_ip_addr(silent.local_addr()?);
        let started = std::time::Instant::now();
        assert!(ask(&client, addr, GAME).await.is_err());
        // The lower bound shows the asker waited for the node, not failed at
        // once; the upper one that it gave up at `ASK_TIMEOUT`.
        let elapsed = started.elapsed();
        let second = std::time::Duration::from_secs(1);
        assert!(elapsed >= ASK_TIMEOUT - second, "{elapsed:?}");
        assert!(elapsed < ASK_TIMEOUT + 2 * second, "{elapsed:?}");
        client.close().await;
        Ok(())
    }
}
