//! The SDK channel between a game and the launcher's main process (protocol
//! §7.3; for a game developer — docs/sdk-for-games.md): a pair of anonymous
//! pipes per launch. A frame is a `u32` little-endian length and one message
//! of at most 64 KiB in deterministic CBOR (RFC 8949 §4.2; the subset in
//! [`crate::cbor`]). **The channel names the game**, never a field of a
//! request: main serves each channel with the GameKey of the game it
//! launched, sends it in `Welcome` and signs tickets for it. A frame that is
//! not a canonical call closes the channel. Transcript:
//! `store/spec/vectors/sdk/transcript.json`.
use crate::cbor::{encode_map, get_32, get_u, Map, Value};
use std::{
    io::{self, Read, Write},
    time::Instant,
};

/// The version of the frames: `Hello {1}` of the game, `Welcome {1}` of the
/// launcher. What a launcher can do beyond it is in `Welcome {2: features}`.
pub const VERSION: u64 = 1;
pub const MAX_FRAME: usize = 64 * 1024;

/// Message kind, key 0 of every message.
pub mod kind {
    /// Game → launcher, first: `{0: 1, 1: version}`.
    pub const HELLO: u64 = 1;
    /// Launcher → game: the keys of [`super::welcome`].
    pub const WELCOME: u64 = 2;
    /// Game → launcher: `{0: 3, 1: rid (u32), 2: method, 3?: arguments}`.
    pub const CALL: u64 = 3;
    /// Launcher → game: `{0: 4, 1: rid, 2: result}` or `{0: 4, 1: rid, 3: error}`.
    pub const REPLY: u64 = 4;
}

/// Keys of `Welcome`.
pub mod welcome {
    /// The launcher's [`super::VERSION`]; when it is not the game's, the
    /// launcher closes the channel after this frame.
    pub const VERSION: u64 = 1;
    pub const FEATURES: u64 = 2;
    /// `{1: calls at once, 2: calls per second, 3: tickets per minute}`.
    pub const LIMITS: u64 = 3;
    /// The GameKey of the channel (32 bytes): a game checks it against its
    /// own (reference-launcher-policy §8, self-check).
    pub const GAME_KEY: u64 = 4;
}

/// Keys of `Welcome {3: limits}`; the values are [`Limits`].
pub mod limit {
    pub const CALLS_AT_ONCE: u64 = 1;
    pub const CALLS_PER_SECOND: u64 = 2;
    pub const TICKETS_PER_MINUTE: u64 = 3;
}

pub mod method {
    /// → `{1: playerId, 2: name}` ([`super::Persona`]).
    pub const GET_PERSONA: u64 = 1;
    /// `{1: server fingerprint (32 B), 2: server nonce (32 B)}` → `{1: ticket}`.
    pub const GET_AUTH_TICKET: u64 = 2;
    /// `{1: invoice BOC, 2: signature (64 B), 3?: nonce (u64)}` →
    /// `{1: receiptKey (32 B), 2: nonce}` ([`super::Paid`]).
    pub const PAY_INVOICE: u64 = 3;
    /// `{1: receiptKey (32 B)}` → `{1: paid}`.
    pub const CHECK_RECEIPT: u64 = 4;
    /// → `{1: until}`: the Unix time the VIP of the player runs to (protocol
    /// §3.13); 0 — no VIP, or it is over.
    pub const GET_VIP: u64 = 5;

    /// The registry name of a method, for the game's journal; `None` for a
    /// method this launcher does not know.
    pub fn name(method: u64) -> Option<&'static str> {
        Some(match method {
            GET_PERSONA => "get_persona",
            GET_AUTH_TICKET => "get_auth_ticket",
            PAY_INVOICE => "pay_invoice",
            CHECK_RECEIPT => "check_receipt",
            GET_VIP => "get_vip",
            _ => return None,
        })
    }
}

/// Fixed error codes of `Reply {3: code}`.
pub mod error {
    pub const NO_ACCESS: u64 = 1;
    pub const NO_CONSENT: u64 = 2;
    pub const RATE_LIMITED: u64 = 3;
    /// Reserved for the friends services (docs/sdk-services-design.md); no
    /// method of v1 answers it.
    pub const NOT_FRIEND: u64 = 4;
    pub const UNAVAILABLE: u64 = 5;
    pub const BAD_ARGS: u64 = 6;
    pub const UNSUPPORTED: u64 = 7;
    /// The launcher has no account: every method of v1 needs one.
    pub const NO_ACCOUNT: u64 = 8;

    /// The registry name of a code, for the game's journal.
    pub fn name(code: u64) -> &'static str {
        match code {
            NO_ACCESS => "NO_ACCESS",
            NO_CONSENT => "NO_CONSENT",
            RATE_LIMITED => "RATE_LIMITED",
            NOT_FRIEND => "NOT_FRIEND",
            UNAVAILABLE => "UNAVAILABLE",
            BAD_ARGS => "BAD_ARGS",
            UNSUPPORTED => "UNSUPPORTED",
            NO_ACCOUNT => "NO_ACCOUNT",
            _ => "?",
        }
    }
}

/// The bit of `method` in `Welcome {2: features}`: bit i is method i + 1.
pub const fn feature(method: u64) -> u64 {
    1 << (method - 1)
}

/// `Welcome {2: features}` of a broker without payments ([`Broker::features`]).
pub const FEATURES: u64 = feature(method::GET_PERSONA) | feature(method::GET_AUTH_TICKET);
/// The payment methods a broker adds to [`FEATURES`] when it serves them.
pub const PAYMENT_FEATURES: u64 = feature(method::PAY_INVOICE) | feature(method::CHECK_RECEIPT);
/// The read of the player's VIP: a broker that reads TON adds it to
/// [`FEATURES`], with payments or without.
pub const VIP_FEATURE: u64 = feature(method::GET_VIP);

