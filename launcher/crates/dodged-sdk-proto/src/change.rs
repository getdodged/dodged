//! Change offers — `dodged/changes/1` (protocol §5.5;
//! docs/source-changes-design.md §5, §9а). An offer names a proposed source
//! tree of a game: a record of at most 1 KiB signed by the device key of the
//! wallet's delegation (§8, right `PROPOSE`). Formats, acceptance and the
//! choice of the current offers, without I/O; the responder and the asker
//! are `dodged-net::changes`.
//!
//! ```text
//! changesRoot(G) = BLAKE3("dodged/changes/1\0" ‖ G)          G — GameKey
//! request  = G: 32 bytes
//! response = len: u16 LE ‖ canonical CBOR [offer] (0–32)      (≤ 32 911 bytes)
//! offer    = byte string: record ‖ sig: 64                     (≤ 1024 bytes)
//! record   = canonical CBOR { 1: gameKey (32 bytes), 2: slot (0–7), 3: signedAt (unix seconds),
//!                             4: delegation (bytes of §8),
//!                             5?: parent (32 bytes), 6?: source { 1: blake3 (32 bytes), 2: size } }
//! sig      = Ed25519(device key of the delegation, "dodged/change/1\0" ‖ record)
//! ```
//!
//! An offer without keys 5 and 6 is a revocation. Unknown keys are skipped.

use std::collections::BTreeMap;

use ed25519_dalek::{Signer, SigningKey};

use crate::{
    cbor::{get_32, get_b, get_u, Value},
    ticket::{rights, verify_strict, Delegation, TicketError, CLOCK_TOLERANCE_SECS},
};

/// ALPN of the offers (§5.5).
pub const ALPN: &[u8] = b"dodged/changes/1";
/// Domain label of the offer's signature.
pub const LABEL: &[u8] = b"dodged/change/1\0";
/// Domain label of the DHT topic of a game's offers.
pub const ROOT_LABEL: &[u8] = b"dodged/changes/1\0";
/// Bytes of an offer: the record and its signature.
pub const MAX_OFFER_BYTES: usize = 1024;
/// Offers in one response.
pub const MAX_OFFERS: usize = 32;
/// Bytes of a whole response, with its length prefix.
pub const MAX_RESPONSE_BYTES: usize = 32_911;
/// Slots of one wallet for one game: `slot` is below it.
pub const SLOTS: u8 = 8;
/// An offer older than this is not accepted; so long a revocation acts.
pub const MAX_AGE_SECS: u64 = 30 * 86_400;
/// A stream is reset with these codes: not a request of `changes/1`, busy.
pub const RESET_REQUEST: u32 = 1;
pub const RESET_BUSY: u32 = 2;
const SIGNATURE_BYTES: usize = 64;

/// The DHT topic of the offers of game `game_key`: announced and looked up
/// as a release root (§5.2, §5.4).
pub fn changes_root(game_key: &[u8; 32]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(ROOT_LABEL);
    hash.update(game_key);
    *hash.finalize().as_bytes()
}

/// The proposed source tree: the list object and its size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source {
    pub blake3: [u8; 32],
    pub size: u64,
}

/// The record of an offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub game_key: [u8; 32],
    pub slot: u8,
    pub signed_at: u64,
    pub delegation: Delegation,
    /// The base release (its manifest hash).
    pub parent: Option<[u8; 32]>,
    pub source: Option<Source>,
}

impl Change {
    /// An offer without a source tree (and without a parent) takes back the
    /// earlier offers of its slot.
    pub fn is_revocation(&self) -> bool {
        self.source.is_none()
    }

    /// The participant: the hash part of the delegation's wallet address.
    pub fn wallet(&self) -> Option<[u8; 32]> {
        self.delegation.wallet.address()
    }

