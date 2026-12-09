//! Game-server login ticket `ticket/3` under the wallet's device delegation
//! (protocol §8; docs/identity-and-signatures.md §2, §3.3, §5.1). The wallet
//! signs a `dodged_delegation` cell through TON Connect `signData` (type `cell`,
//! domain `dodged`); the ticket carries its fields compactly and every
//! verifier rebuilds the cells and checks the signature over the `Message`
//! cell hash. The device key signs the session part:
//!
//! ```text
//! signed     = "dodged/ticket/3\0" ‖ gameKey: 32 ‖ server_fp: 32 ‖ server_nonce: 32 ‖ wallet_pub: 32
//!              ‖ seq: u32 LE ‖ issued_at: u64 LE ‖ nick_len: u8 ‖ nick
//! ticket     = 0x03 ‖ Delegation ‖ issued_at ‖ nick_len ‖ nick ‖ sig: 64
//! Delegation = wallet_version: u8 ‖ wallet_id: i32 LE ‖ wallet_pub: 32 ‖ seq: u32 LE
//!              ‖ not_before: u32 LE ‖ expires: u32 LE ‖ device_key: 32 ‖ enc_key: 32
//!              ‖ rights: u32 LE ‖ signed_at: u64 LE ‖ n: u8 (≤ 16) ‖ revoked: 32 · n
//!              ‖ wallet_sig: 64
//! ```
//!
//! `gameKey` is not on the wire: the launcher signs the GameKey of the SDK
//! channel, the server verifies with its own game, so a ticket for another
//! game does not verify. **Freshness is the server's nonce**, which the
//! server itself issued at most [`SERVER_NONCE_TTL_SECS`] ago: the times of
//! a ticket are compared with the verifier's clock only within a day, so a
//! player with a wrong clock still logs in. The ticket carries the wallet
//! key: a game server sees the player's wallet address. Shared by the
//! launcher (main signs) and a game server (verifies). Vectors:
//! `store/spec/vectors/identity/ticket.json`.
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};

/// `network` of claims: TON Connect `CHAIN` ids, the same as the family's.
pub use crate::ids::{MAINNET, TESTNET};

/// `rights` bits (§2.2). A signer sets only the defined ones (`KNOWN`); a
/// verifier skips the others (protocol §8): they are rights of later
/// versions, and this verifier grants only what it knows.
pub mod rights {
    pub const MSG: u32 = 1 << 0;
    pub const PRESENCE: u32 = 1 << 1;
    pub const FRIEND: u32 = 1 << 2;
    pub const QUEUE: u32 = 1 << 3;
    /// Log in to game servers with a ticket.
    pub const GAME_LOGIN: u32 = 1 << 4;
    /// Sign change offers (§5.5, `change`). Bit 5 is kept for the SDK
    /// services (`PUBLIC_RECORD`, `spec/registry.json` `reserved`).
    pub const PROPOSE: u32 = 1 << 6;
    pub const KNOWN: u32 = ((1 << 5) - 1) | PROPOSE;
}

/// TON wallet versions of `WalletRef.version` (§4).
pub const WALLET_V4R2: u8 = 1;
pub const WALLET_V5R1: u8 = 2;
/// Exact `signData` schema of the delegation; `schema_hash` is its CRC-32.
pub const DELEGATION_SCHEMA: &str = "dodged_delegation#64670101 cell:bits256 network:int32 seq:uint32 not_before:uint32 expires:uint32 device_key:bits256 enc_key:bits256 rights:uint32 revoked:(HashmapE 256 True) = DodgedDelegation;";
pub const SCHEMA_HASH: u32 = crc32(DELEGATION_SCHEMA.as_bytes());
/// `appDomain` in TEP-81 form (`dodged` → `dodged\0`).
const APP_DOMAIN: &[u8] = b"dodged\0";
const SIGN_DATA_CELL: u32 = 0x7556_9022;
/// The cell tag of the schema: the letters `dg` and `0101`.
const DELEGATION_TAG: u32 = 0x6467_0101;
const DELEGATION_CELL_DOMAIN: &[u8] = b"dodged/v1/deleg";
/// Revoked device keys of one delegation (each costs 32 B of the ticket).
pub const MAX_REVOKED: usize = 16;
pub const MAX_LIFETIME_SECS: u32 = 30 * 86_400;
/// How far a time signed on the player's computer (`issued_at`,
/// `signed_at`, `not_before`) may be from the verifier's clock: a day covers
/// a wrong time zone or date. Replay is stopped by the server's nonce.
pub const CLOCK_TOLERANCE_SECS: u64 = 86_400;
/// A server accepts a ticket only for a nonce it issued itself at most this
/// long ago, and once (protocol §8).
pub const SERVER_NONCE_TTL_SECS: u64 = 60;

