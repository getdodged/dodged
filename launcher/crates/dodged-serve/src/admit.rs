//! A player's login (protocol §8): the server's one-time nonces and the
//! check of a `ticket/3`. The format and the signatures are
//! `dodged_sdk_proto::ticket`; here are the nonce table and the reasons of a
//! refusal a server can show.
use dodged_sdk_proto::ids::player_id;
use dodged_sdk_proto::ticket::{Ticket, TicketError, SERVER_NONCE_TTL_SECS};
use std::collections::HashMap;

/// Nonces that wait for their ticket at once; when the table is full the
/// expired ones go, then the oldest. A nonce lives 60 s, so a server that
/// issues one per connection holds this many logins a minute.
pub const MAX_NONCES: usize = 4096;

/// The wallet of a player: what the license and the receipts belong to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Wallet {
    /// The Ed25519 public key of the wallet, from the ticket.
    pub key: [u8; 32],
    /// The account of the wallet in chain 0; `Display` writes the address
    /// as `0:<64 hex>`.
    pub address: [u8; 32],
}

impl std::fmt::Display for Wallet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("0:")?;
        self.address.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

/// An admitted player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Player {
    /// `dg_` and 29 hex digits: the same in every game and on every server.
    pub player_id: String,
    pub wallet: Wallet,
    /// The nickname of the ticket: 1–32 bytes, no hidden characters.
    pub name: String,
}

/// Why a ticket is refused. `Display` is a short English reason a server may
/// show the player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The nonce was not issued by this server, or a ticket came for it
    /// already: a nonce is good once.
    UnknownNonce,
    /// The nonce was issued more than 60 s ago.
    NonceExpired,
    /// Not a `ticket/3`: another version, a cut or an overlong ticket.
    Malformed,
    /// The nickname is not UTF-8 or has a hidden character.
    BadName,
    /// The delegation of the device has expired, or a time of the ticket is
    /// more than a day from this server's clock.
    Expired,
    /// The delegation does not give the right to log in to game servers.
    NoRight,
    /// The delegation revokes its own device key.
    Revoked,
    /// The wallet did not sign this delegation: a ticket of the other
    /// network (testnet for mainnet) or a forged one.
    WalletSignature,
    /// The device signed the ticket for another game, another server or
    /// another nonce.
    OtherServer,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnknownNonce => "the nonce is not one of this server or was used already",
            Self::NonceExpired => "the nonce has expired",
            Self::Malformed => "not a login ticket of this protocol version",
            Self::BadName => "the nickname is not allowed",
            Self::Expired => "the ticket has expired or the clocks differ by over a day",
            Self::NoRight => "the ticket gives no right to log in to game servers",
            Self::Revoked => "the device of the ticket is revoked",
            Self::WalletSignature => "the wallet signature does not match",
            Self::OtherServer => "the ticket is for another game or server",
        })
    }
}

impl std::error::Error for Refusal {}

/// The nonces of one server and what its tickets are bound to.
pub(crate) struct Gate {
    /// `network: int32` of the family: a ticket of the other network fails
    /// the wallet signature.
    network: i32,
    game: [u8; 32],
    fingerprint: [u8; 32],
    /// Nonce → Unix time it was issued at.
    nonces: HashMap<[u8; 32], u64>,
}

impl Gate {
    pub fn new(network: i32, game: [u8; 32], fingerprint: [u8; 32]) -> Self {
        Self {
            network,
            game,
            fingerprint,
            nonces: HashMap::new(),
        }
    }

    /// Remembers `nonce` as issued at `now`.
    pub fn issue(&mut self, nonce: [u8; 32], now: u64) {
        if self.nonces.len() >= MAX_NONCES {
            self.nonces
                .retain(|_, at| now.saturating_sub(*at) <= SERVER_NONCE_TTL_SECS);
        }
        if self.nonces.len() >= MAX_NONCES {
            let oldest = self.nonces.iter().min_by_key(|(_, at)| **at);
            if let Some(oldest) = oldest.map(|(nonce, _)| *nonce) {
                self.nonces.remove(&oldest);
            }
        }
        self.nonces.insert(nonce, now);
    }

