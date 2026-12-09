//! The server side of a DODGED game (docs/sdk-for-games.md §6; protocol
//! §3.6, §3.10, §8, §9): what a dedicated server needs to be found by the
//! launcher's server browser, to let a player in and to sell goods — without
//! a launcher, a wallet or any server of an operator.
//!
//! ```no_run
//! # async fn run(game_key: dodged_serve::GameKey, client_nonce: [u8; 32], ticket: Vec<u8>,
//! # from: std::net::IpAddr) -> Result<(), Box<dyn std::error::Error>> {
//! use dodged_serve::{Config, Network, Server, Status};
//! let server = Server::new(Config::new(Network::Mainnet, game_key, "state"))?;
//! // 1. Be found: the DHT announce and the signed beacon.
//! let status = Status { name: "My server".into(), players: 0, max_players: 60, release_id: None };
//! server.announce(2302, status).await?;
//! // 2. A game connected and sent its nonce: prove the key, issue a nonce.
//! let hello = server.server_hello(&client_nonce);
//! // At most NONCES_PER_MINUTE per source; `None` — close the connection.
//! let Some(nonce) = server.nonce(from) else { return Ok(()) };
//! // 3. Its ticket came back: who is it, and does the wallet own the game.
//! let player = server.admit(&ticket, &nonce)?;
//! if !server.licensed(&player).await? { /* refuse: no license */ }
//! # let _ = hello; Ok(()) }
//! ```
//!
//! One [`Server`] serves one game. The player's wallet keys never reach a
//! server: it sees the public key of the ticket and nothing else. Every read
//! of TON is checked by liteserver proofs from the root of trust built into
//! `dodged-ton`; the liteservers only carry answers.
mod admit;
mod announce;
mod chain;
mod invoice;
mod key;

pub use admit::{Player, Refusal, Wallet, MAX_NONCES};
pub use announce::{Status, MAX_NAME_BYTES};
pub use chain::UNPAID_RECHECK_SECS;
pub use dodged_sdk_proto::dht::MAINLINE_BOOTSTRAP;
pub use dodged_sdk_proto::ids::GameKey;
/// The receipt key of a payment by a repeatable invoice:
/// `SHA-256(0x00 ‖ 0x50 ‖ item ‖ nonce BE)` (protocol §7.3). The key of a
/// one-time invoice is its `item`; [`Invoice::receipt_key`] picks the rule.
pub use dodged_sdk_proto::receipt_key;
pub use dodged_ton::lite::config::Network;
pub use dodged_ton::lite::pool::ReadError;
pub use ed25519_dalek::SigningKey;
pub use invoice::{sign_invoice, Invoice, SignedInvoice};
pub use key::load_or_create_key;

use dodged_sdk_proto::beacon;
use dodged_sdk_proto::dht::SourceLimiter;
use dodged_ton::lite::config::{embedded_liteservers, liteservers};
use dodged_ton::lite::pool::{merge_servers, Adnl, LiteTransport, TonReader};
use dodged_ton::lite::transport::LiteServer;
use dodged_ton::Family;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Login nonces issued to one source — an IPv4 address or an IPv6 /64 — a
/// minute ([`Server::nonce`]).
pub const NONCES_PER_MINUTE: u32 = 10;