/// The first byte of a ticket; another version is refused (protocol §1.2).
pub const TICKET_VERSION: u8 = 3;
const TICKET_DOMAIN: &[u8] = b"dodged/ticket/3\0";
const DELEGATION_FIXED: usize = 190;
const TICKET_FIXED: usize = 1 + DELEGATION_FIXED + 8 + 1 + 64;
pub const TICKET_MIN_LEN: usize = TICKET_FIXED + 1;
pub const TICKET_MAX_LEN: usize = TICKET_FIXED + 32 * MAX_REVOKED + MAX_NICK_BYTES;
pub const MAX_NICK_BYTES: usize = 32;

/// Code cell (hash, depth) of the standard wallets (tonlib-core 0.26.11;
/// checked against it in `dodged-wallet`).
const V4R2_CODE: ([u8; 32], u16) = (
    hex32("feb5ff6820e2ff0d9483e7e0d62c817d846789fb4ae580c878866d959dabd5c0"),
    7,
);
const V5R1_CODE: ([u8; 32], u16) = (
    hex32("20834b7b72b112147e1b2fb457b84e74d1a30f04f737d4f62a668e9552d2b72f"),
    6,
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TicketError {
    Malformed,
    BadName,
    Expired,
    BadSignature,
    NoRight,
    Revoked,
}

/// The wallet behind a claim; workchain 0 (§5.1 compact form).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalletRef {
    pub version: u8,
    pub wallet_id: i32,
    pub public_key: [u8; 32],
}

impl WalletRef {
    /// Hash part of the wallet address `0:…`: hash of its initial StateInit.
    pub fn address(&self) -> Option<[u8; 32]> {
        let code = match self.version {
            WALLET_V4R2 => V4R2_CODE,
            WALLET_V5R1 => V5R1_CODE,
            _ => return None,
        };
        let mut data = Cell::default();
        if self.version == WALLET_V5R1 {
            data.bit(true); // is_signature_allowed
        }
        data.uint(0, 32).uint(self.wallet_id as u32 as u64, 32);
        data.bytes(&self.public_key).bit(false);
        let mut init = Cell::default();
        init.uint(0b00110, 5); // no split_depth/special, code, data, no library
        init.refs.push(code);
        init.child(&data);
        Some(init.hash())
    }
}

/// `dodged_delegation` with the `signData` timestamp and the wallet signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delegation {
    pub wallet: WalletRef,
    pub network: i32,
    pub seq: u32,
    pub not_before: u32,
    pub expires: u32,
    pub device_key: [u8; 32],
    /// Reserved for the friends services (docs/sdk-services-design.md): the
    /// account's X25519 key; zero in v1, signed and carried all the same.
    pub enc_key: [u8; 32],
    pub rights: u32,
    /// Strictly ascending.
    pub revoked: Vec<[u8; 32]>,
    pub signed_at: u64,
    pub signature: [u8; 64],
}

impl Delegation {
    /// Address of its record cell: `BLAKE3("dodged/v1/deleg" ‖ wallet key ‖ seq BE)`.
    pub fn cell_address(&self) -> [u8; 32] {
        let mut h = blake3::Hasher::new();
        h.update(DELEGATION_CELL_DOMAIN);
        h.update(&self.wallet.public_key);
        h.update(&self.seq.to_be_bytes());
        *h.finalize().as_bytes()
    }

