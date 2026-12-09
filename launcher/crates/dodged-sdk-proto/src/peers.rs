//! The directory of seeders on open nodes — `dodged/peers/1` (protocol
//! §5.4): the signed record of a seeder that has no address of its own to
//! announce, and the three requests an open node answers. Formats and
//! acceptance rules only, without I/O; the directory and its client are
//! `dodged-net::peers`.
//!
//! ```text
//! stream   = one request, then one response; each is len: u16 LE ‖ message
//! message  = canonical CBOR { 1: kind, … }
//! request  = Register { 1: 1, 2: [root: 32 bytes] (1–64), 3: signed }
//!          | Find     { 1: 2, 2: root: 32 bytes }
//!          | Probe    { 1: 3, 2: dhtPort (1–65535) }
//! response = Registered { 1: 1, 2: ok: bool }
//!          | Peers      { 1: 2, 2: [signed] (0–32) }
//!          | Probed     { 1: 3, 2: ok: bool }
//! signed   = a byte string: record ‖ sig: 64                       (≤ 512 bytes)
//! record   = canonical CBOR { 1: endpointId (32 bytes), 2: expires (unix seconds),
//!                             4?: tipWallet (32 bytes, chain 0),
//!                             5?: relayUrl (text, ≤ 255 bytes, http or https) }
//! sig      = Ed25519(node key, "dodged/peers/1\0" ‖ record)
//! ```
//!
//! Keys 4 and 5 of the record mean what they mean in `DGWHO1`; the record
//! has no IP address and no release root.

use crate::{
    cbor::{get_b, get_u, Map, Value},
    whoami::is_relay_url,
};

/// ALPN of the directory (§5.4).
pub const ALPN: &[u8] = b"dodged/peers/1";
/// Domain label of the record's signature.
pub const LABEL: &[u8] = b"dodged/peers/1\0";
/// Release roots in one `Register`.
pub const MAX_ROOTS: usize = 64;
/// Records in one `Peers`.
pub const MAX_RECORDS: usize = 32;
/// Bytes of a signed record: the record and its signature.
pub const MAX_SIGNED_BYTES: usize = 512;
/// Bytes of a request and of a response, without the length prefix.
pub const MAX_REQUEST_BYTES: usize = MAX_ROOTS * 34 + MAX_SIGNED_BYTES + 32;
pub const MAX_RESPONSE_BYTES: usize = MAX_RECORDS * (MAX_SIGNED_BYTES + 3) + 16;
/// A record is accepted until `expires`, when that is at most this far ahead.
pub const MAX_AHEAD_SECS: u64 = 60 * 60;
/// A stream is reset with these codes: a request that is not one of the
/// three, and a request beyond the limits of the open node.
pub const RESET_REQUEST: u32 = 1;
pub const RESET_BUSY: u32 = 2;
#[cfg(feature = "whoami")]
const SIGNATURE_BYTES: usize = 64;
/// Domain label of the order of open nodes for a release root.
pub const ORDER_LABEL: &[u8] = b"dodged/peers-order/1\0";

/// The place of the open node `endpoint_id` among the open nodes of the
/// release root `root` (§5.4): `SHA-256(ORDER_LABEL ‖ root ‖ endpointId)`,
/// the smaller value first. A seeder registers at the first nodes of this
/// order and a downloader asks them first, so the two meet even when many
/// open nodes announce the root.
pub fn order_key(root: &[u8; 32], endpoint_id: &[u8; 32]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(ORDER_LABEL);
    hash.update(root);
    hash.update(endpoint_id);
    hash.finalize().into()
}

/// The record of a seeder for the directory of an open node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// The node key (iroh EndpointId) that signs the record.
    pub endpoint_id: [u8; 32],
    /// Unix seconds after which nobody accepts the record.
    pub expires: u64,
    /// The wallet of the seeder: 32 bytes of an address in chain 0.
    pub tip_wallet: Option<[u8; 32]>,
    /// The relay the seeder is reached through by its key.
    pub relay_url: Option<String>,
}