    /// The canonical CBOR of the record: the bytes the device key signs.
    pub fn encode(&self) -> Vec<u8> {
        let mut map = BTreeMap::new();
        map.insert(1, Value::B(self.game_key.to_vec()));
        map.insert(2, Value::U(self.slot.into()));
        map.insert(3, Value::U(self.signed_at));
        map.insert(4, Value::B(self.delegation.to_bytes()));
        if let Some(parent) = self.parent {
            map.insert(5, Value::B(parent.to_vec()));
        }
        if let Some(source) = self.source {
            let mut tree = BTreeMap::new();
            tree.insert(1, Value::B(source.blake3.to_vec()));
            tree.insert(2, Value::U(source.size));
            map.insert(6, Value::M(tree));
        }
        let mut out = Vec::new();
        Value::M(map).encode(&mut out);
        out
    }

    /// The offer: the record signed by `device`, the key of the delegation.
    pub fn sign(&self, device: &SigningKey) -> Vec<u8> {
        sign_record(&self.encode(), device)
    }
}

/// `record ‖ sig` over the record bytes as they are.
fn sign_record(record: &[u8], device: &SigningKey) -> Vec<u8> {
    let signature = device.sign(&signed_message(record)).to_bytes();
    [record, &signature].concat()
}

/// What the device key signs: `LABEL ‖ record`.
pub fn signed_message(record: &[u8]) -> Vec<u8> {
    [LABEL, record].concat()
}

/// Why an offer is not accepted (§5.5), in the order of the checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Longer than [`MAX_OFFER_BYTES`], no signature, not canonical CBOR, a
    /// key of the wrong shape, slot 8 or more, a parent without a source.
    Malformed,
    /// `gameKey` is not the game asked for.
    OtherGame,
    /// `signedAt` is more than a day after now.
    TooFarAhead,
    /// `signedAt` is more than [`MAX_AGE_SECS`] before now.
    Stale,
    /// The delegation does not carry `PROPOSE`.
    NoRight,
    /// The delegation does not act at `signedAt`.
    Expired,
    /// The delegation revokes its own device key.
    Revoked,
    /// The wallet's or the device's signature does not verify.
    Signature,
}

impl From<TicketError> for Refused {
    fn from(error: TicketError) -> Self {
        match error {
            TicketError::Expired => Self::Expired,
            TicketError::Revoked => Self::Revoked,
            TicketError::NoRight => Self::NoRight,
            TicketError::BadSignature => Self::Signature,
            TicketError::Malformed | TicketError::BadName => Self::Malformed,
        }
    }
}

/// An offer that passed the cheap checks; its signatures are not checked
/// yet. The caller may drop it before [`Unverified::verify`] — a hidden
/// wallet, an offer not [`newer`] than the one it holds.
#[derive(Clone, Debug)]
pub struct Unverified {
    change: Change,
    record: Vec<u8>,
    signature: [u8; SIGNATURE_BYTES],
}

impl Unverified {
    pub fn change(&self) -> &Change {
        &self.change
    }

    /// The expensive checks: the right, the delegation at `signedAt` with
    /// the wallet's signature, then the device's signature over the record
    /// bytes as received.
    pub fn verify(self) -> Result<Change, Refused> {
        let delegation = &self.change.delegation;
        if delegation.rights & rights::PROPOSE == 0 {
            return Err(Refused::NoRight);
        }
        delegation.verify(self.change.signed_at)?;
        let message = signed_message(&self.record);
        verify_strict(&delegation.device_key, &message, &self.signature)?;
        Ok(self.change)
    }
}