    /// Hash of the `signData` `Message` cell the wallet signs (§3.3).
    pub fn message_hash(&self) -> Option<[u8; 32]> {
        let address = self.wallet.address()?;
        if self.revoked.windows(2).any(|w| w[0] >= w[1]) {
            return None;
        }
        let mut payload = Cell::default();
        payload.uint(DELEGATION_TAG as u64, 32);
        payload.bytes(&self.cell_address());
        payload
            .uint(self.network as u32 as u64, 32)
            .uint(self.seq as u64, 32);
        payload
            .uint(self.not_before as u64, 32)
            .uint(self.expires as u64, 32);
        payload.bytes(&self.device_key).bytes(&self.enc_key);
        payload.uint(self.rights as u64, 32);
        payload.bit(!self.revoked.is_empty());
        if !self.revoked.is_empty() {
            payload.child(&hashmap(&self.revoked, 0));
        }
        let mut domain = Cell::default();
        domain.bytes(APP_DOMAIN);
        let mut message = Cell::default();
        message.uint(SIGN_DATA_CELL as u64, 32);
        message.uint(SCHEMA_HASH as u64, 32);
        message.uint(self.signed_at, 64);
        message.uint(0b100, 3).uint(0, 8).bytes(&address); // addr_std, workchain 0
        message.child(&domain).child(&payload);
        Some(message.hash())
    }

    /// Signs it with the wallet key (`signData` signs the cell hash). Only
    /// defined `rights` bits are signed.
    pub fn sign(&mut self, wallet: &SigningKey) {
        assert!(
            self.rights & !rights::KNOWN == 0,
            "a delegation is signed with defined rights only"
        );
        self.wallet.public_key = wallet.verifying_key().to_bytes();
        let hash = self.message_hash().expect("known wallet version");
        self.signature = wallet.sign(&hash).to_bytes();
    }

    /// §2.3/§8: the window, the device not revoked by itself, the wallet
    /// signature (over the cell with `self.network`, the verifier's own).
    /// Unknown `rights` bits are skipped: they are signed, but grant nothing here.
    pub fn verify(&self, now: u64) -> Result<(), TicketError> {
        if self.expires <= self.not_before
            || self.expires - self.not_before > MAX_LIFETIME_SECS
            || self.revoked.len() > MAX_REVOKED
        {
            return Err(TicketError::Malformed);
        }
        if now >= self.expires as u64
            || (self.not_before as u64) > now + CLOCK_TOLERANCE_SECS
            || self.signed_at > now + CLOCK_TOLERANCE_SECS
        {
            return Err(TicketError::Expired);
        }
        if self.revoked.binary_search(&self.device_key).is_ok() {
            return Err(TicketError::Revoked);
        }
        let hash = self.message_hash().ok_or(TicketError::Malformed)?;
        verify_strict(&self.wallet.public_key, &hash, &self.signature)
    }

    fn write(&self, out: &mut Vec<u8>) {
        out.push(self.wallet.version);
        out.extend_from_slice(&self.wallet.wallet_id.to_le_bytes());
        out.extend_from_slice(&self.wallet.public_key);
        for v in [self.seq, self.not_before, self.expires] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&self.device_key);
        out.extend_from_slice(&self.enc_key);
        out.extend_from_slice(&self.rights.to_le_bytes());
        out.extend_from_slice(&self.signed_at.to_le_bytes());
        out.push(self.revoked.len() as u8);
        for key in &self.revoked {
            out.extend_from_slice(key);
        }
        out.extend_from_slice(&self.signature);
    }

    /// The network is not on the wire: verifiers use their own (§5.1).
    fn read(r: &mut Reader) -> Result<Self, TicketError> {
        let version = r.take::<1>()?[0];
        let wallet_id = i32::from_le_bytes(r.take()?);
        let public_key = r.take()?;
        let seq = u32::from_le_bytes(r.take()?);
        let not_before = u32::from_le_bytes(r.take()?);
        let expires = u32::from_le_bytes(r.take()?);
        let device_key = r.take()?;
        let enc_key = r.take()?;
        let rights = u32::from_le_bytes(r.take()?);
        let signed_at = u64::from_le_bytes(r.take()?);
        let n = r.take::<1>()?[0] as usize;
        if n > MAX_REVOKED {
            return Err(TicketError::Malformed);
        }
        let revoked = (0..n).map(|_| r.take()).collect::<Result<_, _>>()?;
        Ok(Self {
            wallet: WalletRef {
                version,
                wallet_id,
                public_key,
            },
            network: 0,
            seq,
            not_before,
            expires,
            device_key,
            enc_key,
            rights,
            revoked,
            signed_at,
            signature: r.take()?,
        })
    }

    /// The delegation bytes alone (launcher state).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(DELEGATION_FIXED + 32 * self.revoked.len());
        self.write(&mut out);
        out
    }

    pub fn from_bytes(bytes: &[u8], network: i32) -> Result<Self, TicketError> {
        let mut r = Reader(bytes);
        let mut d = Self::read(&mut r)?;
        r.end()?;
        d.network = network;
        Ok(d)
    }
}