impl Record {
    /// The canonical CBOR of the record: the bytes the node key signs.
    pub fn encode(&self) -> Vec<u8> {
        let mut map = Map::new();
        map.insert(1, Value::B(self.endpoint_id.to_vec()));
        map.insert(2, Value::U(self.expires));
        if let Some(wallet) = self.tip_wallet {
            map.insert(4, Value::B(wallet.to_vec()));
        }
        if let Some(url) = &self.relay_url {
            map.insert(5, Value::T(url.clone()));
        }
        encode(map)
    }

    /// A record in canonical CBOR with keys 1, 2 (and 4, 5) of the right
    /// shape; unknown keys are skipped (protocol §1).
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let Value::M(map) = Value::decode(bytes)? else {
            return None;
        };
        let tip_wallet = match map.get(&4) {
            None => None,
            Some(Value::B(wallet)) => Some(wallet.as_slice().try_into().ok()?),
            Some(_) => return None,
        };
        let relay_url = match map.get(&5) {
            None => None,
            Some(Value::T(url)) if is_relay_url(url) => Some(url.clone()),
            Some(_) => return None,
        };
        Some(Self {
            endpoint_id: get_b(&map, 1)?.try_into().ok()?,
            expires: get_u(&map, 2)?,
            tip_wallet,
            relay_url,
        })
    }
}

fn encode(map: Map) -> Vec<u8> {
    let mut out = Vec::new();
    Value::M(map).encode(&mut out);
    out
}

/// What the node key signs: `LABEL ‖ record`.
pub fn signed_message(record: &[u8]) -> Vec<u8> {
    [LABEL, record].concat()
}

/// A signed record: `record ‖ sig`.
pub fn signed(record: &[u8], signature: &[u8; 64]) -> Vec<u8> {
    [record, signature].concat()
}

/// Why a signed record is not accepted (§5.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Longer than [`MAX_SIGNED_BYTES`], no signature, a non-canonical or
    /// malformed record.
    Malformed,
    /// `expires` is not after `now`.
    Expired,
    /// `expires` is more than [`MAX_AHEAD_SECS`] after `now`.
    TooFarAhead,
    /// The signature does not verify under `endpointId`.
    Signature,
}

/// Accepts a signed record at unix time `now` (§5.4): at most
/// [`MAX_SIGNED_BYTES`], `now < expires ≤ now + 1 h`, the signature of
/// `endpointId` over the received record bytes.
#[cfg(feature = "whoami")]
pub fn accept(signed: &[u8], now: u64) -> Result<Record, Refused> {
    use ed25519_dalek::{Signature, VerifyingKey};
    if signed.len() > MAX_SIGNED_BYTES {
        return Err(Refused::Malformed);
    }
    let (bytes, signature) = signed
        .split_last_chunk::<SIGNATURE_BYTES>()
        .ok_or(Refused::Malformed)?;
    let record = Record::decode(bytes).ok_or(Refused::Malformed)?;
    if record.expires <= now {
        return Err(Refused::Expired);
    }
    if record.expires - now > MAX_AHEAD_SECS {
        return Err(Refused::TooFarAhead);
    }
    VerifyingKey::from_bytes(&record.endpoint_id)
        .and_then(|key| {
            key.verify_strict(&signed_message(bytes), &Signature::from_bytes(signature))
        })
        .map_err(|_| Refused::Signature)?;
    Ok(record)
}

/// A request to an open node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// "Name me to those who look for these release roots": `record` is the
    /// signed record of the asking node itself.
    Register {
        roots: Vec<[u8; 32]>,
        record: Vec<u8>,
    },
    /// "Who registered for this release root?"
    Find { root: [u8; 32] },
    /// "Does a `DGWHO1` request reach my DHT port from outside?"
    Probe { dht_port: u16 },
}

/// The answer of an open node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Response {
    Registered {
        ok: bool,
    },
    /// Signed records; the asker accepts each one by itself.
    Peers {
        records: Vec<Vec<u8>>,
    },
    Probed {
        ok: bool,
    },
}

const REGISTER: u64 = 1;
const FIND: u64 = 2;
const PROBE: u64 = 3;