/// The receipt key of a payment by a **repeatable** invoice (protocol §7.3):
/// the hash of the TON cell `{item: uint256, nonce: uint64}`, that is
/// `SHA-256(0x00 ‖ 0x50 ‖ item ‖ nonce BE)`. `nonce` is `Purchase.queryId`.
/// The key of a one-time invoice is its `item`.
pub fn receipt_key(item: &[u8; 32], nonce: u64) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::new()
        .chain_update([0x00, 0x50])
        .chain_update(item)
        .chain_update(nonce.to_be_bytes())
        .finalize()
        .into()
}

pub fn write_frame(write: &mut impl Write, message: &Map) -> io::Result<()> {
    let mut frame = vec![0; 4];
    encode_map(message, &mut frame);
    let len = frame.len() - 4;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "frame too large",
        ));
    }
    frame[..4].copy_from_slice(&(len as u32).to_le_bytes());
    write.write_all(&frame)?;
    write.flush()
}

/// `Ok(None)` when the channel ended; `InvalidData` for an oversized or
/// non-canonical frame.
pub fn read_frame(read: &mut impl Read) -> io::Result<Option<Map>> {
    let mut len = [0u8; 4];
    match read.read_exact(&mut len) {
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        other => other?,
    }
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut body = vec![0; len];
    read.read_exact(&mut body)?;
    match Value::decode(&body) {
        Some(Value::M(map)) => Ok(Some(map)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "malformed frame",
        )),
    }
}

/// The player as a game sees it: the global DODGED id (`dg_…`, the same in
/// every game and server) and the nickname. No keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Persona {
    pub id: String,
    pub name: String,
}

impl Persona {
    pub fn to_map(&self) -> Map {
        Map::from([
            (1, Value::T(self.id.clone())),
            (2, Value::T(self.name.clone())),
        ])
    }
    pub fn from_map(map: &Map) -> Option<Self> {
        Some(Self {
            id: crate::cbor::get_t(map, 1)?.to_owned(),
            name: crate::cbor::get_t(map, 2)?.to_owned(),
        })
    }
}

/// What `pay_invoice` answers: the receipt the payment creates and the nonce
/// it was sent with (`Purchase.queryId`) — the game's own, or the launcher's
/// when the game gave none. **Sent, not paid:** the goods are given by
/// `check_receipt` or by the server's own read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Paid {
    pub receipt_key: [u8; 32],
    pub nonce: u64,
}

/// What main does for the game on the other end of one channel.
pub trait Broker {
    fn persona(&mut self) -> Result<Persona, u64>;
    /// A signed `ticket/3` (`ticket::Ticket`) for `game_key`, this server
    /// and nonce. `game_key` is the channel's ([`serve`]), never a value
    /// from the game's request.
    fn auth_ticket(
        &mut self,
        game_key: &[u8; 32],
        server_fingerprint: &[u8; 32],
        server_nonce: &[u8; 32],
    ) -> Result<Vec<u8>, u64>;
    /// Pays a developer invoice of `game_key` (the channel's) after the
    /// player's confirmation in a launcher window, with the game's `nonce`
    /// or its own.
    fn pay_invoice(
        &mut self,
        _game_key: &[u8; 32],
        _invoice_boc: &[u8],
        _signature: &[u8; 64],
        _nonce: Option<u64>,
    ) -> Result<Paid, u64> {
        Err(error::UNSUPPORTED)
    }
    /// Whether the receipt `receipt_key` of `game_key` (the channel's) is paid.
    fn check_receipt(
        &mut self,
        _game_key: &[u8; 32],
        _receipt_key: &[u8; 32],
    ) -> Result<bool, u64> {
        Err(error::UNSUPPORTED)
    }
    /// The Unix time the VIP of the player runs to; 0 — no VIP, or it is
    /// over. Nothing else of the player's contract goes to the game.
    fn vip(&mut self) -> Result<u32, u64> {
        Err(error::UNSUPPORTED)
    }
    /// `Welcome {2: features}`: a broker with payments adds
    /// [`PAYMENT_FEATURES`], one that reads the VIP — [`VIP_FEATURE`].
    fn features(&self) -> u64 {
        FEATURES
    }
    /// [`serve`] answered a call of `method` with the error `code`: the
    /// broker writes the reason to the game's journal. The frame carries the
    /// code only.
    fn refused(&mut self, _method: u64, _code: u64) {}
    /// [`serve`] closes the channel for `why` (a frame that is not a
    /// canonical call, another frame version): for the same journal.
    fn closed(&mut self, _why: &str) {}
}

struct Bucket {
    tokens: f64,
    burst: f64,
    per_second: f64,
    at: Option<Instant>,
}

impl Bucket {
    fn new(burst: f64, per_second: f64) -> Self {
        Self {
            tokens: burst,
            burst,
            per_second,
            at: None,
        }
    }
    fn take(&mut self, now: Instant) -> bool {
        if let Some(at) = self.at {
            let refill = now.saturating_duration_since(at).as_secs_f64() * self.per_second;
            self.tokens = (self.tokens + refill).min(self.burst);
        }
        self.at = Some(now);
        let ok = self.tokens >= 1.0;
        if ok {
            self.tokens -= 1.0;
        }
        ok
    }
}

/// Technical limits. The caller keeps them per game across channels, so a
/// relaunch does not reset them. Calls are served one at a time. Tickets: a
/// burst of [`Self::TICKET_BURST`], then [`Self::TICKETS_PER_MINUTE`].
pub struct Limits {
    calls: Bucket,
    tickets: Bucket,
}

impl Limits {
    pub const CALLS_AT_ONCE: u64 = 1;
    pub const CALLS_PER_SECOND: f64 = 20.0;
    pub const TICKET_BURST: f64 = 4.0;
    pub const TICKETS_PER_MINUTE: f64 = 12.0;
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            calls: Bucket::new(Self::CALLS_PER_SECOND, Self::CALLS_PER_SECOND),
            tickets: Bucket::new(Self::TICKET_BURST, Self::TICKETS_PER_MINUTE / 60.0),
        }
    }
}

/// A 64-byte value of `map` (a signature).
fn get_b64(map: &Map, key: u64) -> Option<[u8; 64]> {
    crate::cbor::get_b(map, key)?.try_into().ok()
}