/// Why a call of the library failed. A refused ticket is not an error of the
/// server: it is a [`Refusal`].
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("key file {path}: {source}")]
    KeyFile {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("key file {0} does not hold a 32-byte key")]
    BadKeyFile(PathBuf),
    /// [`Config::liteservers`] is not a readable `global.config.json`.
    #[error("liteserver list {0} is not a global.config.json")]
    BadLiteservers(PathBuf),
    /// The UDP socket of the DHT did not open.
    #[error("Mainline DHT: {0}")]
    Dht(#[source] librqbit_dht::Error),
    /// [`Server::announce`] was called twice.
    #[error("the server is announced already")]
    Announced,
    /// [`Server::set_status`] before [`Server::announce`].
    #[error("the server is not announced yet")]
    NotAnnounced,
    /// The server name is empty, over [`MAX_NAME_BYTES`] bytes or has a
    /// hidden character, or the game port is 0.
    #[error("the server name or the game port cannot go into a beacon")]
    BadStatus,
    /// No proven answer: the liteservers are unreachable, stale or lying.
    /// It is neither "licensed" nor "not licensed" — ask again later.
    #[error("TON read: {0}")]
    Ton(#[from] ReadError),
    /// The GameKey names a record that was registered and never configured.
    #[error("the record of the game is not configured in the store")]
    NotConfigured,
    /// [`Server::invoice`] without [`Config::invoice_key`].
    #[error("the server has no invoice key")]
    NoInvoiceKey,
    /// [`Server::invoice_usd`] before the UsdRate of the network has a rate.
    #[error("the rate of the network is not known yet")]
    NoRate,
    /// Item 0 is the license: it is sold at the price of the record only.
    #[error("an invoice cannot sell item 0, the license")]
    ItemZero,
    #[error("an invoice cannot have amount 0")]
    AmountZero,
    /// [`Server::invoice_usd`]: the sum in GRAM does not fit an invoice
    /// (`u64` nanoGRAM).
    #[error("the invoice amount is too large")]
    AmountTooLarge,
    #[error("the invoice title is over 64 bytes or has a hidden character")]
    BadTitle,
}

/// Where a server lives and what it serves.
#[derive(Clone, Debug)]
pub struct Config {
    pub network: Network,
    /// The game of this server: tickets and beacons name it.
    pub game_key: GameKey,
    /// The server's own directory: its key `server.key` (created on the
    /// first start) and the proven chain state `ton-trust-<network>.json`.
    pub state_dir: PathBuf,
    /// The file of the invoice key (32 bytes, [`load_or_create_key`]), for
    /// [`Server::invoice`]. Keep it on the server only: with this key anyone
    /// writes himself any price.
    pub invoice_key: Option<PathBuf>,
    /// A `global.config.json` with more liteservers, added to the list built
    /// into `dodged-ton`. Only its servers are read: the root of trust is
    /// the build's.
    pub liteservers: Option<PathBuf>,
    /// The UDP socket of the DHT and of the beacon. Give it a fixed port and
    /// open that port: the launcher asks the beacon there.
    pub dht_listen: SocketAddr,
    /// Entry nodes of the Mainline DHT, `host:port`: the public names by
    /// default; add or put your own.
    pub dht_bootstrap: Vec<String>,
}

impl Config {
    /// The defaults: the built-in liteservers, the public DHT entry nodes,
    /// a dual-stack UDP socket on a port the OS picks, no invoice key.
    pub fn new(network: Network, game_key: GameKey, state_dir: impl Into<PathBuf>) -> Self {
        Self {
            network,
            game_key,
            state_dir: state_dir.into(),
            invoice_key: None,
            liteservers: None,
            dht_listen: (Ipv6Addr::UNSPECIFIED, 0).into(),
            dht_bootstrap: MAINLINE_BOOTSTRAP.map(String::from).to_vec(),
        }
    }
}

pub(crate) type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// The server side of one game. Its methods take `&self`: share it between
/// tasks in an `Arc`.
pub struct Server<T = Adnl> {
    config: Config,
    key: SigningKey,
    invoice_key: Option<SigningKey>,
    gate: Mutex<admit::Gate>,
    /// Sources of [`Server::nonce`], [`NONCES_PER_MINUTE`] each.
    sources: Mutex<SourceLimiter>,
    chain: chain::Chain<T>,
    announce: Mutex<Option<announce::Announce>>,
    clock: Clock,
}

fn locked<V>(mutex: &Mutex<V>) -> MutexGuard<'_, V> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Server {
    /// Loads the server key of `config.state_dir`, or creates it on the
    /// first start. Nothing goes to the network before
    /// [`announce`](Self::announce) and the first read.
    pub fn new(config: Config) -> Result<Self, Error> {
        let family = Family::embedded(config.network);
        family.ensure_production_ready().map_err(ReadError::from)?;
        let extra = match &config.liteservers {
            Some(path) => std::fs::read_to_string(path)
                .ok()
                .and_then(|json| liteservers(&json).ok())
                .ok_or_else(|| Error::BadLiteservers(path.clone()))?,
            None => Vec::new(),
        };
        let servers = merge_servers(embedded_liteservers(config.network), extra);
        let clock = || {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs())
        };
        Self::with_transport_and_family(config, family, servers, Adnl::default(), clock)
    }
}