impl Request {
    pub fn encode(&self) -> Vec<u8> {
        let mut map = Map::new();
        match self {
            Self::Register { roots, record } => {
                map.insert(1, Value::U(REGISTER));
                let roots = roots.iter().map(|root| Value::B(root.to_vec()));
                map.insert(2, Value::A(roots.collect()));
                map.insert(3, Value::B(record.clone()));
            }
            Self::Find { root } => {
                map.insert(1, Value::U(FIND));
                map.insert(2, Value::B(root.to_vec()));
            }
            Self::Probe { dht_port } => {
                map.insert(1, Value::U(PROBE));
                map.insert(2, Value::U(u64::from(*dht_port)));
            }
        }
        encode(map)
    }

    /// A request of at most [`MAX_REQUEST_BYTES`] within the limits of its
    /// kind; unknown keys are skipped, an unknown kind is not a request.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let map = message(bytes, MAX_REQUEST_BYTES)?;
        Some(match get_u(&map, 1)? {
            REGISTER => {
                let Value::A(roots) = map.get(&2)? else {
                    return None;
                };
                let record = get_b(&map, 3)?;
                if !(1..=MAX_ROOTS).contains(&roots.len()) || record.len() > MAX_SIGNED_BYTES {
                    return None;
                }
                let roots = roots.iter().map(|root| match root {
                    Value::B(root) => root.as_slice().try_into().ok(),
                    _ => None,
                });
                Self::Register {
                    roots: roots.collect::<Option<_>>()?,
                    record: record.to_vec(),
                }
            }
            FIND => Self::Find {
                root: get_b(&map, 2)?.try_into().ok()?,
            },
            PROBE => Self::Probe {
                dht_port: u16::try_from(get_u(&map, 2)?)
                    .ok()
                    .filter(|port| *port != 0)?,
            },
            _ => return None,
        })
    }
}

impl Response {
    pub fn encode(&self) -> Vec<u8> {
        let mut map = Map::new();
        let (kind, value) = match self {
            Self::Registered { ok } => (REGISTER, Value::Bool(*ok)),
            Self::Peers { records } => {
                let records = records.iter().map(|record| Value::B(record.clone()));
                (FIND, Value::A(records.collect()))
            }
            Self::Probed { ok } => (PROBE, Value::Bool(*ok)),
        };
        map.insert(1, Value::U(kind));
        map.insert(2, value);
        encode(map)
    }

    /// A response of at most [`MAX_RESPONSE_BYTES`] within the limits of
    /// its kind; unknown keys are skipped.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let map = message(bytes, MAX_RESPONSE_BYTES)?;
        Some(match (get_u(&map, 1)?, map.get(&2)?) {
            (REGISTER, Value::Bool(ok)) => Self::Registered { ok: *ok },
            (PROBE, Value::Bool(ok)) => Self::Probed { ok: *ok },
            (FIND, Value::A(records)) if records.len() <= MAX_RECORDS => {
                let records = records.iter().map(|record| match record {
                    Value::B(record) if record.len() <= MAX_SIGNED_BYTES => Some(record.clone()),
                    _ => None,
                });
                Self::Peers {
                    records: records.collect::<Option<_>>()?,
                }
            }
            _ => return None,
        })
    }
}

fn message(bytes: &[u8], max: usize) -> Option<Map> {
    match Value::decode(bytes)? {
        Value::M(map) if bytes.len() <= max => Some(map),
        _ => None,
    }
}