/// `ticket/3`: the delegation and a session part signed by its device key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub delegation: Delegation,
    pub issued_at: u64,
    pub nickname: String,
    pub signature: [u8; 64],
}

impl Ticket {
    /// A ticket for `game_key` (the GameKey of the SDK channel, never one a
    /// game asked for) and `server` (key fingerprint, nonce). `nickname` is
    /// cut by [`ticket_nickname`]; it must not end up empty.
    pub fn sign(
        delegation: Delegation,
        device: &SigningKey,
        game_key: &[u8; 32],
        server: (&[u8; 32], &[u8; 32]),
        issued_at: u64,
        nickname: &str,
    ) -> Self {
        let mut ticket = Self {
            delegation,
            issued_at,
            nickname: ticket_nickname(nickname),
            signature: [0; 64],
        };
        ticket.signature = device
            .sign(&ticket.signed_bytes(game_key, server))
            .to_bytes();
        ticket
    }

    fn signed_bytes(
        &self,
        game_key: &[u8; 32],
        (fingerprint, nonce): (&[u8; 32], &[u8; 32]),
    ) -> Vec<u8> {
        let nick = self.nickname.as_bytes();
        [
            TICKET_DOMAIN,
            game_key,
            fingerprint,
            nonce,
            &self.delegation.wallet.public_key,
            &self.delegation.seq.to_le_bytes(),
            &self.issued_at.to_le_bytes(),
            &[nick.len() as u8],
            nick,
        ]
        .concat()
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = vec![TICKET_VERSION];
        self.delegation.write(&mut out);
        out.extend_from_slice(&self.issued_at.to_le_bytes());
        out.push(self.nickname.len() as u8);
        out.extend_from_slice(self.nickname.as_bytes());
        out.extend_from_slice(&self.signature);
        out
    }

    pub fn parse(bytes: &[u8], network: i32) -> Result<Self, TicketError> {
        if !(TICKET_MIN_LEN..=TICKET_MAX_LEN).contains(&bytes.len()) {
            return Err(TicketError::Malformed);
        }
        let mut r = Reader(bytes);
        if r.take::<1>()?[0] != TICKET_VERSION {
            return Err(TicketError::Malformed);
        }
        let mut delegation = Delegation::read(&mut r)?;
        delegation.network = network;
        let issued_at = u64::from_le_bytes(r.take()?);
        let len = r.take::<1>()?[0] as usize;
        if len == 0 || len > MAX_NICK_BYTES {
            return Err(TicketError::Malformed);
        }
        let nick = r.bytes(len)?;
        let nickname = std::str::from_utf8(nick).map_err(|_| TicketError::BadName)?;
        // The text rule (§1.5): a nickname with a hidden character is refused.
        if nickname.chars().any(crate::text::is_hidden) {
            return Err(TicketError::BadName);
        }
        let signature = r.take()?;
        r.end()?;
        Ok(Self {
            delegation,
            issued_at,
            nickname: nickname.to_owned(),
            signature,
        })
    }