impl<T: LiteTransport> Server<T> {
    /// [`Server::new`] over another family, carrier of liteserver answers
    /// and clock: the tests of this crate read recorded answers.
    #[doc(hidden)]
    pub fn with_transport_and_family(
        config: Config,
        family: &'static Family,
        servers: Vec<LiteServer>,
        transport: T,
        clock: impl Fn() -> u64 + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        let key = load_or_create_key(&config.state_dir.join("server.key"))?;
        let invoice_key = config.invoice_key.as_deref().map(key::load_key);
        let invoice_key = invoice_key.transpose()?;
        let clock: Clock = Arc::new(clock);
        let trust = format!("ton-trust-{}.json", config.network.name());
        let reader = TonReader::new(
            config.network,
            config.state_dir.join(trust),
            servers,
            transport,
        )
        .with_clock({
            let clock = clock.clone();
            move || clock()
        });
        let fingerprint = beacon::fingerprint(&key.verifying_key().to_bytes());
        let gate = admit::Gate::new(family.network_id, config.game_key.0, fingerprint);
        Ok(Self {
            chain: chain::Chain::new(reader, clock.clone(), family, config.game_key.0),
            gate: Mutex::new(gate),
            sources: Mutex::new(SourceLimiter::new(NONCES_PER_MINUTE)),
            announce: Mutex::new(None),
            config,
            key,
            invoice_key,
            clock,
        })
    }

    /// The fingerprint of the server key: what the server browser,
    /// `connect.fingerprint` of `context.json` and a ticket name. Put it into
    /// `page.servers` of the manifest to mark the server official.
    pub fn fingerprint(&self) -> [u8; 32] {
        beacon::fingerprint(&self.key.verifying_key().to_bytes())
    }

    /// Announces the game in the Mainline DHT and starts answering the
    /// beacon `DGSRV1` on the same UDP socket ([`Config::dht_listen`]) with
    /// `status` and `game_port`, the port players connect to. The announce
    /// is repeated until the server is dropped. Returns the address of the
    /// socket. Call inside a Tokio runtime.
    pub async fn announce(&self, game_port: u16, status: Status) -> Result<SocketAddr, Error> {
        if locked(&self.announce).is_some() {
            return Err(Error::Announced);
        }
        let started = announce::Announce::start(
            self.config.dht_listen,
            &self.config.dht_bootstrap,
            self.key.clone(),
            self.config.game_key,
            game_port,
            status,
        )
        .await?;
        let address = started.listen_addr();
        let mut announce = locked(&self.announce);
        if announce.is_some() {
            return Err(Error::Announced);
        }
        *announce = Some(started);
        Ok(address)
    }

    /// What the beacon answers from now on: call it when a player comes or
    /// leaves.
    pub fn set_status(&self, status: Status) -> Result<(), Error> {
        let announce = locked(&self.announce);
        announce
            .as_ref()
            .ok_or(Error::NotAnnounced)?
            .set_status(status)
    }

    /// The answer to the 32 bytes a game sends first: the server key and its
    /// signature of them. The game checks it against the fingerprint it was
    /// given before it asks the launcher for a ticket.
    pub fn server_hello(&self, client_nonce: &[u8; 32]) -> [u8; 96] {
        beacon::hello(&self.key, client_nonce)
    }

    /// A one-time number for one login of a game connected from `from`:
    /// send it to the game after the hello. A ticket is accepted for it once
    /// and within 60 s. A source — an IPv4 address or an IPv6 /64 — gets at
    /// most [`NONCES_PER_MINUTE`] a minute; `None` past that: close the
    /// connection. This computer (loopback) is not counted: a server behind
    /// a local proxy passes the player's real address. At most
    /// [`MAX_NONCES`] wait at once and the oldest give way, so a flood from
    /// many addresses pushes waiting nonces out: the server itself bounds
    /// the logins it holds open. Issue one per connection, after the game
    /// sent its own nonce.
    pub fn nonce(&self, from: IpAddr) -> Option<[u8; 32]> {
        if !locked(&self.sources).admit(from, Instant::now()) {
            return None;
        }
        let mut nonce = [0u8; 32];
        getrandom::getrandom(&mut nonce).expect("OS randomness");
        locked(&self.gate).issue(nonce, (self.clock)());
        Some(nonce)
    }

    /// The player of a ticket for `nonce`: the wallet signed the device's
    /// delegation, the device signed this game, this server and this nonce.
    /// The nonce is spent by the call, whatever its outcome. The license is
    /// the next check: [`licensed`](Self::licensed).
    pub fn admit(&self, ticket: &[u8], nonce: &[u8; 32]) -> Result<Player, Refusal> {
        locked(&self.gate).admit(ticket, nonce, (self.clock)())
    }