    /// The player of `ticket`, signed for this game, this server and `nonce`.
    /// The nonce is spent by the call, whatever its outcome.
    pub fn admit(&mut self, ticket: &[u8], nonce: &[u8; 32], now: u64) -> Result<Player, Refusal> {
        let issued = self.nonces.remove(nonce).ok_or(Refusal::UnknownNonce)?;
        if now.saturating_sub(issued) > SERVER_NONCE_TTL_SECS {
            return Err(Refusal::NonceExpired);
        }
        let ticket = Ticket::parse(ticket, self.network).map_err(refusal)?;
        if let Err(error) = ticket.verify(&self.game, (&self.fingerprint, nonce), now) {
            // One signature of the two failed: the wallet's over the
            // delegation, or the device's over game, server and nonce.
            return Err(match error {
                TicketError::BadSignature if ticket.delegation.verify(now).is_ok() => {
                    Refusal::OtherServer
                }
                other => refusal(other),
            });
        }
        let wallet = &ticket.delegation.wallet;
        Ok(Player {
            player_id: player_id(&wallet.public_key),
            wallet: Wallet {
                key: wallet.public_key,
                // A verified delegation names a known wallet version.
                address: wallet.address().ok_or(Refusal::Malformed)?,
            },
            name: ticket.nickname,
        })
    }
}