/// Serves one game channel until it ends: `Hello` → `Welcome`, then calls.
/// `game_key` is the GameKey of the game main launched on this channel.
/// The launcher answers every `Hello` with `Welcome` of its own version and,
/// when the game's is another, closes the channel. **A frame that is not a
/// canonical call closes the channel** ([`Broker::closed`] gets the reason).
pub fn serve(
    mut read: impl Read,
    mut write: impl Write,
    game_key: &[u8; 32],
    broker: &mut impl Broker,
    limits: &mut Limits,
) -> io::Result<()> {
    let hello = match read_frame(&mut read) {
        Ok(Some(hello)) => hello,
        Ok(None) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
            broker.closed("the first frame is not canonical CBOR");
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    let (Some(kind::HELLO), Some(version)) = (get_u(&hello, 0), get_u(&hello, 1)) else {
        broker.closed("the first frame is not Hello {0: 1, 1: version}");
        return Ok(());
    };
    let welcome = Map::from([
        (0, Value::U(kind::WELCOME)),
        (welcome::VERSION, Value::U(VERSION)),
        (welcome::FEATURES, Value::U(broker.features())),
        (
            welcome::LIMITS,
            Value::M(Map::from([
                (limit::CALLS_AT_ONCE, Value::U(Limits::CALLS_AT_ONCE)),
                (
                    limit::CALLS_PER_SECOND,
                    Value::U(Limits::CALLS_PER_SECOND as u64),
                ),
                (
                    limit::TICKETS_PER_MINUTE,
                    Value::U(Limits::TICKETS_PER_MINUTE as u64),
                ),
            ])),
        ),
        (welcome::GAME_KEY, Value::B(game_key.to_vec())),
    ]);
    write_frame(&mut write, &welcome)?;
    if version != VERSION {
        broker.closed(&format!(
            "the game speaks frame version {version}, this launcher {VERSION}"
        ));
        return Ok(());
    }
    loop {
        let call = match read_frame(&mut read) {
            Ok(Some(frame)) => match (get_u(&frame, 0), get_u(&frame, 1), get_u(&frame, 2)) {
                (Some(kind::CALL), Some(rid), Some(method)) if rid <= u64::from(u32::MAX) => {
                    Ok((rid, method, frame))
                }
                _ => Err("a frame is not a call {0: 3, 1: rid (u32), 2: method}"),
            },
            Ok(None) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                Err("a frame is not canonical CBOR of at most 64 KiB")
            }
            Err(e) => return Err(e),
        };
        let (rid, method, frame) = match call {
            Ok(call) => call,
            Err(why) => {
                broker.closed(why);
                return Ok(());
            }
        };
        let result = dispatch(method, frame.get(&3), game_key, broker, limits);
        let mut reply = Map::from([(0, Value::U(kind::REPLY)), (1, Value::U(rid))]);
        match result {
            Ok(value) => reply.insert(2, Value::M(value)),
            Err(code) => {
                broker.refused(method, code);
                reply.insert(3, Value::U(code))
            }
        };
        write_frame(&mut write, &reply)?;
    }
}

/// The answer to one call of [`serve`]: the result map, or the error code.
/// The order of the checks decides the code: the call rate first (any
/// method, any arguments), then whether the broker serves the method (its
/// bit in [`Broker::features`]), then the form of the arguments, then the
/// broker. `args` is key 3 of the call (absent — no arguments).
fn dispatch(
    method: u64,
    args: Option<&Value>,
    game_key: &[u8; 32],
    broker: &mut impl Broker,
    limits: &mut Limits,
) -> Result<Map, u64> {
    let empty = Map::new();
    let args = match args {
        Some(Value::M(args)) => Some(args),
        None => Some(&empty),
        Some(_) => None,
    };
    let now = Instant::now();
    match (method, args) {
        _ if !limits.calls.take(now) => Err(error::RATE_LIMITED),
        // A method this broker does not serve, whatever its arguments.
        _ if method::name(method).is_some() && broker.features() & feature(method) == 0 => {
            Err(error::UNSUPPORTED)
        }
        (method::GET_PERSONA, Some(_)) => broker.persona().map(|p| p.to_map()),
        // Unknown argument keys (a gameKey among them) are skipped.
        (method::GET_AUTH_TICKET, Some(args)) => match (get_32(args, 1), get_32(args, 2)) {
            (Some(fp), Some(nonce)) if limits.tickets.take(now) => broker
                .auth_ticket(game_key, &fp, &nonce)
                .map(|ticket| Map::from([(1, Value::B(ticket))])),
            (Some(_), Some(_)) => Err(error::RATE_LIMITED),
            _ => Err(error::BAD_ARGS),
        },
        (method::PAY_INVOICE, Some(args)) => {
            // The nonce is optional; one that is there must be a number.
            let nonce = match args.get(&3) {
                None => Some(None),
                Some(Value::U(nonce)) => Some(Some(*nonce)),
                Some(_) => None,
            };
            match (crate::cbor::get_b(args, 1), get_b64(args, 2), nonce) {
                (Some(boc), Some(signature), Some(nonce)) => broker
                    .pay_invoice(game_key, boc, &signature, nonce)
                    .map(|paid| {
                        Map::from([
                            (1, Value::B(paid.receipt_key.to_vec())),
                            (2, Value::U(paid.nonce)),
                        ])
                    }),
                _ => Err(error::BAD_ARGS),
            }
        }
        (method::CHECK_RECEIPT, Some(args)) => match get_32(args, 1) {
            Some(key) => broker
                .check_receipt(game_key, &key)
                .map(|paid| Map::from([(1, Value::Bool(paid))])),
            None => Err(error::BAD_ARGS),
        },
        (method::GET_VIP, Some(_)) => broker
            .vip()
            .map(|until| Map::from([(1, Value::U(until.into()))])),
        (
            method::GET_PERSONA
            | method::GET_AUTH_TICKET
            | method::PAY_INVOICE
            | method::CHECK_RECEIPT
            | method::GET_VIP,
            None,
        ) => Err(error::BAD_ARGS),
        _ => Err(error::UNSUPPORTED),
    }
}