    /// Full check for a login to `server` (key fingerprint, nonce) of the
    /// server's own game `game_key`, in the network given to
    /// [`Ticket::parse`]. A ticket for another game fails the signature.
    /// The caller answers for the nonce: its own, issued at most
    /// [`SERVER_NONCE_TTL_SECS`] ago and not used before — that is the
    /// freshness of a ticket; its times only have to be within
    /// [`CLOCK_TOLERANCE_SECS`] of `now`. The
    /// license (`Receipt(gameKey, wallet, 0)` when the price is above 0) is
    /// the server's next check, outside this crate.
    pub fn verify(
        &self,
        game_key: &[u8; 32],
        server: (&[u8; 32], &[u8; 32]),
        now: u64,
    ) -> Result<(), TicketError> {
        if self.issued_at > now + CLOCK_TOLERANCE_SECS
            || now.saturating_sub(self.issued_at) > CLOCK_TOLERANCE_SECS
        {
            return Err(TicketError::Expired);
        }
        if self.delegation.rights & rights::GAME_LOGIN == 0 {
            return Err(TicketError::NoRight);
        }
        self.delegation.verify(now)?;
        verify_strict(
            &self.delegation.device_key,
            &self.signed_bytes(game_key, server),
            &self.signature,
        )
    }
}

/// Ticket nickname: the text rule ([`crate::text::clean_nickname`]), then
/// at most 32 UTF-8 bytes (the ticket field).
pub fn ticket_nickname(raw: &str) -> String {
    let mut nick = String::new();
    for c in crate::text::clean_nickname(raw).chars() {
        if nick.len() + c.len_utf8() > MAX_NICK_BYTES {
            break;
        }
        nick.push(c);
    }
    nick
}

pub(crate) fn verify_strict(
    key: &[u8; 32],
    message: &[u8],
    signature: &[u8; 64],
) -> Result<(), TicketError> {
    // Strict: rejects small-order keys and non-canonical encodings (M1).
    VerifyingKey::from_bytes(key)
        .and_then(|k| k.verify_strict(message, &Signature::from_bytes(signature)))
        .map_err(|_| TicketError::BadSignature)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], TicketError> {
        let (head, rest) = self.0.split_at_checked(n).ok_or(TicketError::Malformed)?;
        self.0 = rest;
        Ok(head)
    }
    fn take<const N: usize>(&mut self) -> Result<[u8; N], TicketError> {
        Ok(self.bytes(N)?.try_into().unwrap())
    }
    fn end(&self) -> Result<(), TicketError> {
        self.0
            .is_empty()
            .then_some(())
            .ok_or(TicketError::Malformed)
    }
}

/// An ordinary TON cell: data bits and its references as (hash, depth).
#[derive(Default)]
struct Cell {
    data: Vec<u8>,
    bits: usize,
    refs: Vec<([u8; 32], u16)>,
}

impl Cell {
    fn bit(&mut self, one: bool) -> &mut Self {
        if self.bits.is_multiple_of(8) {
            self.data.push(0);
        }
        if one {
            *self.data.last_mut().unwrap() |= 0x80 >> (self.bits % 8);
        }
        self.bits += 1;
        self
    }
    /// Big-endian `n` ≤ 64 bits.
    fn uint(&mut self, value: u64, n: usize) -> &mut Self {
        for i in (0..n).rev() {
            self.bit(value >> i & 1 == 1);
        }
        self
    }
    fn bytes(&mut self, bytes: &[u8]) -> &mut Self {
        for b in bytes {
            self.uint(*b as u64, 8);
        }
        self
    }
    fn child(&mut self, cell: &Cell) -> &mut Self {
        self.refs.push((cell.hash(), cell.depth()));
        self
    }
    fn depth(&self) -> u16 {
        self.refs.iter().map(|r| r.1 + 1).max().unwrap_or(0)
    }
    /// Representation hash of a level-0 ordinary cell.
    fn hash(&self) -> [u8; 32] {
        let mut data = self.data.clone();
        if !self.bits.is_multiple_of(8) {
            *data.last_mut().unwrap() |= 0x80 >> (self.bits % 8);
        }
        let mut h = Sha256::new();
        h.update([
            self.refs.len() as u8,
            (self.bits / 8 + self.bits.div_ceil(8)) as u8,
        ]);
        h.update(&data);
        for r in &self.refs {
            h.update(r.1.to_be_bytes());
        }
        for r in &self.refs {
            h.update(r.0);
        }
        h.finalize().into()
    }
}

fn key_bit(key: &[u8; 32], i: usize) -> bool {
    key[i / 8] >> (7 - i % 8) & 1 == 1
}