fn refusal(error: TicketError) -> Refusal {
    match error {
        TicketError::Malformed => Refusal::Malformed,
        TicketError::BadName => Refusal::BadName,
        TicketError::Expired => Refusal::Expired,
        TicketError::BadSignature => Refusal::WalletSignature,
        TicketError::NoRight => Refusal::NoRight,
        TicketError::Revoked => Refusal::Revoked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dodged_sdk_proto::ids::{MAINNET, TESTNET};
    use dodged_sdk_proto::ticket::{
        rights, Delegation, WalletRef, CLOCK_TOLERANCE_SECS, MAX_LIFETIME_SECS, WALLET_V4R2,
    };
    use ed25519_dalek::SigningKey;

    /// The game, the server, the nonce and the time of the shared vectors
    /// (`spec/vectors/identity/ticket.json`).
    const GAME: [u8; 32] = [0x50; 32];
    const FINGERPRINT: [u8; 32] = [7; 32];
    const NONCE: [u8; 32] = [13; 32];
    const NOW: u64 = 1_762_000_000;

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    fn vector(name: &str) -> Vec<u8> {
        let file = include_str!("../../../../spec/vectors/identity/ticket.json");
        let vectors: serde_json::Value = serde_json::from_str(file).unwrap();
        assert_eq!(unhex(vectors["gameKey"].as_str().unwrap()), GAME);
        unhex(vectors[name].as_str().unwrap())
    }

    /// A gate of the vectors' server in `network` with [`NONCE`] issued at
    /// `now`, then the ticket at `now`.
    fn admit_in(network: i32, ticket: &[u8], now: u64) -> Result<Player, Refusal> {
        let mut gate = Gate::new(network, GAME, FINGERPRINT);
        gate.issue(NONCE, now);
        gate.admit(ticket, &NONCE, now)
    }

    fn admit(ticket: &[u8]) -> Result<Player, Refusal> {
        admit_in(TESTNET, ticket, NOW)
    }

    /// A ticket of the vectors' wallet and device for any game and server.
    fn ticket(game: &[u8; 32], fingerprint: &[u8; 32], nonce: &[u8; 32], expires: u32) -> Vec<u8> {
        let mut delegation = Delegation {
            wallet: WalletRef {
                version: WALLET_V4R2,
                wallet_id: 698_983_191,
                public_key: [0; 32],
            },
            network: TESTNET,
            seq: 1,
            not_before: NOW as u32,
            expires,
            device_key: SigningKey::from_bytes(&[2; 32]).verifying_key().to_bytes(),
            enc_key: [0; 32],
            rights: rights::GAME_LOGIN,
            revoked: vec![],
            signed_at: NOW,
            signature: [0; 64],
        };
        delegation.sign(&SigningKey::from_bytes(&[1; 32]));
        let device = SigningKey::from_bytes(&[2; 32]);
        Ticket::sign(
            delegation,
            &device,
            game,
            (fingerprint, nonce),
            NOW,
            "Vector",
        )
        .to_bytes()
    }

    #[test]
    fn every_shared_vector_is_admitted_or_refused_with_its_reason() {
        let wallet = SigningKey::from_bytes(&[1; 32]).verifying_key().to_bytes();
        let address = WalletRef {
            version: WALLET_V4R2,
            wallet_id: 698_983_191,
            public_key: wallet,
        }
        .address()
        .unwrap();
        for name in ["ok", "ok_revoked_others", "unknown_rights"] {
            let player = admit(&vector(name)).unwrap_or_else(|why| panic!("{name}: {why}"));
            assert_eq!(player.name, "Vector");
            assert_eq!(player.wallet.key, wallet);
            assert_eq!(player.player_id, player_id(&wallet));
            assert_eq!(player.wallet.address, address);
            assert!(player.wallet.to_string().starts_with("0:"));
            assert_eq!(player.wallet.to_string().len(), 66);
        }
        assert_eq!(admit(&vector("no_right")), Err(Refusal::NoRight));
        assert_eq!(admit(&vector("revoked")), Err(Refusal::Revoked));
        // The helper of the cases below signs what a launcher signs: with
        // the vectors' server it gives the vector byte for byte.
        let expires = NOW as u32 + MAX_LIFETIME_SECS;
        assert_eq!(ticket(&GAME, &FINGERPRINT, &NONCE, expires), vector("ok"));
    }

    #[test]
    fn a_nonce_is_good_once_and_for_a_minute() {
        let ok = vector("ok");
        let mut gate = Gate::new(TESTNET, GAME, FINGERPRINT);
        // Never issued.
        assert_eq!(gate.admit(&ok, &NONCE, NOW), Err(Refusal::UnknownNonce));
        gate.issue(NONCE, NOW);
        gate.admit(&ok, &NONCE, NOW + SERVER_NONCE_TTL_SECS)
            .unwrap();
        // The same ticket again: the nonce is spent.
        assert_eq!(gate.admit(&ok, &NONCE, NOW), Err(Refusal::UnknownNonce));
        gate.issue(NONCE, NOW);
        assert_eq!(
            gate.admit(&ok, &NONCE, NOW + SERVER_NONCE_TTL_SECS + 1),
            Err(Refusal::NonceExpired)
        );
        // An expired nonce is spent too, and so is one of a refused ticket.
        assert_eq!(gate.admit(&ok, &NONCE, NOW), Err(Refusal::UnknownNonce));
        gate.issue(NONCE, NOW);
        assert_eq!(gate.admit(&ok[1..], &NONCE, NOW), Err(Refusal::Malformed));
        assert_eq!(gate.admit(&ok, &NONCE, NOW), Err(Refusal::UnknownNonce));
    }

    #[test]
    fn a_ticket_of_another_game_server_nonce_or_network_is_refused() {
        let expires = NOW as u32 + MAX_LIFETIME_SECS;
        let other_game = ticket(&[0x51; 32], &FINGERPRINT, &NONCE, expires);
        assert_eq!(admit(&other_game), Err(Refusal::OtherServer));
        let other_server = ticket(&GAME, &[8; 32], &NONCE, expires);
        assert_eq!(admit(&other_server), Err(Refusal::OtherServer));
        // A ticket for a nonce of this server other than the one it came with.
        let other_nonce = ticket(&GAME, &FINGERPRINT, &[14; 32], expires);
        assert_eq!(admit(&other_nonce), Err(Refusal::OtherServer));
        let ok = vector("ok");
        assert_eq!(admit_in(MAINNET, &ok, NOW), Err(Refusal::WalletSignature));
        let mut forged = ok.clone();
        forged[1 + 1 + 4 + 32] ^= 1; // seq of the delegation
        assert_eq!(admit(&forged), Err(Refusal::WalletSignature));
        let mut later = ok.clone();
        later[0] += 1;
        assert_eq!(admit(&later), Err(Refusal::Malformed));
    }

    #[test]
    fn the_players_clock_may_be_a_day_off_and_an_expired_delegation_is_refused() {
        let ok = vector("ok");
        admit_in(TESTNET, &ok, NOW + CLOCK_TOLERANCE_SECS).unwrap();
        admit_in(TESTNET, &ok, NOW - CLOCK_TOLERANCE_SECS).unwrap();
        assert_eq!(
            admit_in(TESTNET, &ok, NOW + CLOCK_TOLERANCE_SECS + 1),
            Err(Refusal::Expired)
        );
        let short = ticket(&GAME, &FINGERPRINT, &NONCE, NOW as u32 + 3600);
        admit_in(TESTNET, &short, NOW + 3599).unwrap();
        assert_eq!(admit_in(TESTNET, &short, NOW + 3600), Err(Refusal::Expired));
    }

    #[test]
    fn the_nonce_table_is_bounded() {
        let mut gate = Gate::new(TESTNET, GAME, FINGERPRINT);
        let nonce = |i: u32| {
            let mut nonce = [0u8; 32];
            nonce[..4].copy_from_slice(&i.to_le_bytes());
            nonce
        };
        // A full table of live nonces drops the oldest for a new one.
        for i in 0..MAX_NONCES as u32 {
            gate.issue(nonce(i), NOW + u64::from(i > 0));
        }
        gate.issue(nonce(u32::MAX), NOW + 2);
        assert_eq!(gate.nonces.len(), MAX_NONCES);
        assert!(!gate.nonces.contains_key(&nonce(0)));
        // Expired ones go first, all of them.
        gate.issue(nonce(u32::MAX - 1), NOW + 2 + SERVER_NONCE_TTL_SECS);
        assert_eq!(gate.nonces.len(), 2);
    }
}
