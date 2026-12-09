//! The smallest server of a DODGED game: it is found by the server browser,
//! lets licensed players in and tells the others why not.
//!
//! `cargo run -p dodged-serve --example minimal_server -- <mainnet|testnet> <GameKey hex> <port>`
//!
//! The game connection here is TCP on `<port>`; the beacon is UDP on the
//! same number. What goes over it (how the bytes travel is the game's own
//! business, protocol §9):
//!
//! ```text
//! game   → server   client_nonce: 32
//! server → game     server_hello: 96 ‖ server_nonce: 32
//! game   → server   ticket_len: u16 LE ‖ ticket            (get_auth_ticket)
//! server → game     0x00 — come in, or 0x01 ‖ the reason as a line of text
//! ```
use dodged_serve::{Config, GameKey, Network, Player, Server, Status};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// A login that is not over in this time is dropped: a silent connection
/// holds nothing for long.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10);

type Failure = Box<dyn std::error::Error + Send + Sync>;

#[tokio::main]
async fn main() -> Result<(), Failure> {
    let usage = "usage: minimal_server <mainnet|testnet> <GameKey hex> <port>";
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [network, game, port] = &args[..] else {
        return Err(usage.into());
    };
    let network = match network.as_str() {
        "mainnet" => Network::Mainnet,
        "testnet" => Network::Testnet,
        _ => return Err(usage.into()),
    };
    let game = GameKey::from_hex(game).ok_or(usage)?;
    let port: u16 = port.parse()?;

    let mut config = Config::new(network, game, "server-state");
    config.dht_listen.set_port(port);
    let server = Arc::new(Server::new(config)?);
    let status = Status {
        name: "Minimal server".into(),
        players: 0,
        max_players: 16,
        release_id: None,
    };
    let beacon = server.announce(port, status).await?;
    let fingerprint: String = server
        .fingerprint()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    println!("beacon on UDP {beacon}, fingerprint {fingerprint}");

    let listener = TcpListener::bind(("0.0.0.0", port)).await?;
    loop {
        let (stream, from) = listener.accept().await?;
        let server = server.clone();
        tokio::spawn(async move {
            let login = tokio::time::timeout(LOGIN_TIMEOUT, login(&server, stream, from.ip()));
            match login.await {
                Ok(Ok(player)) => println!("{from}: {} ({}) is in", player.name, player.player_id),
                Ok(Err(why)) => println!("{from}: refused: {why}"),
                Err(_) => println!("{from}: the login took too long"),
            }
        });
    }
}

/// One login: the hello, the nonce, the ticket, the license.
async fn login(server: &Server, mut stream: TcpStream, from: IpAddr) -> Result<Player, Failure> {
    let mut client_nonce = [0u8; 32];
    stream.read_exact(&mut client_nonce).await?;
    // Too many logins from this address or /64 this minute: just close.
    let nonce = server
        .nonce(from)
        .ok_or("too many logins from this address")?;
    stream
        .write_all(&server.server_hello(&client_nonce))
        .await?;
    stream.write_all(&nonce).await?;
    let mut ticket = vec![0u8; stream.read_u16_le().await?.into()];
    stream.read_exact(&mut ticket).await?;

    let verdict = match server.admit(&ticket, &nonce) {
        Err(refusal) => Err(refusal.to_string()),
        Ok(player) => match server.licensed(&player).await {
            Ok(true) => Ok(player),
            Ok(false) => Err("this wallet has no license of the game".into()),
            Err(error) => Err(format!(
                "the license could not be checked, try again: {error}"
            )),
        },
    };
    match verdict {
        Ok(player) => {
            stream.write_all(&[0]).await?;
            // The game goes on from here, with `player.player_id` as the player.
            Ok(player)
        }
        Err(why) => {
            stream.write_all(format!("\u{1}{why}\n").as_bytes()).await?;
            Err(why.into())
        }
    }
}