/// `Hashmap 256 True` of sorted keys from bit `at`, with the shortest label
/// form as tonlib-core picks it (short unless long/same is shorter).
fn hashmap(keys: &[[u8; 32]], at: usize) -> Cell {
    let m = 256 - at;
    let (first, last) = (&keys[0], &keys[keys.len() - 1]);
    let len = (at..256)
        .position(|i| key_bit(first, i) != key_bit(last, i))
        .unwrap_or(m);
    let mut cell = Cell::default();
    let k = (usize::BITS - m.leading_zeros()) as usize;
    let same = (at..at + len).all(|i| key_bit(first, i) == key_bit(first, at));
    if len == 0 {
        cell.uint(0, 2);
    } else if same && 3 + k < 2 + 2 * len {
        cell.uint(0b11, 2)
            .bit(key_bit(first, at))
            .uint(len as u64, k);
    } else {
        if 2 + k + len < 2 + 2 * len {
            cell.uint(0b10, 2).uint(len as u64, k);
        } else {
            cell.bit(false);
            for _ in 0..len {
                cell.bit(true);
            }
            cell.bit(false);
        }
        for i in at..at + len {
            cell.bit(key_bit(first, i));
        }
    }
    if keys.len() > 1 {
        let fork = at + len;
        let split = keys.partition_point(|key| !key_bit(key, fork));
        cell.child(&hashmap(&keys[..split], fork + 1));
        cell.child(&hashmap(&keys[split..], fork + 1));
    }
    cell
}

/// CRC-32 (IEEE), as the TON Connect reference (`crc-32`) computes `schema_hash`.
const fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    let mut i = 0;
    while i < bytes.len() {
        crc ^= bytes[i] as u32;
        let mut b = 0;
        while b < 8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
            b += 1;
        }
        i += 1;
    }
    !crc
}