/// The game side: one call at a time (a call of `pay_invoice` is busy while
/// the payment window is open — call from a thread of its own).
pub struct Client<R, W> {
    read: R,
    write: W,
    next_rid: u64,
    pub welcome: Map,
}

impl<R: Read, W: Write> Client<R, W> {
    /// `Hello` → `Welcome`. A launcher of another frame version is an error
    /// that names its version.
    pub fn connect(mut read: R, mut write: W) -> io::Result<Self> {
        write_frame(
            &mut write,
            &Map::from([(0, Value::U(kind::HELLO)), (1, Value::U(VERSION))]),
        )?;
        let welcome = read_frame(&mut read)?
            .filter(|m| get_u(m, 0) == Some(kind::WELCOME))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no Welcome"))?;
        match get_u(&welcome, welcome::VERSION) {
            Some(VERSION) => {}
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("the launcher speaks frame version {other:?}, this game {VERSION}"),
                ))
            }
        }
        Ok(Self {
            read,
            write,
            next_rid: 1,
            welcome,
        })
    }

    /// The GameKey the launcher serves this channel for; a game compares it
    /// with its own before it trusts the channel.
    pub fn game_key(&self) -> Option<[u8; 32]> {
        get_32(&self.welcome, welcome::GAME_KEY)
    }

    /// The result map, or the error code of the call.
    pub fn call(&mut self, method: u64, args: Map) -> io::Result<Result<Map, u64>> {
        let rid = self.next_rid;
        self.next_rid += 1;
        write_frame(
            &mut self.write,
            &Map::from([
                (0, Value::U(kind::CALL)),
                (1, Value::U(rid)),
                (2, Value::U(method)),
                (3, Value::M(args)),
            ]),
        )?;
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "bad Reply");
        let reply = read_frame(&mut self.read)?.ok_or_else(bad)?;
        if get_u(&reply, 0) != Some(kind::REPLY) || get_u(&reply, 1) != Some(rid) {
            return Err(bad());
        }
        match (reply.get(&2), get_u(&reply, 3)) {
            (Some(Value::M(result)), _) => Ok(Ok(result.clone())),
            (_, Some(code)) => Ok(Err(code)),
            _ => Err(bad()),
        }
    }

    /// `get_vip`: the Unix time the VIP of the player runs to (0 — no VIP),
    /// or the error code of the call.
    pub fn vip(&mut self) -> io::Result<Result<u32, u64>> {
        Ok(match self.call(method::GET_VIP, Map::new())? {
            Ok(vip) => Ok(get_u(&vip, 1)
                .and_then(|until| u32::try_from(until).ok())
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad Reply"))?),
            Err(code) => Err(code),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cbor::get_b;
    use std::io::Cursor;

    const GAME: [u8; 32] = [0x50; 32];
    const PLAYER: &str = "dg_694880ace767be8f127c9fd330373";

    fn frames(messages: &[Map]) -> Vec<u8> {
        let mut out = Vec::new();
        messages
            .iter()
            .for_each(|m| write_frame(&mut out, m).unwrap());
        out
    }
    fn replies(mut bytes: &[u8]) -> Vec<Map> {
        std::iter::from_fn(|| read_frame(&mut bytes).unwrap()).collect()
    }
    fn hello() -> Map {
        Map::from([(0, Value::U(kind::HELLO)), (1, Value::U(VERSION))])
    }
    fn call(rid: u64, method: u64, args: Map) -> Map {
        Map::from([
            (0, Value::U(kind::CALL)),
            (1, Value::U(rid)),
            (2, Value::U(method)),
            (3, Value::M(args)),
            // Unknown fields are ignored.
            (99, Value::A(vec![Value::Bool(true)])),
        ])
    }

    /// A broker whose "ticket" is `gameKey ‖ fingerprint ‖ nonce`: the bytes
    /// show which GameKey main used. It keeps what `serve` told the journal.
    #[derive(Default)]
    struct Fake {
        tickets: u32,
        journal: Vec<String>,
    }
    impl Broker for Fake {
        fn persona(&mut self) -> Result<Persona, u64> {
            Ok(Persona {
                id: PLAYER.into(),
                name: "Vector".into(),
            })
        }
        fn auth_ticket(
            &mut self,
            game: &[u8; 32],
            fp: &[u8; 32],
            nonce: &[u8; 32],
        ) -> Result<Vec<u8>, u64> {
            self.tickets += 1;
            Ok([&game[..], &fp[..], &nonce[..]].concat())
        }
        fn refused(&mut self, method: u64, code: u64) {
            self.journal
                .push(format!("{method}: {}", error::name(code)));
        }
        fn closed(&mut self, why: &str) {
            self.journal.push(format!("closed: {why}"));
        }
    }

    fn served(input: Vec<u8>, broker: &mut impl Broker) -> Vec<Map> {
        let mut out = Vec::new();
        serve(
            Cursor::new(input),
            &mut out,
            &GAME,
            broker,
            &mut Limits::default(),
        )
        .unwrap();
        replies(&out)
    }

    /// The same bytes are asserted by another implementation of the codec.
    #[test]
    fn canonical_encoding_vector() {
        let mut out = Vec::new();
        let args = Map::from([(1, Value::B(vec![7; 2])), (2, Value::T("é".into()))]);
        encode_map(&call(300, method::GET_AUTH_TICKET, args.clone()), &mut out);
        let hex: String = out.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "a500030119012c020203a2014207070262c3a9186381f5");
        assert_eq!(Value::decode(&out), Some(Value::M(call(300, 2, args))));
        for bad in [
            &[0x18, 0x05][..],               // non-shortest head
            &[0xa2, 0x02, 0x00, 0x01, 0x00], // keys not ascending
            &[0xa1, 0x61, 0x61, 0x00],       // text key
            &[0x01, 0x02],                   // trailing byte
            &[0x9a, 0xff, 0xff, 0xff, 0xff], // huge array
        ] {
            assert_eq!(Value::decode(bad), None, "{bad:02x?}");
        }
    }

    #[test]
    fn broker_answers_calls_and_limits_tickets() {
        let ticket_args = Map::from([(1, Value::B(vec![7; 32])), (2, Value::B(vec![13; 32]))]);
        let mut input = vec![hello(), call(1, method::GET_PERSONA, Map::new())];
        input.extend((2..=7).map(|rid| call(rid, method::GET_AUTH_TICKET, ticket_args.clone())));
        input.push(call(
            8,
            method::GET_AUTH_TICKET,
            Map::from([(1, Value::B(vec![1; 3]))]),
        ));
        input.push(call(9, 77, Map::new()));
        let mut broker = Fake::default();
        let replies = served(frames(&input), &mut broker);
        assert_eq!(get_u(&replies[0], 0), Some(kind::WELCOME));
        assert_eq!(get_u(&replies[0], welcome::VERSION), Some(VERSION));
        assert_eq!(get_32(&replies[0], welcome::GAME_KEY), Some(GAME));
        assert_eq!(
            replies[0].keys().copied().collect::<Vec<_>>(),
            [0, 1, 2, 3, 4],
            "Welcome carries no player: get_persona does"
        );
        let Some(Value::M(persona)) = replies[1].get(&2) else {
            panic!("no persona")
        };
        assert_eq!(persona.len(), 2, "playerId and name only");
        assert_eq!(Persona::from_map(persona).unwrap().id, PLAYER);
        let codes: Vec<_> = replies[2..].iter().map(|r| get_u(r, 3)).collect();
        // Burst of 4 tickets, then RATE_LIMITED; bad args; unknown method.
        assert_eq!(
            codes,
            [None, None, None, None, Some(3), Some(3), Some(6), Some(7)]
        );
        assert_eq!(broker.tickets, 4);
        let Some(Value::M(ticket)) = replies[2].get(&2) else {
            panic!("no ticket")
        };
        assert_eq!(get_b(ticket, 1).unwrap()[..32], GAME);
        // Every refusal reached the journal with its method.
        assert_eq!(
            broker.journal,
            [
                "2: RATE_LIMITED",
                "2: RATE_LIMITED",
                "2: BAD_ARGS",
                "77: UNSUPPORTED"
            ]
        );
    }

    /// A broker with payments: the key is `gameKey` xor the first signature
    /// byte, so the reply shows which GameKey main used; key `[1; 32]` is paid.
    struct Paying(Vec<(Vec<u8>, [u8; 64], Option<u64>)>);
    impl Broker for Paying {
        fn persona(&mut self) -> Result<Persona, u64> {
            Err(error::NO_ACCOUNT)
        }
        fn auth_ticket(
            &mut self,
            _: &[u8; 32],
            _: &[u8; 32],
            _: &[u8; 32],
        ) -> Result<Vec<u8>, u64> {
            Err(error::NO_ACCESS)
        }
        fn pay_invoice(
            &mut self,
            game: &[u8; 32],
            boc: &[u8],
            signature: &[u8; 64],
            nonce: Option<u64>,
        ) -> Result<Paid, u64> {
            if signature[0] == 0 {
                return Err(error::NO_CONSENT);
            }
            self.0.push((boc.to_vec(), *signature, nonce));
            Ok(Paid {
                receipt_key: game.map(|b| b ^ signature[0]),
                nonce: nonce.unwrap_or(41),
            })
        }
        fn check_receipt(&mut self, _: &[u8; 32], key: &[u8; 32]) -> Result<bool, u64> {
            Ok(*key == [1; 32])
        }
        fn vip(&mut self) -> Result<u32, u64> {
            Ok(1_800_000_000)
        }
        fn features(&self) -> u64 {
            FEATURES | PAYMENT_FEATURES | VIP_FEATURE
        }
    }

    #[test]
    fn payments_are_served_with_the_channels_game_and_the_games_nonce() {
        let pay = |sig: Vec<u8>| Map::from([(1, Value::B(vec![0xb5, 0xee])), (2, Value::B(sig))]);
        let with_nonce = |nonce: Value| {
            let mut args = pay(vec![7; 64]);
            args.insert(3, nonce);
            args
        };
        let input = vec![
            hello(),
            call(1, method::PAY_INVOICE, pay(vec![7; 64])),
            call(2, method::PAY_INVOICE, pay(vec![0; 64])),
            call(3, method::PAY_INVOICE, pay(vec![7; 63])),
            call(
                4,
                method::PAY_INVOICE,
                Map::from([(2, Value::B(vec![7; 64]))]),
            ),
            call(
                5,
                method::CHECK_RECEIPT,
                Map::from([(1, Value::B(vec![1; 32]))]),
            ),
            call(
                6,
                method::CHECK_RECEIPT,
                Map::from([(1, Value::B(vec![2; 32]))]),
            ),
            call(
                7,
                method::CHECK_RECEIPT,
                Map::from([(1, Value::B(vec![1; 31]))]),
            ),
            call(8, method::PAY_INVOICE, with_nonce(Value::U(u64::MAX))),
            call(9, method::PAY_INVOICE, with_nonce(Value::T("7".into()))),
        ];
        let mut broker = Paying(Vec::new());
        let replies = served(frames(&input), &mut broker);
        assert_eq!(get_u(&replies[0], welcome::FEATURES), Some(0b11111));
        let paid = |reply: &Map| match reply.get(&2) {
            Some(Value::M(paid)) => (get_32(paid, 1), get_u(paid, 2)),
            _ => panic!("no receipt key"),
        };
        // Without the game's nonce the launcher's own comes back.
        assert_eq!(paid(&replies[1]), (Some(GAME.map(|b| b ^ 7)), Some(41)));
        assert_eq!(
            paid(&replies[8]),
            (Some(GAME.map(|b| b ^ 7)), Some(u64::MAX))
        );
        assert_eq!(
            broker.0,
            [
                (vec![0xb5, 0xee], [7; 64], None),
                (vec![0xb5, 0xee], [7; 64], Some(u64::MAX))
            ]
        );
        let codes: Vec<_> = replies[2..5].iter().map(|r| get_u(r, 3)).collect();
        assert_eq!(
            codes,
            [
                Some(error::NO_CONSENT),
                Some(error::BAD_ARGS),
                Some(error::BAD_ARGS)
            ]
        );
        let checked: Vec<_> = replies[5..7]
            .iter()
            .map(|r| match r.get(&2) {
                Some(Value::M(m)) => m.get(&1).cloned(),
                _ => None,
            })
            .collect();
        assert_eq!(checked, [Some(Value::Bool(true)), Some(Value::Bool(false))]);
        assert_eq!(get_u(&replies[7], 3), Some(error::BAD_ARGS));
        assert_eq!(get_u(&replies[9], 3), Some(error::BAD_ARGS), "a text nonce");
    }

    /// `get_vip` on the pipe: the exact bytes of the call and of its answer.
    /// Only `until` goes to the game; a broker without the method answers
    /// `UNSUPPORTED` and does not name it in `features`.
    #[test]
    fn vip_is_one_number_and_its_frames_are_these_bytes() {
        let vip = Map::from([
            (0, Value::U(kind::CALL)),
            (1, Value::U(1)),
            (2, Value::U(method::GET_VIP)),
        ]);
        let not_a_map = Map::from([
            (0, Value::U(kind::CALL)),
            (1, Value::U(2)),
            (2, Value::U(method::GET_VIP)),
            (3, Value::U(7)),
        ]);
        let input = frames(&[hello(), vip.clone(), not_a_map]);
        assert_eq!(hex(&frames(&[vip])), "07000000a3000301010205");
        let mut out = Vec::new();
        let mut broker = Paying(Vec::new());
        let mut limits = Limits::default();
        let read = Cursor::new(input.clone());
        serve(read, &mut out, &GAME, &mut broker, &mut limits).unwrap();
        let answers = replies(&out);
        assert_eq!(
            hex(&frames(&answers[1..2])),
            "0d000000a30004010102a1011a6b49d200"
        );
        let Some(Value::M(answer)) = answers[1].get(&2) else {
            panic!("no VIP")
        };
        assert_eq!(answer.keys().copied().collect::<Vec<_>>(), [1]);
        assert_eq!(get_u(&answers[2], 3), Some(error::BAD_ARGS));
        // The client of this crate reads the same answer.
        let mut client = Client::connect(Cursor::new(out), Vec::new()).unwrap();
        assert_eq!(client.vip().unwrap(), Ok(1_800_000_000));

        let mut plain = Fake::default();
        let answers = served(input, &mut plain);
        assert_eq!(get_u(&answers[0], welcome::FEATURES), Some(FEATURES));
        assert_eq!(FEATURES & VIP_FEATURE, 0);
        assert_eq!(get_u(&answers[1], 3), Some(error::UNSUPPORTED));
        assert_eq!(plain.journal[0], "5: UNSUPPORTED");
        // A method the broker does not serve is UNSUPPORTED whatever its
        // arguments: one rule, before their form is looked at.
        assert_eq!(get_u(&answers[2], 3), Some(error::UNSUPPORTED));
    }

    /// The first frame that is not a canonical call closes the channel: the
    /// calls after it get no answer, and the journal says why.
    #[test]
    fn a_bad_frame_closes_the_channel() {
        let persona = call(1, method::GET_PERSONA, Map::new());
        let mut no_hello = Fake::default();
        assert!(served(frames(std::slice::from_ref(&persona)), &mut no_hello).is_empty());
        assert_eq!(no_hello.journal.len(), 1);

        let not_a_call = frames(&[Map::from([(0, Value::U(kind::REPLY))])]);
        // Non-canonical CBOR in a well-formed frame: the map {1: 0, 0: 0}.
        let non_canonical = [&5u32.to_le_bytes()[..], &[0xa2, 0x01, 0x00, 0x00, 0x00]].concat();
        let too_large = (MAX_FRAME as u32 + 1).to_le_bytes().to_vec();
        for bad in [not_a_call, non_canonical, too_large] {
            let input = [
                frames(&[hello(), persona.clone()]),
                bad,
                frames(std::slice::from_ref(&persona)),
            ];
            let mut broker = Fake::default();
            let replies = served(input.concat(), &mut broker);
            assert_eq!(replies.len(), 2, "Welcome and one reply, then closed");
            assert_eq!(broker.journal.len(), 1, "{:?}", broker.journal);
            assert!(broker.journal[0].starts_with("closed: "));
        }
    }

    /// Another frame version: the launcher still answers `Welcome` with its
    /// own version, then closes — the game learns which launcher it met.
    #[test]
    fn another_frame_version_gets_welcome_and_a_closed_channel() {
        let other = Map::from([(0, Value::U(kind::HELLO)), (1, Value::U(VERSION + 1))]);
        let mut broker = Fake::default();
        let input = frames(&[other, call(1, method::GET_PERSONA, Map::new())]);
        let replies = served(input, &mut broker);
        assert_eq!(replies.len(), 1);
        assert_eq!(get_u(&replies[0], welcome::VERSION), Some(VERSION));
        assert_eq!(get_32(&replies[0], welcome::GAME_KEY), Some(GAME));
        assert!(broker.journal[0].contains("frame version 2"));
        // The client of this crate names the launcher's version in its error.
        let mut out = Vec::new();
        write_frame(
            &mut out,
            &Map::from([(0, Value::U(kind::WELCOME)), (1, Value::U(VERSION + 1))]),
        )
        .unwrap();
        let error = Client::connect(Cursor::new(out), Vec::new()).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    }

    /// Without an account the channel is served all the same: `Welcome`,
    /// then `NO_ACCOUNT` from the methods that need one.
    #[test]
    fn a_broker_without_an_account_still_welcomes() {
        let input = frames(&[hello(), call(1, method::GET_PERSONA, Map::new())]);
        let replies = served(input, &mut Paying(Vec::new()));
        assert_eq!(get_32(&replies[0], welcome::GAME_KEY), Some(GAME));
        assert_eq!(get_u(&replies[1], 3), Some(error::NO_ACCOUNT));
    }

    #[test]
    fn client_talks_to_serve() {
        // Replies are precomputed by serve over the client's own requests.
        let mut requests = Vec::new();
        assert!(Client::connect(Cursor::new(Vec::new()), &mut requests).is_err());
        assert_eq!(requests, frames(&[hello()]));
        let mut served = Vec::new();
        serve(
            Cursor::new(requests),
            &mut served,
            &GAME,
            &mut Fake::default(),
            &mut Limits::default(),
        )
        .unwrap();
        let client = Client::connect(Cursor::new(served), Vec::new()).unwrap();
        assert_eq!(get_u(&client.welcome, welcome::VERSION), Some(VERSION));
        assert_eq!(client.game_key(), Some(GAME));
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    /// The game's frames of the shared transcript and what the launcher
    /// answers. The second ticket call names another GameKey in an unknown
    /// argument: the reply still carries the channel's.
    fn transcript_calls() -> Vec<(&'static str, Map)> {
        let server = Map::from([(1, Value::B(vec![7; 32])), (2, Value::B(vec![13; 32]))]);
        let mut spoofed = server.clone();
        spoofed.insert(3, Value::B(vec![0xee; 32]));
        vec![
            ("Hello: frame version 1", hello()),
            (
                "get_persona; every call here also carries an unknown key 99 (skipped)",
                call(1, method::GET_PERSONA, Map::new()),
            ),
            ("get_auth_ticket", call(2, method::GET_AUTH_TICKET, server)),
            (
                "get_auth_ticket naming another GameKey (key 3, unknown, skipped)",
                call(3, method::GET_AUTH_TICKET, spoofed),
            ),
            (
                "get_auth_ticket with a 3-byte fingerprint: BAD_ARGS",
                call(
                    4,
                    method::GET_AUTH_TICKET,
                    Map::from([(1, Value::B(vec![7; 3])), (2, Value::B(vec![13; 32]))]),
                ),
            ),
            (
                "pay_invoice, not in features: UNSUPPORTED",
                call(5, method::PAY_INVOICE, Map::new()),
            ),
            ("method 77: UNSUPPORTED", call(6, 77, Map::new())),
        ]
    }

    /// The game's frames of the payments transcript, served by [`Paying`]
    /// (`features` = 0x1f).
    fn payments_calls() -> Vec<(&'static str, Map)> {
        let plain = |rid, method, args| {
            let mut call = call(rid, method, args);
            call.remove(&99);
            call
        };
        let pay = |signature: u8, nonce: Option<u64>| {
            let mut args = Map::from([
                (1, Value::B(vec![0xb5, 0xee])),
                (2, Value::B(vec![signature; 64])),
            ]);
            if let Some(nonce) = nonce {
                args.insert(3, Value::U(nonce));
            }
            args
        };
        let receipt = |byte: u8| Map::from([(1, Value::B(vec![byte; 32]))]);
        vec![
            ("Hello: frame version 1", hello()),
            (
                "pay_invoice with the game's nonce 7: the same nonce comes back",
                plain(1, method::PAY_INVOICE, pay(7, Some(7))),
            ),
            (
                "pay_invoice without a nonce: the launcher's own (41 here) comes back",
                plain(2, method::PAY_INVOICE, pay(7, None)),
            ),
            (
                "pay_invoice, the player closed the window: NO_CONSENT",
                plain(3, method::PAY_INVOICE, pay(0, Some(8))),
            ),
            (
                "check_receipt of a paid receipt",
                plain(4, method::CHECK_RECEIPT, receipt(1)),
            ),
            (
                "check_receipt of a receipt not paid yet",
                plain(5, method::CHECK_RECEIPT, receipt(2)),
            ),
            ("get_vip", plain(6, method::GET_VIP, Map::new())),
        ]
    }

    /// Checks `store/spec/vectors/sdk/<name>` against what [`serve`] answers
    /// `calls` with a broker of `broker`; `DODGED_WRITE_VECTORS=1` rewrites
    /// it. Each frame is the exact bytes on the pipe (length prefix
    /// included). Then replays the file as another implementation would: the
    /// game's frames in, the launcher's frames out.
    fn check_transcript<B: Broker>(
        name: &str,
        note: &str,
        calls: Vec<(&str, Map)>,
        broker: fn() -> B,
    ) {
        let input = frames(&calls.iter().map(|c| c.1.clone()).collect::<Vec<_>>());
        let mut out = Vec::new();
        serve(
            Cursor::new(input),
            &mut out,
            &GAME,
            &mut broker(),
            &mut Limits::default(),
        )
        .unwrap();
        let mut answers = Vec::new();
        let mut rest = &out[..];
        while !rest.is_empty() {
            let len = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
            answers.push(&rest[..4 + len]);
            rest = &rest[4 + len..];
        }
        assert_eq!(answers.len(), calls.len(), "one answer per frame");
        let mut entries = Vec::new();
        for ((note, frame), answer) in calls.iter().zip(&answers) {
            entries.push(serde_json::json!({"from": "game", "note": note, "frame": hex(&frames(std::slice::from_ref(frame)))}));
            entries.push(serde_json::json!({"from": "launcher", "frame": hex(answer)}));
        }
        let expected = serde_json::json!({
            "spec": "docs/open-protocol-v1.md §7.3: frame = u32 LE length ‖ deterministic CBOR; Hello {0: 1, 1: version}; Welcome {0: 2, 1: version, 2: features, 3: limits, 4: gameKey}",
            "gameKey": hex(&GAME),
            "note": note,
            "frames": entries,
        });
        let file = format!(
            "{}/../../../spec/vectors/sdk/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        if std::env::var_os("DODGED_WRITE_VECTORS").is_some() {
            std::fs::write(
                &file,
                serde_json::to_string_pretty(&expected).unwrap() + "\n",
            )
            .unwrap();
        }
        let actual: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(actual, expected, "regenerate with DODGED_WRITE_VECTORS=1");
        let frames_of = |from: &str| -> Vec<u8> {
            actual["frames"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|f| f["from"] == from)
                .flat_map(|f| unhex(f["frame"].as_str().unwrap()))
                .collect()
        };
        let mut replayed = Vec::new();
        serve(
            Cursor::new(frames_of("game")),
            &mut replayed,
            &GAME,
            &mut broker(),
            &mut Limits::default(),
        )
        .unwrap();
        assert_eq!(replayed, frames_of("launcher"));
        let welcome = read_frame(&mut &replayed[..]).unwrap().unwrap();
        assert_eq!(get_32(&welcome, welcome::GAME_KEY), Some(GAME));
    }

    #[test]
    fn shared_transcript() {
        check_transcript(
            "transcript.json",
            "The launcher of this transcript answers get_auth_ticket with gameKey ‖ fingerprint ‖ nonce instead of a signed ticket, so the bytes show which GameKey it used: always the channel's.",
            transcript_calls(),
            Fake::default,
        );
    }

    /// `store/spec/vectors/sdk/payments.json`: successful `pay_invoice`,
    /// `check_receipt` and `get_vip` of a launcher with every method.
    #[test]
    fn shared_payments_transcript() {
        check_transcript(
            "payments.json",
            "A launcher with every method of v1 (features 0x1f). It does not check the invoice: its receiptKey is gameKey xor the first signature byte (0x50 ^ 0x07 = 0x57 here), a signature starting with 0 means the player closed the window, receipt 0x01… is paid, the VIP runs to 1800000000. The bytes of the frames are what counts.",
            payments_calls(),
            || Paying(Vec::new()),
        );
    }

    /// `store/spec/vectors/sdk/receipt-key.json`: the receipt key of a
    /// repeatable invoice. The launcher checks the same file against the
    /// contracts' formula (`dodged_ton::repeatable_key`).
    #[test]
    fn shared_receipt_keys() {
        let cases: Vec<_> = [
            ([0u8; 32], 0u64),
            ([0x11; 32], 1),
            ([0xff; 32], u64::MAX),
            (GAME, 0x0102_0304_0506_0708),
        ]
        .iter()
        .map(|(item, nonce)| {
            // The nonce is a string: a u64 does not fit a JSON number (I-JSON).
            serde_json::json!({
                "item": hex(item),
                "nonce": nonce.to_string(),
                "receiptKey": hex(&receipt_key(item, *nonce)),
            })
        })
        .collect();
        let expected = serde_json::json!({
            "spec": "docs/open-protocol-v1.md §7.3: receiptKey of a repeatable invoice = SHA-256(0x00 ‖ 0x50 ‖ item: 32 bytes BE ‖ nonce: u64 BE), the hash of the TON cell {item: uint256, queryId: uint64}; of a one-time invoice — item. nonce is decimal text here",
            "cases": cases,
        });
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../spec/vectors/sdk/receipt-key.json"
        );
        if std::env::var_os("DODGED_WRITE_VECTORS").is_some() {
            std::fs::write(
                file,
                serde_json::to_string_pretty(&expected).unwrap() + "\n",
            )
            .unwrap();
        }
        let actual: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        assert_eq!(actual, expected, "regenerate with DODGED_WRITE_VECTORS=1");
    }

    /// The registry (`spec/registry.json`, `sdk`) names exactly these values.
    #[test]
    fn registry_lists_the_channel() {
        let registry: serde_json::Value =
            serde_json::from_str(include_str!("../../../../spec/registry.json")).unwrap();
        let sdk = &registry["sdk"];
        assert_eq!(sdk["frameVersion"], VERSION);
        assert_eq!(sdk["maxFrameBytes"], MAX_FRAME as u64);
        let keys = |name: &str| -> Vec<u64> {
            let mut keys: Vec<u64> = sdk[name]
                .as_object()
                .unwrap()
                .keys()
                .map(|k| k.parse().unwrap())
                .collect();
            keys.sort();
            keys
        };
        assert_eq!(
            keys("frameKinds"),
            [kind::HELLO, kind::WELCOME, kind::CALL, kind::REPLY]
        );
        assert_eq!(
            keys("methods"),
            [
                method::GET_PERSONA,
                method::GET_AUTH_TICKET,
                method::PAY_INVOICE,
                method::CHECK_RECEIPT,
                method::GET_VIP
            ]
        );
        assert_eq!(
            keys("errors"),
            (error::NO_ACCESS..=error::NO_ACCOUNT).collect::<Vec<_>>()
        );
        for (code, name) in sdk["errors"].as_object().unwrap() {
            let name = name.as_str().unwrap();
            assert!(
                name.starts_with(error::name(code.parse().unwrap())),
                "{name}"
            );
        }
        assert!(
            sdk["errors"]["4"].as_str().unwrap().contains("reserved"),
            "NOT_FRIEND is a named reserve"
        );
        for (number, name) in sdk["methods"].as_object().unwrap() {
            assert_eq!(method::name(number.parse().unwrap()), name.as_str());
        }
        assert_eq!(method::name(77), None);
        assert_eq!(keys("helloKeys"), [1]);
        assert_eq!(
            keys("limitsKeys"),
            [
                limit::CALLS_AT_ONCE,
                limit::CALLS_PER_SECOND,
                limit::TICKETS_PER_MINUTE
            ]
        );
        assert_eq!(
            keys("welcomeKeys"),
            [
                welcome::VERSION,
                welcome::FEATURES,
                welcome::LIMITS,
                welcome::GAME_KEY
            ]
        );
        for (bit, method) in sdk["featureBits"].as_object().unwrap() {
            let bit: u64 = bit.parse().unwrap();
            assert_eq!(sdk["methods"][(bit + 1).to_string()], *method);
            assert_eq!(feature(bit + 1), 1 << bit);
        }
        assert_eq!(FEATURES, 0b11);
        assert_eq!(VIP_FEATURE, 0b10000);
        assert_eq!(FEATURES | PAYMENT_FEATURES | VIP_FEATURE, 0b11111);
    }
}