/// The cheap checks of an offer for game `game_key` at unix time `now`, in
/// the network `network` (the verifier's own, §8): the length, the CBOR,
/// `gameKey`, `signedAt` within `[now − 30 days, now + 1 day]`.
pub fn parse(
    offer: &[u8],
    game_key: &[u8; 32],
    network: i32,
    now: u64,
) -> Result<Unverified, Refused> {
    use Refused::Malformed;
    if offer.len() > MAX_OFFER_BYTES {
        return Err(Malformed);
    }
    let (record, signature) = offer
        .split_last_chunk::<SIGNATURE_BYTES>()
        .ok_or(Malformed)?;
    let Some(Value::M(map)) = Value::decode(record) else {
        return Err(Malformed);
    };
    let slot = get_u(&map, 2).filter(|slot| *slot < u64::from(SLOTS));
    let parent = match map.get(&5) {
        None => None,
        Some(Value::B(parent)) => Some(parent.as_slice().try_into().map_err(|_| Malformed)?),
        Some(_) => return Err(Malformed),
    };
    let source = match map.get(&6) {
        None => None,
        Some(Value::M(tree)) => Some(Source {
            blake3: get_32(tree, 1).ok_or(Malformed)?,
            size: get_u(tree, 2).ok_or(Malformed)?,
        }),
        Some(_) => return Err(Malformed),
    };
    let delegation =
        Delegation::from_bytes(get_b(&map, 4).ok_or(Malformed)?, network).map_err(|_| Malformed)?;
    let change = Change {
        game_key: get_32(&map, 1).ok_or(Malformed)?,
        slot: slot.ok_or(Malformed)? as u8,
        signed_at: get_u(&map, 3).ok_or(Malformed)?,
        delegation,
        parent,
        source,
    };
    if change.parent.is_some() && change.source.is_none() {
        return Err(Malformed);
    }
    if change.game_key != *game_key {
        return Err(Refused::OtherGame);
    }
    if change.signed_at > now.saturating_add(CLOCK_TOLERANCE_SECS) {
        return Err(Refused::TooFarAhead);
    }
    if now.saturating_sub(change.signed_at) > MAX_AGE_SECS {
        return Err(Refused::Stale);
    }
    Ok(Unverified {
        change,
        record: record.to_vec(),
        signature: *signature,
    })
}

/// Every check of an offer: [`parse`], then [`Unverified::verify`].
pub fn accept(
    offer: &[u8],
    game_key: &[u8; 32],
    network: i32,
    now: u64,
) -> Result<Change, Refused> {
    parse(offer, game_key, network, now)?.verify()
}

/// The age order of offers at `now`, the larger the newer: the later
/// `signedAt`, but an offer from the future ranks below every present one
/// until its time comes (of two such, the nearer ranks higher).
pub fn rank(change: &Change, now: u64) -> (bool, u64) {
    match change.signed_at <= now {
        true => (true, change.signed_at),
        false => (false, u64::MAX - change.signed_at),
    }
}

/// The order of two offers of one wallet and slot at `now`: the higher
/// [`rank`] wins; a tie goes to the larger record.
pub fn newer(a: &Change, b: &Change, now: u64) -> bool {
    (rank(a, now), a.encode()) > (rank(b, now), b.encode())
}

/// The current offers of accepted `changes` at `now`: of each wallet and
/// slot the [`newer`] one. A revocation among them stands for its slot
/// until it is older than [`MAX_AGE_SECS`] (then nothing older is accepted
/// either); the caller shows only the others.
pub fn current(changes: impl IntoIterator<Item = Change>, now: u64) -> Vec<Change> {
    let mut best = BTreeMap::<(Option<[u8; 32]>, u8), Change>::new();
    for change in changes {
        let key = (change.wallet(), change.slot);
        if best.get(&key).is_none_or(|held| newer(&change, held, now)) {
            best.insert(key, change);
        }
    }
    best.into_values().collect()
}

/// The response with the first [`MAX_OFFERS`] of `offers` that fit
/// [`MAX_OFFER_BYTES`]: `len: u16 LE ‖ canonical CBOR [offer]`.
pub fn response(offers: &[Vec<u8>]) -> Vec<u8> {
    let offers = offers.iter().filter(|offer| offer.len() <= MAX_OFFER_BYTES);
    let offers = offers.take(MAX_OFFERS).map(|offer| Value::B(offer.clone()));
    let mut message = Vec::new();
    Value::A(offers.collect()).encode(&mut message);
    let len = u16::try_from(message.len()).expect("a response within its limit");
    [&len.to_le_bytes()[..], &message].concat()
}