const fn hex32(s: &str) -> [u8; 32] {
    const fn nibble(c: u8) -> u8 {
        match c {
            b'0'..=b'9' => c - b'0',
            _ => c - b'a' + 10,
        }
    }
    let s = s.as_bytes();
    let mut out = [0; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = nibble(s[2 * i]) << 4 | nibble(s[2 * i + 1]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_762_000_000;

    fn delegation(rights: u32, revoked: Vec<[u8; 32]>) -> Delegation {
        let mut d = Delegation {
            wallet: WalletRef {
                version: WALLET_V4R2,
                wallet_id: 698_983_191,
                public_key: [0; 32],
            },
            network: TESTNET,
            seq: 1,
            not_before: NOW as u32,
            expires: NOW as u32 + MAX_LIFETIME_SECS,
            device_key: SigningKey::from_bytes(&[2; 32]).verifying_key().to_bytes(),
            enc_key: [0; 32],
            rights,
            revoked,
            signed_at: NOW,
            signature: [0; 64],
        };
        d.sign(&SigningKey::from_bytes(&[1; 32]));
        d
    }

    /// The game and the server of the vectors.
    const GAME: [u8; 32] = [0x50; 32];
    const SERVER: (&[u8; 32], &[u8; 32]) = (&[7; 32], &[13; 32]);

    /// A delegation signed by a later client that knows more `rights` bits:
    /// `sign` refuses undefined bits, so the cell hash is signed directly.
    fn later_delegation(rights: u32) -> Delegation {
        let mut d = delegation(rights::GAME_LOGIN, vec![]);
        d.rights = rights;
        let wallet = SigningKey::from_bytes(&[1; 32]);
        d.signature = wallet.sign(&d.message_hash().unwrap()).to_bytes();
        d
    }

    fn ticket(d: Delegation) -> Vec<u8> {
        let device = SigningKey::from_bytes(&[2; 32]);
        Ticket::sign(d, &device, &GAME, SERVER, NOW, " Vector\u{7}").to_bytes()
    }

    fn check(bytes: &[u8], network: i32, now: u64) -> Result<(), TicketError> {
        Ticket::parse(bytes, network)?.verify(&GAME, SERVER, now)
    }

    #[test]
    fn crc32_and_blake3_vectors() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(
            hex32("af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"),
            *blake3::hash(b"").as_bytes()
        );
    }

    /// The shared vectors (`store/spec/vectors/identity/ticket.json`) for a
    /// game server and any other verifier: game `50…50`, server fingerprint
    /// `07…07`, nonce `0d…0d`, time 1 762 000 000. `DODGED_WRITE_VECTORS=1`
    /// rewrites the file.
    #[test]
    fn shared_vectors() {
        let revoked_self = {
            let mut keys = vec![[0x11; 32], delegation(0, vec![]).device_key, [0xee; 32]];
            keys.sort();
            keys
        };
        let cases = [
            ("ok", ticket(delegation(rights::GAME_LOGIN, vec![]))),
            (
                "ok_revoked_others",
                ticket(delegation(rights::GAME_LOGIN, vec![[0x11; 32], [0xee; 32]])),
            ),
            ("no_right", ticket(delegation(rights::MSG, vec![]))),
            (
                "revoked",
                ticket(delegation(rights::GAME_LOGIN, revoked_self)),
            ),
            (
                "unknown_rights",
                ticket(later_delegation(rights::GAME_LOGIN | 1 << 5 | 1 << 31)),
            ),
        ];
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../spec/vectors/identity/ticket.json"
        );
        let mut lines = vec![format!(
            "  \"note\": \"{}\"",
            "docs/open-protocol-v1.md §8. game 50..50, server fingerprint 07..07, nonce 0d..0d, now 1762000000, network testnet; \
             wallet seed 01..01, device seed 02..02; \
             unknown_rights: GAME_LOGIN and the unknown bits 5 and 31, a verifier skips them and accepts the ticket"
        )];
        lines.push(format!("  \"gameKey\": \"{}\"", hex(&GAME)));
        lines.extend(
            cases
                .iter()
                .map(|(name, bytes)| format!("  \"{name}\": \"{}\"", hex(bytes))),
        );
        let json = format!("{{\n{}\n}}\n", lines.join(",\n"));
        if std::env::var_os("DODGED_WRITE_VECTORS").is_some() {
            std::fs::write(file, &json).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(file).unwrap(),
            json,
            "regenerate with DODGED_WRITE_VECTORS=1"
        );
        let [ok, others, no_right, revoked, unknown] = cases.map(|c| c.1);
        assert_eq!(ok[0], TICKET_VERSION);
        // Another version is one this verifier does not know (protocol §1.2).
        let mut later = ok.clone();
        later[0] = TICKET_VERSION + 1;
        assert_eq!(Ticket::parse(&later, TESTNET), Err(TicketError::Malformed));
        check(&ok, TESTNET, NOW).unwrap();
        check(&others, TESTNET, NOW + 60).unwrap();
        assert_eq!(check(&no_right, TESTNET, NOW), Err(TicketError::NoRight));
        assert_eq!(check(&revoked, TESTNET, NOW), Err(TicketError::Revoked));
        // Unknown rights bits are skipped (protocol §8); they grant no right.
        check(&unknown, TESTNET, NOW).unwrap();
        let only_unknown = ticket(later_delegation(1 << 5 | 1 << 31));
        assert_eq!(
            check(&only_unknown, TESTNET, NOW),
            Err(TicketError::NoRight)
        );
        // Another game, network, server; an expired delegation, a tampered seq.
        let parsed = Ticket::parse(&ok, TESTNET).unwrap();
        assert_eq!(
            parsed.verify(&[0x51; 32], SERVER, NOW),
            Err(TicketError::BadSignature),
            "a ticket for another game"
        );
        assert_eq!(check(&ok, MAINNET, NOW), Err(TicketError::BadSignature));
        let late = NOW + MAX_LIFETIME_SECS as u64;
        assert_eq!(parsed.delegation.verify(late), Err(TicketError::Expired));
        let mut seq = ok.clone();
        seq[1 + 1 + 4 + 32] ^= 1;
        assert_eq!(check(&seq, TESTNET, NOW), Err(TicketError::BadSignature));
        assert_eq!(parsed.nickname, "Vector");
        assert_eq!(
            parsed.verify(&GAME, (&[8; 32], &[13; 32]), NOW),
            Err(TicketError::BadSignature)
        );
        // The player's clock may be a day off either way: freshness is the
        // server's nonce, not `issued_at`.
        check(&ok, TESTNET, NOW + CLOCK_TOLERANCE_SECS).unwrap();
        assert_eq!(
            check(&ok, TESTNET, NOW + CLOCK_TOLERANCE_SECS + 1),
            Err(TicketError::Expired)
        );
        check(&ok, TESTNET, NOW - CLOCK_TOLERANCE_SECS).unwrap();
        assert_eq!(
            check(&ok, TESTNET, NOW - CLOCK_TOLERANCE_SECS - 1),
            Err(TicketError::Expired)
        );
        assert_eq!(
            Ticket::parse(&ok[..ok.len() - 1], TESTNET),
            Err(TicketError::Malformed)
        );
        assert_eq!(parsed.to_bytes(), ok);
    }

    /// The text rule applies to the nickname a verifier reads (ticket/3).
    #[test]
    fn a_nickname_with_a_hidden_character_is_refused() {
        let mut t =
            Ticket::parse(&ticket(delegation(rights::GAME_LOGIN, vec![])), TESTNET).unwrap();
        for hidden in ["Vec\u{202e}tor", "Vec\u{200b}tor", "Vec\ntor"] {
            t.nickname = hidden.into();
            assert_eq!(
                Ticket::parse(&t.to_bytes(), TESTNET),
                Err(TicketError::BadName),
                "{hidden:?}"
            );
        }
    }

    /// The version, the label and the limits are in `spec/registry.json`;
    /// ticket/2 is retired; `enc_key` is a named reserve.
    #[test]
    fn version_and_label_are_registered() {
        let registry: serde_json::Value =
            serde_json::from_str(include_str!("../../../../spec/registry.json")).unwrap();
        assert_eq!(registry["ticket"]["version"], TICKET_VERSION);
        assert_eq!(registry["ticket"]["firstByte"], "0x03");
        assert!(registry["labels"].get("dodged/ticket/3\u{0}").is_some());
        assert!(registry["retired"].get("dodged/ticket/2\u{0}").is_some());
        assert_eq!(TICKET_DOMAIN, b"dodged/ticket/3\0");
        assert_eq!(
            registry["ticket"]["clockToleranceSeconds"],
            CLOCK_TOLERANCE_SECS
        );
        assert_eq!(
            registry["ticket"]["serverNonceSeconds"],
            SERVER_NONCE_TTL_SECS
        );
        assert_eq!(registry["delegation"]["maxRevoked"], MAX_REVOKED as u64);
        let tag = format!("0x{DELEGATION_TAG:08x}");
        assert_eq!(registry["delegation"]["cellTag"], tag);
        assert!(DELEGATION_SCHEMA.starts_with(&format!("dodged_delegation#{}", &tag[2..])));
        assert_eq!(
            registry["delegation"]["maxLifetimeSeconds"],
            MAX_LIFETIME_SECS
        );
        assert!(registry["delegation"]["encKey"]
            .as_str()
            .unwrap()
            .contains("reserved"));
    }

    #[test]
    fn delegation_window_and_order() {
        let mut d = delegation(rights::GAME_LOGIN, vec![[0x11; 32], [0xee; 32]]);
        d.verify(NOW).unwrap();
        d.verify(NOW - CLOCK_TOLERANCE_SECS).unwrap();
        assert_eq!(
            d.verify(NOW - CLOCK_TOLERANCE_SECS - 1),
            Err(TicketError::Expired)
        );
        d.revoked.reverse();
        assert_eq!(d.verify(NOW), Err(TicketError::Malformed));
        assert_eq!(d.message_hash(), None);
        d.revoked.reverse();
        // An unknown bit is signed, so changing it breaks the signature; a
        // delegation signed with it verifies (protocol §8).
        d.rights |= 1 << 5;
        assert_eq!(d.verify(NOW), Err(TicketError::BadSignature));
        later_delegation(rights::GAME_LOGIN | 1 << 5)
            .verify(NOW)
            .unwrap();
        let refused = std::panic::catch_unwind(|| delegation(rights::GAME_LOGIN | 1 << 5, vec![]));
        assert!(refused.is_err(), "the signer sets defined bits only");
        let bytes = delegation(rights::GAME_LOGIN, vec![]).to_bytes();
        assert_eq!(
            Delegation::from_bytes(&bytes, TESTNET).unwrap().to_bytes(),
            bytes
        );
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}