/// A message on the stream: `len: u16 LE ‖ message`.
pub fn frame(message: &[u8]) -> Vec<u8> {
    let len = u16::try_from(message.len()).expect("a message within its limit");
    [&len.to_le_bytes()[..], message].concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
            .collect()
    }

    /// The public test key of the vectors: seed `07…07`.
    fn key() -> SigningKey {
        SigningKey::from_bytes(&[7; 32])
    }

    /// The time of the vectors.
    const NOW: u64 = 1_800_000_000;
    const RELAY: &str = "https://relay.example./";

    fn record(expires: u64) -> Record {
        Record {
            endpoint_id: key().verifying_key().to_bytes(),
            expires,
            tip_wallet: Some([0x11; 32]),
            relay_url: Some(RELAY.into()),
        }
    }

    fn sign(record: &[u8]) -> Vec<u8> {
        signed(record, &key().sign(&signed_message(record)).to_bytes())
    }

    /// `record` as CBOR with `key` set to `value`.
    fn with_key(record: &Record, key: u64, value: Value) -> Vec<u8> {
        let Value::M(mut map) = Value::decode(&record.encode()).unwrap() else {
            unreachable!()
        };
        map.insert(key, value);
        encode(map)
    }

    /// `spec/vectors/net/peers.json`: the DHT key of open nodes, records in
    /// canonical CBOR signed with the public test key (seed `07…07`), the
    /// verdict of `accept` for each at the time of the vectors, and the
    /// bytes of every request and response. New cases go to the end.
    #[test]
    fn shared_vectors() {
        let full = record(NOW + 1800);
        let bare = Record {
            tip_wallet: None,
            relay_url: None,
            ..record(NOW + 1)
        };
        let bad_signature = {
            let mut bytes = sign(&full.encode());
            *bytes.last_mut().unwrap() ^= 1;
            bytes
        };
        let swapped_wallet = {
            let signature = key().sign(&signed_message(&full.encode())).to_bytes();
            let other = Record {
                tip_wallet: Some([0x22; 32]),
                ..full.clone()
            };
            signed(&other.encode(), &signature)
        };
        let oversize = with_key(&full, 9, Value::B(vec![0; 400]));
        let cases = [
            ("wallet and relay", sign(&full.encode()), None),
            (
                "the last second, no wallet, no relay",
                sign(&bare.encode()),
                None,
            ),
            (
                "unknown key 9 is skipped",
                sign(&with_key(&full, 9, Value::T("future".into()))),
                None,
            ),
            (
                "one hour ahead",
                sign(&record(NOW + MAX_AHEAD_SECS).encode()),
                None,
            ),
            (
                "expires now",
                sign(&record(NOW).encode()),
                Some(Refused::Expired),
            ),
            (
                "more than an hour ahead",
                sign(&record(NOW + MAX_AHEAD_SECS + 1).encode()),
                Some(Refused::TooFarAhead),
            ),
            ("bad signature", bad_signature, Some(Refused::Signature)),
            (
                "the wallet replaced after signing",
                swapped_wallet,
                Some(Refused::Signature),
            ),
            (
                "longer than 512 bytes",
                sign(&oversize),
                Some(Refused::Malformed),
            ),
            (
                "relay URL of another scheme",
                sign(&with_key(&full, 5, Value::T("ftp://relay.example".into()))),
                Some(Refused::Malformed),
            ),
            (
                "a wallet of 31 bytes",
                sign(&with_key(&full, 4, Value::B(vec![1; 31]))),
                Some(Refused::Malformed),
            ),
            (
                "no expires",
                sign(&with_key(&full, 2, Value::B(vec![1]))),
                Some(Refused::Malformed),
            ),
        ];
        let json_cases = cases
            .iter()
            .map(|(case, signed, refused)| {
                json!({
                    "case": case,
                    "signed": hex(signed),
                    "result": match refused {
                        None => json!("accept"),
                        Some(refused) => json!(format!("{refused:?}")),
                    },
                })
            })
            .collect::<Vec<_>>();
        let (root_a, root_b) = ([0xa1; 32], [0xb2; 32]);
        let requests = [
            (
                "Register two roots",
                Request::Register {
                    roots: vec![root_a, root_b],
                    record: cases[0].1.clone(),
                },
            ),
            ("Find", Request::Find { root: root_a }),
            ("Probe", Request::Probe { dht_port: 6881 }),
        ];
        let responses = [
            ("Registered", Response::Registered { ok: true }),
            (
                "Peers",
                Response::Peers {
                    records: vec![cases[0].1.clone(), cases[1].1.clone()],
                },
            ),
            ("nobody", Response::Peers { records: vec![] }),
            ("Probed", Response::Probed { ok: false }),
        ];
        let framed =
            |case: &str, message: Vec<u8>| json!({ "case": case, "stream": hex(&frame(&message)) });
        // The order of four open nodes for `root_a`, the first of it first.
        let mut order = [[0x01; 32], [0x02; 32], [0x03; 32], [0x04; 32]]
            .map(|node| (order_key(&root_a, &node), node));
        order.sort();
        let order = order
            .iter()
            .map(|(key, node)| json!({ "endpointId": hex(node), "orderKey": hex(key) }))
            .collect::<Vec<_>>();
        let vectors = json!({
            "spec": "docs/open-protocol-v1.md §5.4",
            "alpn": "dodged/peers/1",
            "openKey": hex(&crate::dht::open_key()),
            "key": {
                "seed": hex(&[7; 32]),
                "endpointId": hex(&key().verifying_key().to_bytes()),
                "note": "a public test key; never use it for a node",
            },
            "now": NOW,
            "records": {
                "wallet and relay": {
                    "endpointId": hex(&full.endpoint_id),
                    "expires": full.expires,
                    "tipWallet": hex(&[0x11; 32]),
                    "relayUrl": RELAY,
                    "cbor": hex(&full.encode()),
                },
                "the last second, no wallet, no relay": {
                    "endpointId": hex(&bare.endpoint_id),
                    "expires": bare.expires,
                    "cbor": hex(&bare.encode()),
                },
            },
            "results": ["accept", "Malformed", "Expired", "TooFarAhead", "Signature"],
            "cases": json_cases,
            "requests": requests.iter().map(|(case, request)| framed(case, request.encode())).collect::<Vec<_>>(),
            "responses": responses.iter().map(|(case, response)| framed(case, response.encode())).collect::<Vec<_>>(),
            "order": { "root": hex(&root_a), "nodes": order },
        });
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../spec/vectors/net/peers.json"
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
            let verdict = match accept(&unhex(case["signed"].as_str().unwrap()), now) {
                Ok(_) => "accept".to_owned(),
                Err(refused) => format!("{refused:?}"),
            };
            assert_eq!(
                verdict,
                case["result"].as_str().unwrap(),
                "{}",
                case["case"]
            );
        }
        let body = |case: &serde_json::Value| unhex(case["stream"].as_str().unwrap())[2..].to_vec();
        for (case, (_, request)) in file["requests"].as_array().unwrap().iter().zip(&requests) {
            assert_eq!(Request::decode(&body(case)).as_ref(), Some(request));
        }
        for (case, (_, response)) in file["responses"].as_array().unwrap().iter().zip(&responses) {
            assert_eq!(Response::decode(&body(case)).as_ref(), Some(response));
        }
        assert_eq!(accept(&cases[0].1, NOW), Ok(full.clone()));
        assert_eq!(accept(&cases[1].1, NOW), Ok(bare));
        assert_eq!(
            accept(&cases[2].1, NOW),
            Ok(full),
            "the unknown key is skipped"
        );
    }

    /// A record lives from its signing to `expires`, at most an hour; the
    /// largest record with a signature stays below the limit.
    #[test]
    fn records_expire_and_are_bounded() {
        let signed_record = sign(&record(NOW + 1800).encode());
        assert!(accept(&signed_record, NOW + 1799).is_ok());
        assert_eq!(accept(&signed_record, NOW + 1800), Err(Refused::Expired));
        assert_eq!(
            accept(&signed_record, NOW - 1801),
            Err(Refused::TooFarAhead)
        );
        assert_eq!(accept(&signed_record, u64::MAX), Err(Refused::Expired));
        let largest = Record {
            expires: u64::MAX,
            relay_url: Some(format!("https://{}", "a".repeat(255 - 8))),
            ..record(0)
        };
        assert!(sign(&largest.encode()).len() < MAX_SIGNED_BYTES - 64);
        assert_eq!(Record::decode(&largest.encode()), Some(largest));
        for seed in 0u8..32 {
            let bytes = (0..300u32)
                .map(|i| seed.wrapping_add(i as u8))
                .collect::<Vec<_>>();
            assert!(accept(&bytes, NOW).is_err());
            assert!(accept(&bytes[..usize::from(seed)], NOW).is_err());
        }
    }

    /// Requests and responses round-trip at their limits; one more root,
    /// record or byte, port 0, an unknown kind and a non-canonical message
    /// are not messages. Unknown keys are skipped (§1).
    #[test]
    fn messages_keep_their_limits() {
        let signed_record = vec![7; MAX_SIGNED_BYTES];
        let register = |roots: usize, record: &[u8]| Request::Register {
            roots: (0..roots).map(|index| [index as u8; 32]).collect(),
            record: record.to_vec(),
        };
        let largest = register(MAX_ROOTS, &signed_record);
        assert!(largest.encode().len() <= MAX_REQUEST_BYTES);
        assert_eq!(Request::decode(&largest.encode()), Some(largest));
        assert_eq!(
            Request::decode(&register(MAX_ROOTS + 1, &[1]).encode()),
            None
        );
        assert_eq!(Request::decode(&register(0, &[1]).encode()), None);
        let long = register(1, &[7; MAX_SIGNED_BYTES + 1]).encode();
        assert_eq!(Request::decode(&long), None);
        assert_eq!(
            Request::decode(&Request::Probe { dht_port: 0 }.encode()),
            None
        );

        let peers = |count: usize, len: usize| Response::Peers {
            records: vec![vec![7; len]; count],
        };
        let largest = peers(MAX_RECORDS, MAX_SIGNED_BYTES);
        assert!(largest.encode().len() <= MAX_RESPONSE_BYTES);
        assert_eq!(Response::decode(&largest.encode()), Some(largest));
        assert_eq!(Response::decode(&peers(MAX_RECORDS + 1, 1).encode()), None);
        assert_eq!(
            Response::decode(&peers(1, MAX_SIGNED_BYTES + 1).encode()),
            None
        );
        for ok in [false, true] {
            for response in [Response::Registered { ok }, Response::Probed { ok }] {
                assert_eq!(Response::decode(&response.encode()), Some(response));
            }
        }

        let edit = |message: Vec<u8>, key: u64, value: Value| {
            let Value::M(mut map) = Value::decode(&message).unwrap() else {
                unreachable!()
            };
            map.insert(key, value);
            encode(map)
        };
        let find = Request::Find { root: [3; 32] };
        let future = edit(find.encode(), 9, Value::T("future".into()));
        assert_eq!(Request::decode(&future), Some(find.clone()));
        assert_eq!(Request::decode(&edit(find.encode(), 1, Value::U(4))), None);
        assert_eq!(
            Request::decode(&edit(find.encode(), 2, Value::B(vec![3; 31]))),
            None
        );
        let probed = Response::Probed { ok: true };
        let future = edit(probed.encode(), 9, Value::U(1));
        assert_eq!(Response::decode(&future), Some(probed.clone()));
        assert_eq!(
            Response::decode(&edit(probed.encode(), 2, Value::U(1))),
            None
        );
        // A trailing byte, and key 1 with a two-byte head, are not canonical.
        assert_eq!(Request::decode(&[find.encode(), vec![0]].concat()), None);
        let mut long_head = find.encode();
        assert_eq!(long_head[1..3], [0x01, 0x02]);
        long_head.splice(2..3, [0x18, 0x02]);
        assert_eq!(Request::decode(&long_head), None);
        assert_eq!(frame(&[1, 2, 3]), [3, 0, 1, 2, 3]);
    }

    /// The ALPN, the label and the key of open nodes are in
    /// `spec/registry.json`.
    #[test]
    fn names_are_registered() {
        let registry: serde_json::Value =
            serde_json::from_str(include_str!("../../../../spec/registry.json")).unwrap();
        assert!(registry["alpn"].get("dodged/peers/1").is_some());
        assert!(registry["labels"].get("dodged/peers/1\u{0}").is_some());
        assert!(registry["labels"].get("dodged/open/1\u{0}").is_some());
        assert!(registry["labels"]
            .get("dodged/peers-order/1\u{0}")
            .is_some());
        assert_eq!(ALPN, b"dodged/peers/1");
        assert_eq!(LABEL, b"dodged/peers/1\0");
        assert_eq!(ORDER_LABEL, b"dodged/peers-order/1\0");
        assert_eq!(
            registry["peers"]["recordKeys"].as_object().unwrap().len(),
            4
        );
        assert_eq!(
            registry["peers"]["resetCodes"].as_object().unwrap().len(),
            2
        );
    }
}