/// The offers of a response message (the bytes after its length prefix),
/// unchecked: at most [`MAX_OFFERS`] byte strings of at most
/// [`MAX_OFFER_BYTES`]; anything else is not a response.
pub fn read_response(message: &[u8]) -> Option<Vec<Vec<u8>>> {
    if message.len() + 2 > MAX_RESPONSE_BYTES {
        return None;
    }
    let Value::A(offers) = Value::decode(message)? else {
        return None;
    };
    if offers.len() > MAX_OFFERS {
        return None;
    }
    let offers = offers.into_iter().map(|offer| match offer {
        Value::B(offer) if offer.len() <= MAX_OFFER_BYTES => Some(offer),
        _ => None,
    });
    offers.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ticket::{WalletRef, MAX_LIFETIME_SECS, TESTNET, WALLET_V4R2};
    use serde_json::json;

    const NOW: u64 = 1_800_000_000;
    const DAY: u64 = 86_400;
    const GAME: [u8; 32] = [0x50; 32];
    const SOURCE: Source = Source {
        blake3: [0xb0; 32],
        size: 4096,
    };

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
            .collect()
    }

    fn device(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    /// A delegation of wallet `wallet` to device `seed`, acting for 30 days
    /// from `from`.
    fn delegation(
        wallet: u8,
        seed: u8,
        rights: u32,
        from: u64,
        revoked: Vec<[u8; 32]>,
    ) -> Delegation {
        let mut d = Delegation {
            wallet: WalletRef {
                version: WALLET_V4R2,
                wallet_id: 698_983_191,
                public_key: [0; 32],
            },
            network: TESTNET,
            seq: 1,
            not_before: from as u32,
            expires: (from + u64::from(MAX_LIFETIME_SECS)) as u32,
            device_key: device(seed).verifying_key().to_bytes(),
            enc_key: [0; 32],
            rights,
            revoked,
            signed_at: from,
            signature: [0; 64],
        };
        d.sign(&SigningKey::from_bytes(&[wallet; 32]));
        d
    }

    /// Wallet `01…01`, device `02…02`, `PROPOSE`, from a week ago.
    fn usual() -> Delegation {
        delegation(1, 2, rights::PROPOSE, NOW - 7 * DAY, vec![])
    }

    fn change(delegation: Delegation, slot: u8, signed_at: u64, source: Option<Source>) -> Change {
        Change {
            game_key: GAME,
            slot,
            signed_at,
            delegation,
            parent: source.map(|_| [0xa0; 32]),
            source,
        }
    }

    fn offer(change: &Change) -> Vec<u8> {
        change.sign(&device(2))
    }

    /// The record of `change` with `key` set to `value`, signed by device 2.
    fn with_key(change: &Change, key: u64, value: Value) -> Vec<u8> {
        let Some(Value::M(mut map)) = Value::decode(&change.encode()) else {
            unreachable!()
        };
        map.insert(key, value);
        let mut record = Vec::new();
        Value::M(map).encode(&mut record);
        sign_record(&record, &device(2))
    }

    fn verdict(offer: &[u8], now: u64) -> String {
        match accept(offer, &GAME, TESTNET, now) {
            Ok(_) => "accept".into(),
            Err(refused) => format!("{refused:?}"),
        }
    }

    /// `spec/vectors/net/changes.json`: offers signed with public test keys,
    /// the verdict of `accept` for each — a good one, a bad one for each
    /// check, a revocation —, the choice of the current offers, the topic,
    /// a request and responses. `DODGED_WRITE_VECTORS=1` rewrites the file.
    #[test]
    fn shared_vectors() {
        let good = change(usual(), 0, NOW - 60, Some(SOURCE));
        let tampered_delegation = {
            let mut d = usual();
            d.seq = 2;
            offer(&change(d, 0, NOW - 60, Some(SOURCE)))
        };
        let bad_signature = {
            let mut bytes = offer(&good);
            *bytes.last_mut().unwrap() ^= 1;
            bytes
        };
        let trailing_byte = {
            let record = [good.encode(), vec![0]].concat();
            sign_record(&record, &device(2))
        };
        let old = delegation(1, 2, rights::PROPOSE, NOW - MAX_AGE_SECS - 3600, vec![]);
        let revoked_self = {
            let mut keys = vec![[0x11; 32], device(2).verifying_key().to_bytes()];
            keys.sort();
            delegation(1, 2, rights::PROPOSE, NOW - 7 * DAY, keys)
        };
        let cases: Vec<(&str, Vec<u8>, &str)> = vec![
            ("offer", offer(&good), "accept"),
            (
                "offer without a parent",
                offer(&Change {
                    parent: None,
                    ..good.clone()
                }),
                "accept",
            ),
            (
                "revocation",
                offer(&change(usual(), 0, NOW, None)),
                "accept",
            ),
            (
                "unknown key 9 is skipped",
                with_key(&good, 9, Value::T("future".into())),
                "accept",
            ),
            (
                "a day ahead",
                offer(&change(usual(), 0, NOW + DAY, Some(SOURCE))),
                "accept",
            ),
            (
                "30 days old",
                offer(&change(old.clone(), 0, NOW - MAX_AGE_SECS, Some(SOURCE))),
                "accept",
            ),
            (
                "longer than 1024 bytes",
                with_key(&good, 9, Value::B(vec![0; 700])),
                "Malformed",
            ),
            (
                "a trailing byte after the record",
                trailing_byte,
                "Malformed",
            ),
            (
                "slot 8",
                offer(&change(usual(), SLOTS, NOW - 60, Some(SOURCE))),
                "Malformed",
            ),
            (
                "a parent without a source",
                offer(&Change {
                    source: None,
                    ..good.clone()
                }),
                "Malformed",
            ),
            (
                "another game",
                offer(&Change {
                    game_key: [0x51; 32],
                    ..good.clone()
                }),
                "OtherGame",
            ),
            (
                "more than a day ahead",
                offer(&change(usual(), 0, NOW + DAY + 1, Some(SOURCE))),
                "TooFarAhead",
            ),
            (
                "older than 30 days",
                offer(&change(old, 0, NOW - MAX_AGE_SECS - 1, Some(SOURCE))),
                "Stale",
            ),
            (
                "no right PROPOSE",
                offer(&change(
                    delegation(1, 2, rights::GAME_LOGIN, NOW - 7 * DAY, vec![]),
                    0,
                    NOW - 60,
                    Some(SOURCE),
                )),
                "NoRight",
            ),
            (
                "the delegation expired before signedAt",
                offer(&change(
                    delegation(1, 2, rights::PROPOSE, NOW - 40 * DAY, vec![]),
                    0,
                    NOW - 60,
                    Some(SOURCE),
                )),
                "Expired",
            ),
            (
                "the delegation revokes its device",
                offer(&change(revoked_self, 0, NOW - 60, Some(SOURCE))),
                "Revoked",
            ),
            (
                "the delegation changed after the wallet signed it",
                tampered_delegation,
                "Signature",
            ),
            ("bad signature", bad_signature, "Signature"),
            (
                "signed by another device key",
                good.sign(&device(4)),
                "Signature",
            ),
        ];
        assert!(cases[6].1.len() > MAX_OFFER_BYTES);

        // The current offers: wallet 01 in slots 0–2, wallet 03 in slot 0.
        let other = delegation(3, 4, rights::PROPOSE, NOW - 7 * DAY, vec![]);
        let chosen = [
            change(usual(), 0, NOW - 300, Some(SOURCE)),
            change(
                usual(),
                0,
                NOW - 100,
                Some(Source {
                    blake3: [0xb2; 32],
                    size: 8192,
                }),
            ),
            change(usual(), 1, NOW - 300, Some(SOURCE)),
            change(usual(), 1, NOW - 100, None),
            change(usual(), 2, NOW - 100, Some(SOURCE)),
            change(usual(), 2, NOW + 3600, Some(SOURCE)),
            change(other.clone(), 0, NOW - 300, Some(SOURCE)),
        ];
        let chosen_offers = chosen
            .iter()
            .map(
                |change| match change.delegation.device_key == other.device_key {
                    true => change.sign(&device(4)),
                    false => offer(change),
                },
            )
            .collect::<Vec<_>>();
        let at = [(NOW, vec![1, 3, 4, 6]), (NOW + 3600, vec![1, 3, 5, 6])];

        let vectors = json!({
            "spec": "docs/open-protocol-v1.md §5.5",
            "alpn": "dodged/changes/1",
            "network": "testnet",
            "now": NOW,
            "gameKey": hex(&GAME),
            "changesRoot": hex(&changes_root(&GAME)),
            "keys": {
                "note": "public test keys; never use them",
                "wallet": hex(&[1; 32]),
                "device": hex(&[2; 32]),
                "otherWallet": hex(&[3; 32]),
                "otherDevice": hex(&[4; 32]),
            },
            "record": {
                "case": "offer",
                "cbor": hex(&good.encode()),
            },
            "results": ["accept", "Malformed", "OtherGame", "TooFarAhead", "Stale", "NoRight", "Expired", "Revoked", "Signature"],
            "cases": cases.iter().map(|(case, offer, result)| json!({
                "case": case,
                "offer": hex(offer),
                "result": result,
            })).collect::<Vec<_>>(),
            "current": {
                "note": "of each wallet and slot the latest signedAt; one from the future is not newer until its time; a revocation wins its slot",
                "offers": chosen_offers.iter().map(|offer| hex(offer)).collect::<Vec<_>>(),
                "at": at.iter().map(|(now, current)| json!({ "now": now, "current": current })).collect::<Vec<_>>(),
            },
            "request": hex(&GAME),
            "responses": [
                { "case": "two offers", "stream": hex(&response(&[cases[0].1.clone(), cases[2].1.clone()])) },
                { "case": "nothing", "stream": hex(&response(&[])) },
            ],
        });
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../spec/vectors/net/changes.json"
        );
        if std::env::var_os("DODGED_WRITE_VECTORS").is_some() {
            std::fs::write(path, serde_json::to_string_pretty(&vectors).unwrap() + "\n").unwrap();
        }
        let file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(file, vectors, "regenerate with DODGED_WRITE_VECTORS=1");

        // Every case of the file, as another client reads it.
        let now = file["now"].as_u64().unwrap();
        for case in file["cases"].as_array().unwrap() {
            let offer = unhex(case["offer"].as_str().unwrap());
            assert_eq!(verdict(&offer, now), case["result"], "{}", case["case"]);
        }
        let offers = file["current"]["offers"].as_array().unwrap();
        let accepted = offers
            .iter()
            .map(|offer| {
                let offer = unhex(offer.as_str().unwrap());
                accept(&offer, &GAME, TESTNET, now + 3600).unwrap()
            })
            .collect::<Vec<_>>();
        for at in file["current"]["at"].as_array().unwrap() {
            let now = at["now"].as_u64().unwrap();
            let mut current = current(accepted.clone(), now)
                .iter()
                .map(|change| accepted.iter().position(|c| c == change).unwrap())
                .collect::<Vec<_>>();
            current.sort();
            let expected = at["current"].as_array().unwrap();
            let expected = expected.iter().map(|i| i.as_u64().unwrap() as usize);
            assert_eq!(current, expected.collect::<Vec<_>>(), "at {now}");
        }
        assert!(accepted[3].is_revocation());
        for response in file["responses"].as_array().unwrap() {
            let stream = unhex(response["stream"].as_str().unwrap());
            let len = u16::from_le_bytes([stream[0], stream[1]]);
            assert_eq!(usize::from(len), stream.len() - 2);
            assert!(read_response(&stream[2..]).is_some());
        }
        let two = unhex(file["responses"][0]["stream"].as_str().unwrap());
        assert_eq!(
            read_response(&two[2..]),
            Some(vec![cases[0].1.clone(), cases[2].1.clone()])
        );
        assert_eq!(accept(&cases[0].1, &GAME, TESTNET, NOW), Ok(good.clone()));
        assert_eq!(
            accept(&cases[3].1, &GAME, TESTNET, NOW),
            Ok(good),
            "the unknown key is skipped"
        );
    }

    /// The cheap checks come first: an offer of another game or an old one
    /// is refused for that even with a bad signature, and `parse` alone
    /// tells the wallet and the slot without checking signatures.
    #[test]
    fn cheap_checks_come_first() {
        let mut forged = offer(&Change {
            game_key: [0x51; 32],
            ..change(usual(), 3, NOW - 60, Some(SOURCE))
        });
        *forged.last_mut().unwrap() ^= 1;
        assert_eq!(verdict(&forged, NOW), "OtherGame");
        assert_eq!(verdict(&forged[..60], NOW), "Malformed");
        let mut forged = offer(&change(usual(), 3, NOW - 60, Some(SOURCE)));
        *forged.last_mut().unwrap() ^= 1;
        assert_eq!(verdict(&forged, NOW + MAX_AGE_SECS), "Stale");
        let parsed = parse(&forged, &GAME, TESTNET, NOW).unwrap();
        assert_eq!(parsed.change().slot, 3);
        assert_eq!(parsed.change().wallet(), usual().wallet.address());
        assert_eq!(parsed.verify(), Err(Refused::Signature));
        // Another network does not verify the wallet's signature.
        let good = offer(&change(usual(), 0, NOW, Some(SOURCE)));
        let mainnet = accept(&good, &GAME, crate::ticket::MAINNET, NOW);
        assert_eq!(mainnet, Err(Refused::Signature));
    }

    /// The largest offer fits its limit; a full response fits the limit of
    /// a response; one more offer or byte is not a response.
    #[test]
    fn limits_hold() {
        let keys = (0..16u8).map(|i| [i; 32]).collect::<Vec<_>>();
        let largest = Change {
            signed_at: u64::MAX,
            source: Some(Source {
                blake3: [0xff; 32],
                size: u64::MAX,
            }),
            ..change(
                delegation(1, 2, rights::PROPOSE, NOW - DAY, keys),
                SLOTS - 1,
                0,
                Some(SOURCE),
            )
        };
        let largest = offer(&largest);
        assert!(largest.len() <= MAX_OFFER_BYTES, "{}", largest.len());
        let full = vec![vec![7; MAX_OFFER_BYTES]; MAX_OFFERS];
        let stream = response(&full);
        assert!(stream.len() <= MAX_RESPONSE_BYTES, "{}", stream.len());
        assert_eq!(read_response(&stream[2..]), Some(full.clone()));
        let more = [full.clone(), vec![vec![7]]].concat();
        assert_eq!(
            read_response(&response(&more)[2..]).unwrap().len(),
            MAX_OFFERS
        );
        let mut message = Vec::new();
        Value::A(more.iter().map(|o| Value::B(o.clone())).collect()).encode(&mut message);
        assert_eq!(read_response(&message), None, "33 offers");
        let mut message = Vec::new();
        Value::A(vec![Value::B(vec![7; MAX_OFFER_BYTES + 1])]).encode(&mut message);
        assert_eq!(read_response(&message), None, "an offer too long");
        assert_eq!(read_response(&[0xff]), None);
        assert_eq!(read_response(&[0x81, 0x01]), None, "not a byte string");
        assert_eq!(read_response(&[0x80]), Some(vec![]));
    }

    /// The labels, the ALPN, the right and the limits are in
    /// `spec/registry.json`.
    #[test]
    fn names_are_registered() {
        let registry: serde_json::Value =
            serde_json::from_str(include_str!("../../../../spec/registry.json")).unwrap();
        assert!(registry["alpn"].get("dodged/changes/1").is_some());
        assert!(registry["labels"].get("dodged/change/1\u{0}").is_some());
        assert!(registry["labels"].get("dodged/changes/1\u{0}").is_some());
        assert_eq!(ALPN, b"dodged/changes/1");
        assert_eq!(LABEL, b"dodged/change/1\0");
        assert_eq!(ROOT_LABEL, b"dodged/changes/1\0");
        let right = registry["delegation"]["rights"]["6"].as_str().unwrap();
        assert!(right.starts_with("PROPOSE:"), "{right}");
        assert_eq!(rights::PROPOSE, 1 << 6);
        assert!(registry["reserved"]["delegationRights"].get("6").is_none());
        let changes = &registry["changes"];
        assert_eq!(changes["maxOfferBytes"], MAX_OFFER_BYTES);
        assert_eq!(changes["maxOffers"], MAX_OFFERS);
        assert_eq!(changes["maxResponseBytes"], MAX_RESPONSE_BYTES);
        assert_eq!(changes["slots"], SLOTS);
        assert_eq!(changes["maxAgeSeconds"], MAX_AGE_SECS);
        assert_eq!(changes["recordKeys"].as_object().unwrap().len(), 6);
        assert_eq!(changes["resetCodes"].as_object().unwrap().len(), 2);
    }
}