    /// Whether the player may play: the game is free now (its price in
    /// force is 0), or the license of the player's wallet is paid — read
    /// from TON with proofs. A paid license is remembered for the life of
    /// the process (licenses are not revoked); "not paid" is read again at
    /// most once in [`UNPAID_RECHECK_SECS`] per player. An error is not
    /// "no": the chain could not be read.
    pub async fn licensed(&self, player: &Player) -> Result<bool, Error> {
        self.chain.licensed(&player.wallet.address).await
    }

    /// Whether the player's wallet paid the receipt `receipt_key` of this
    /// game ([`Invoice::receipt_key`]): the proof to hand the goods over.
    /// "Not paid" is read again at most once in [`UNPAID_RECHECK_SECS`] per
    /// receipt, at a new head of TON at most as often for the whole server. **A paid key stays paid
    /// forever:** keep the keys you gave goods for on the server's disk and
    /// give the goods once per key (docs/sdk-for-games.md §6, "Товары").
    pub async fn paid(&self, player: &Player, receipt_key: &[u8; 32]) -> Result<bool, Error> {
        self.chain.paid(&player.wallet.address, receipt_key).await
    }

    /// The VIP of the player's wallet (protocol §3.13): `Some(until)`, the
    /// Unix time it runs to, while it holds; `None` when the wallet has none
    /// or it is over. Read from the wallet's `VipPass` with proofs at a new
    /// head of TON. An open
    /// period is remembered up to its time (a period never ends early); "no
    /// VIP" is read again at most once in [`UNPAID_RECHECK_SECS`] per player.
    /// An error is not "no". **VIP says "this wallet paid for VIP" and nothing
    /// more:** a player building custom `BuyVip` + `UpdatePlan` can route up to 85 %
    /// to addresses of their own (paying only the 15 % Treasury floor and gas),
    /// so give decorations for it, not goods of value.
    pub async fn vip(&self, player: &Player) -> Result<Option<u64>, Error> {
        let until = self.chain.vip(&player.wallet.address).await?;
        Ok((until != 0).then_some(until.into()))
    }

    /// Signs `invoice` of this game with the invoice key of
    /// [`Config::invoice_key`]: the bytes the game passes to `pay_invoice`.
    pub fn invoice(&self, invoice: &Invoice) -> Result<SignedInvoice, Error> {
        let key = self.invoice_key.as_ref().ok_or(Error::NoInvoiceKey)?;
        sign_invoice(key, &self.config.game_key, invoice)
    }

    /// [`invoice`](Self::invoice) priced in dollars: `usd` micro-USD₮
    /// (6 decimals) is written into `amount` as GRAM at `lastRate` of the
    /// UsdRate of the network, read with proofs now (protocol §3.14). The
    /// contract takes GRAM, and the rate moves: give such an invoice a
    /// `valid_until` of minutes, not of days. One `item` — one price in
    /// dollars.
    pub async fn invoice_usd(&self, invoice: &Invoice, usd: u64) -> Result<SignedInvoice, Error> {
        let rate = self.chain.rate().await?;
        let amount = gram_of_dollars(usd, &rate)?;
        self.invoice(&Invoice {
            amount,
            ..invoice.clone()
        })
    }
}

/// GRAM (nanoGRAM) of `usd` micro-USD₮ at `rate` (nanoGRAM per 1 USD₮),
/// rounded up as `usdToGram` rounds (`dodged_ton::usd_rate::gram_at`);
/// rate 0 — none yet.
fn gram_of_dollars(usd: u64, rate: &num_bigint::BigUint) -> Result<u64, Error> {
    let nano = dodged_ton::usd_rate::gram_at(&num_bigint::BigUint::from(usd), rate)
        .ok_or(Error::NoRate)?;
    u64::try_from(nano).map_err(|_| Error::AmountTooLarge)
}

#[cfg(test)]
mod usd_tests {
    use super::*;

    /// Dollars become GRAM at the rate, rounded up; no rate, no invoice.
    #[test]
    fn an_invoice_in_dollars_is_gram_at_the_rate() {
        let rate = num_bigint::BigUint::from(956_551_378u64);
        assert_eq!(gram_of_dollars(5_000_000, &rate).unwrap(), 4_782_756_890);
        assert_eq!(gram_of_dollars(1, &rate).unwrap(), 957);
        let none = gram_of_dollars(5_000_000, &num_bigint::BigUint::ZERO);
        assert!(matches!(none, Err(Error::NoRate)));
        // A sum whose GRAM do not fit an invoice says so, not «amount 0».
        let huge = gram_of_dollars(u64::MAX, &rate);
        assert!(matches!(huge, Err(Error::AmountTooLarge)));
    }
}
