//! "Who are you" — `DGWHO1` (protocol §5.3): the datagram a client sends to
//! the DHT socket of a node that announced a release root, and the signed
//! record the public node answers with. Format and acceptance rules only,
//! without I/O; the responder is `dodged-net::discovery`.
//!
//! ```text
//! request  = "DGWHO1" ‖ nonce: 16 ‖ zeros up to 1100 bytes        (≤ 1200 bytes)
//! response = "DGWHO1" ‖ len: u16 LE ‖ record ‖ sig: 64           not longer than the request
//! record   = canonical CBOR { 1: endpointId (32 bytes), 2: nonce (16 bytes),
//!                             3: [addr] (1–8), 4?: tipWallet (32 bytes, chain 0),
//!                             5?: relayUrl (text, ≤ 255 bytes, http or https) }
//! addr     = a byte string: af: u8 (4 | 6) ‖ ip (4 | 16 bytes) ‖ port: u16 BE
//! sig      = Ed25519(node key, "dodged/whoami/2\0" ‖ record)
//! ```

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::cbor::{get_b, Map, Value};

/// First bytes of a request and of a response; the DHT socket gives every
/// datagram starting with `GP` to DODGED (§5.2).
pub const MAGIC: &[u8; 6] = b"DGWHO1";
/// Domain label of the signature.
pub const LABEL: &[u8] = b"dodged/whoami/2\0";
/// A request is padded with zeros to this length...
pub const REQUEST_BYTES: usize = 1100;
/// ...and a longer one is not answered.
pub const MAX_REQUEST_BYTES: usize = 1200;
/// Addresses in one record.
pub const MAX_ADDRS: usize = 8;
/// Bytes of the relay URL of a record.
pub const MAX_RELAY_URL_BYTES: usize = 255;
pub const SIGNATURE_BYTES: usize = 64;
const NONCE_BYTES: usize = 16;

/// A request for `nonce`, zero-padded to [`REQUEST_BYTES`].
pub fn request(nonce: &[u8; 16]) -> Vec<u8> {
    let mut request = vec![0; REQUEST_BYTES];
    request[..MAGIC.len()].copy_from_slice(MAGIC);
    request[MAGIC.len()..MAGIC.len() + NONCE_BYTES].copy_from_slice(nonce);
    request
}

/// The nonce of a request; `None` for another datagram, one without a
/// nonce or one longer than [`MAX_REQUEST_BYTES`]. The padding is not read.
pub fn request_nonce(datagram: &[u8]) -> Option<[u8; 16]> {
    if datagram.len() > MAX_REQUEST_BYTES {
        return None;
    }
    let nonce = datagram.strip_prefix(MAGIC)?.get(..NONCE_BYTES)?;
    nonce.try_into().ok()
}

/// The signed record of a public node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// The node key (iroh EndpointId) that signs the record.
    pub endpoint_id: [u8; 32],
    /// The nonce of the request this record answers.
    pub nonce: [u8; 16],
    /// Direct QUIC addresses of the node.
    pub addrs: Vec<SocketAddr>,
    /// The tip wallet: 32 bytes of an address in chain 0.
    pub tip_wallet: Option<[u8; 32]>,
    /// The relay the node is reached through when no address of `addrs`
    /// works: an `http` or `https` URL ([`is_relay_url`]).
    pub relay_url: Option<String>,
}

impl Record {
    /// The canonical CBOR of the record: the bytes the node key signs.
    pub fn encode(&self) -> Vec<u8> {
        let mut map = Map::new();
        map.insert(1, Value::B(self.endpoint_id.to_vec()));
        map.insert(2, Value::B(self.nonce.to_vec()));
        let addrs = self.addrs.iter().map(|addr| Value::B(addr_bytes(addr)));
        map.insert(3, Value::A(addrs.collect()));
        if let Some(wallet) = self.tip_wallet {
            map.insert(4, Value::B(wallet.to_vec()));
        }
        if let Some(url) = &self.relay_url {
            map.insert(5, Value::T(url.clone()));
        }
        let mut out = Vec::new();
        Value::M(map).encode(&mut out);
        out
    }

    /// A record in canonical CBOR with keys 1–3 (and 4, 5) of the right
    /// shape; unknown keys are skipped (protocol §1).
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let Value::M(map) = Value::decode(bytes)? else {
            return None;
        };
        let Value::A(addrs) = map.get(&3)? else {
            return None;
        };
        let addrs = addrs.iter().map(|addr| match addr {
            Value::B(bytes) => parse_addr(bytes),
            _ => None,
        });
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
            nonce: get_b(&map, 2)?.try_into().ok()?,
            addrs: addrs.collect::<Option<_>>()?,
            tip_wallet,
            relay_url,
        })
    }
}

/// The relay URL a record may carry: `http://…` or `https://…`, at most
/// [`MAX_RELAY_URL_BYTES`].
pub fn is_relay_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    url.len() <= MAX_RELAY_URL_BYTES && rest.is_some_and(|rest| !rest.is_empty())
}

fn addr_bytes(addr: &SocketAddr) -> Vec<u8> {
    let mut bytes = match addr.ip() {
        IpAddr::V4(ip) => [&[4u8][..], &ip.octets()].concat(),
        IpAddr::V6(ip) => [&[6u8][..], &ip.octets()].concat(),
    };
    bytes.extend_from_slice(&addr.port().to_be_bytes());
    bytes
}

fn parse_addr(bytes: &[u8]) -> Option<SocketAddr> {
    let (ip, port): (IpAddr, &[u8]) = match bytes {
        [4, rest @ ..] if rest.len() == 4 + 2 => (
            Ipv4Addr::from(<[u8; 4]>::try_from(&rest[..4]).ok()?).into(),
            &rest[4..],
        ),
        [6, rest @ ..] if rest.len() == 16 + 2 => (
            Ipv6Addr::from(<[u8; 16]>::try_from(&rest[..16]).ok()?).into(),
            &rest[16..],
        ),
        _ => return None,
    };
    Some(SocketAddr::new(
        ip,
        u16::from_be_bytes(port.try_into().ok()?),
    ))
}

/// What the node key signs: `LABEL ‖ record`.
pub fn signed_message(record: &[u8]) -> Vec<u8> {
    [LABEL, record].concat()
}

/// The answer to a request of `request_len` bytes; `None` when it would be
/// longer than the request (no amplification).
pub fn response(record: &[u8], signature: &[u8; 64], request_len: usize) -> Option<Vec<u8>> {
    let len = u16::try_from(record.len()).ok()?;
    let response = [MAGIC, &len.to_le_bytes()[..], record, signature].concat();
    (response.len() <= request_len.min(MAX_REQUEST_BYTES)).then_some(response)
}

/// The record bytes and the signature of a response of exactly that length.
pub fn split_response(bytes: &[u8]) -> Option<(&[u8], [u8; 64])> {
    let rest = bytes.strip_prefix(MAGIC)?;
    let len = usize::from(u16::from_le_bytes(rest.get(..2)?.try_into().ok()?));
    let rest = &rest[2..];
    if rest.len() != len + SIGNATURE_BYTES {
        return None;
    }
    Some((&rest[..len], rest[len..].try_into().ok()?))
}

/// A globally routable unicast address, the only kind a record carries: no
/// LAN, ULA, CGNAT, link-local, loopback, multicast, documentation,
/// benchmarking or reserved ranges, no IPv4-mapped IPv6.
pub fn is_global_unicast(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_unspecified()
                || ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_broadcast()
                || ip.is_documentation()
                || ip.is_multicast()
                || a == 0
                || a >= 240
                || (a == 100 && b & 0xc0 == 64)
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && b & 0xfe == 18))
        }
        // 2000::/3 without documentation 2001:db8::/32.
        IpAddr::V6(ip) => {
            let segments = ip.segments();
            segments[0] & 0xe000 == 0x2000 && !(segments[0] == 0x2001 && segments[1] == 0x0db8)
        }
    }
}

/// Why a response is not accepted (§5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not a response, a wrong length, a non-canonical or malformed record.
    Malformed,
    /// The record answers another request.
    ForeignNonce,
    /// No address or more than [`MAX_ADDRS`].
    AddressCount,
    /// An address that is not global unicast, or port 0.
    NotPublic,
    /// The responder's IP is not among the addresses.
    ResponderMissing,
    /// The signature does not verify under `endpointId`.
    Signature,
}

/// Accepts the response of `from` to our request with `nonce` (§5.3): our
/// nonce; 1–8 global unicast addresses with a port, the responder's IP among
/// them; the signature of `endpointId` over the received record bytes.
/// Loopback addresses are accepted from a loopback responder only: such a
/// record is not reachable from another host (local test networks).
#[cfg(feature = "whoami")]
pub fn accept(response: &[u8], nonce: &[u8; 16], from: SocketAddr) -> Result<Record, Refused> {
    use ed25519_dalek::{Signature, VerifyingKey};
    let (bytes, signature) = split_response(response).ok_or(Refused::Malformed)?;
    let record = Record::decode(bytes).ok_or(Refused::Malformed)?;
    if record.nonce != *nonce {
        return Err(Refused::ForeignNonce);
    }
    if !(1..=MAX_ADDRS).contains(&record.addrs.len()) {
        return Err(Refused::AddressCount);
    }
    let responder = from.ip().to_canonical();
    let allowed = |addr: &SocketAddr| {
        addr.port() != 0
            && (is_global_unicast(addr.ip()) || addr.ip().is_loopback() && responder.is_loopback())
    };
    if !record.addrs.iter().all(allowed) {
        return Err(Refused::NotPublic);
    }
    if !record.addrs.iter().any(|addr| addr.ip() == responder) {
        return Err(Refused::ResponderMissing);
    }
    VerifyingKey::from_bytes(&record.endpoint_id)
        .and_then(|key| {
            key.verify_strict(&signed_message(bytes), &Signature::from_bytes(&signature))
        })
        .map_err(|_| Refused::Signature)?;
    Ok(record)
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

    const NONCE: [u8; 16] = [0x42; 16];
    const RELAY: &str = "https://relay.example./";

    fn record(addrs: &[&str], tip_wallet: Option<[u8; 32]>) -> Record {
        Record {
            endpoint_id: key().verifying_key().to_bytes(),
            nonce: NONCE,
            addrs: addrs.iter().map(|addr| addr.parse().unwrap()).collect(),
            tip_wallet,
            relay_url: None,
        }
    }

    /// A record with key 5 set to `value`, as CBOR.
    fn with_key_5(value: Value) -> Vec<u8> {
        let Value::M(mut map) = Value::decode(&record(&["8.8.8.8:4433"], None).encode()).unwrap()
        else {
            unreachable!()
        };
        map.insert(5, value);
        let mut out = Vec::new();
        Value::M(map).encode(&mut out);
        out
    }

    fn signed(record_bytes: &[u8]) -> Vec<u8> {
        let signature = key().sign(&signed_message(record_bytes)).to_bytes();
        response(record_bytes, &signature, REQUEST_BYTES).unwrap()
    }

    /// `spec/vectors/net/dgwho1.json`: the request, records in canonical
    /// CBOR, signed responses with the public test key (seed `07…07`), and
    /// the verdict of `accept` for each response and responder. Unknown
    /// record keys are skipped; the signature covers the bytes received.
    /// New cases go to the end: the earlier ones stay byte for byte.
    #[test]
    fn shared_vectors() {
        let public = record(&["93.184.216.34:4433", "[2a00:1450::9]:4433"], None);
        let tipped = record(&["8.8.8.8:4433"], Some([0x11; 32]));
        let relayed = Record {
            relay_url: Some(RELAY.into()),
            ..record(&["8.8.8.8:4433"], None)
        };
        let with_unknown = {
            let Value::M(mut map) =
                Value::decode(&record(&["8.8.8.8:4433"], None).encode()).unwrap()
            else {
                unreachable!()
            };
            map.insert(9, Value::T("future".into()));
            let mut out = Vec::new();
            Value::M(map).encode(&mut out);
            out
        };
        let nine = (0..9)
            .map(|n| format!("8.8.8.8:{}", 4000 + n))
            .collect::<Vec<_>>();
        let nine = record(&nine.iter().map(String::as_str).collect::<Vec<_>>(), None);
        let mut foreign = record(&["8.8.8.8:4433"], None);
        foreign.nonce = [0x43; 16];
        let bad_signature = {
            let mut bytes = signed(&public.encode());
            *bytes.last_mut().unwrap() ^= 1;
            bytes
        };
        let google = "8.8.8.8:6881";
        let cases = [
            (
                "public node, IPv4 and IPv6",
                signed(&public.encode()),
                "93.184.216.34:6881",
                None,
            ),
            ("tip wallet", signed(&tipped.encode()), google, None),
            (
                "unknown key 9 is skipped",
                signed(&with_unknown),
                google,
                None,
            ),
            (
                "another responder",
                signed(&public.encode()),
                google,
                Some(Refused::ResponderMissing),
            ),
            (
                "foreign nonce",
                signed(&foreign.encode()),
                google,
                Some(Refused::ForeignNonce),
            ),
            (
                "nine addresses",
                signed(&nine.encode()),
                google,
                Some(Refused::AddressCount),
            ),
            (
                "no address",
                signed(&record(&[], None).encode()),
                google,
                Some(Refused::AddressCount),
            ),
            (
                "a LAN address",
                signed(&record(&[google, "192.168.1.5:4433"], None).encode()),
                google,
                Some(Refused::NotPublic),
            ),
            (
                "port 0",
                signed(&record(&["8.8.8.8:0"], None).encode()),
                google,
                Some(Refused::NotPublic),
            ),
            (
                "bad signature",
                bad_signature,
                "93.184.216.34:6881",
                Some(Refused::Signature),
            ),
            ("relay URL", signed(&relayed.encode()), google, None),
            (
                "relay URL of another scheme",
                signed(&with_key_5(Value::T("ftp://relay.example".into()))),
                google,
                Some(Refused::Malformed),
            ),
        ];
        let json_cases = cases
            .iter()
            .map(|(case, response, from, refused)| {
                let (record, _) = split_response(response).unwrap();
                json!({
                    "case": case,
                    "record": hex(record),
                    "response": hex(response),
                    "from": from,
                    "result": match refused {
                        None => json!("accept"),
                        Some(refused) => json!(format!("{refused:?}")),
                    },
                })
            })
            .collect::<Vec<_>>();
        let vectors = json!({
            "spec": "docs/open-protocol-v1.md §5.3",
            "key": {
                "seed": hex(&[7; 32]),
                "endpointId": hex(&key().verifying_key().to_bytes()),
                "note": "a public test key; never use it for a node",
            },
            "request": { "nonce": hex(&NONCE), "bytes": hex(&request(&NONCE)) },
            "records": {
                "public node, IPv4 and IPv6": {
                    "endpointId": hex(&public.endpoint_id),
                    "nonce": hex(&public.nonce),
                    "addrs": ["93.184.216.34:4433", "[2a00:1450::9]:4433"],
                    "cbor": hex(&public.encode()),
                },
                "tip wallet": {
                    "endpointId": hex(&tipped.endpoint_id),
                    "nonce": hex(&tipped.nonce),
                    "addrs": ["8.8.8.8:4433"],
                    "tipWallet": hex(&[0x11; 32]),
                    "cbor": hex(&tipped.encode()),
                },
                "relay URL": {
                    "endpointId": hex(&relayed.endpoint_id),
                    "nonce": hex(&relayed.nonce),
                    "addrs": ["8.8.8.8:4433"],
                    "relayUrl": RELAY,
                    "cbor": hex(&relayed.encode()),
                },
            },
            "results": ["accept", "Malformed", "ForeignNonce", "AddressCount", "NotPublic", "ResponderMissing", "Signature"],
            "cases": json_cases,
        });
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../spec/vectors/net/dgwho1.json"
        );
        if std::env::var_os("DODGED_WRITE_VECTORS").is_some() {
            std::fs::write(path, serde_json::to_string_pretty(&vectors).unwrap() + "\n").unwrap();
        }
        let file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(file, vectors, "regenerate with DODGED_WRITE_VECTORS=1");

        // Every case of the file, as another client reads it.
        for case in file["cases"].as_array().unwrap() {
            let response = unhex(case["response"].as_str().unwrap());
            let from: SocketAddr = case["from"].as_str().unwrap().parse().unwrap();
            let verdict = match accept(&response, &NONCE, from) {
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
        let tipped_back = accept(&cases[1].1, &NONCE, google.parse().unwrap()).unwrap();
        assert_eq!(tipped_back, tipped);
        assert_eq!(Record::decode(&tipped.encode()), Some(tipped));
        let skipped = accept(&cases[2].1, &NONCE, google.parse().unwrap()).unwrap();
        assert_eq!(
            skipped.addrs,
            vec!["8.8.8.8:4433".parse::<SocketAddr>().unwrap()]
        );
        let relayed_back = accept(&cases[10].1, &NONCE, google.parse().unwrap()).unwrap();
        assert_eq!(relayed_back, relayed);
        assert_eq!(Record::decode(&relayed.encode()), Some(relayed));
    }

    /// Key 5 follows key 4 in the canonical order; a relay URL that is not
    /// text, has another scheme, no host or more than 255 bytes makes the
    /// record malformed.
    #[test]
    fn relay_url_is_optional_text_of_a_bounded_length() {
        let both = Record {
            relay_url: Some(RELAY.into()),
            ..record(&["8.8.8.8:4433"], Some([0x11; 32]))
        };
        let Value::M(map) = Value::decode(&both.encode()).unwrap() else {
            unreachable!()
        };
        assert_eq!(map.keys().copied().collect::<Vec<_>>(), [1, 2, 3, 4, 5]);
        assert_eq!(Record::decode(&both.encode()), Some(both));
        let longest = format!("http://{}", "a".repeat(MAX_RELAY_URL_BYTES - 7));
        for url in [RELAY, "http://127.0.0.1:3340/", longest.as_str()] {
            let decoded = Record::decode(&with_key_5(Value::T(url.into()))).unwrap();
            assert_eq!(decoded.relay_url.as_deref(), Some(url));
        }
        let too_long = format!("{longest}a");
        for bad in [
            Value::B(RELAY.as_bytes().to_vec()),
            Value::U(5),
            Value::T(String::new()),
            Value::T("https://".into()),
            Value::T("relay.example".into()),
            Value::T("wss://relay.example".into()),
            Value::T(too_long),
        ] {
            assert_eq!(Record::decode(&with_key_5(bad.clone())), None, "{bad:?}");
        }
    }

    #[test]
    fn requests_and_lengths() {
        let request = request(&NONCE);
        assert_eq!(request.len(), REQUEST_BYTES);
        assert_eq!(request_nonce(&request), Some(NONCE));
        assert_eq!(
            request_nonce(&request[..22]),
            Some(NONCE),
            "padding is not read"
        );
        assert_eq!(request_nonce(&request[..21]), None);
        assert_eq!(request_nonce(&vec![0; 1201]), None);
        let mut long = request.clone();
        long.resize(MAX_REQUEST_BYTES + 1, 0);
        assert_eq!(request_nonce(&long), None);
        assert_eq!(request_nonce(b"GPWHO2 0123456789abcdef"), None);
        assert_eq!(request_nonce(b"d1:ad2:id20:"), None);

        // The answer is never longer than the request.
        let record = record(&["8.8.8.8:4433"], Some([1; 32])).encode();
        let full = response(&record, &[0; 64], REQUEST_BYTES).unwrap();
        assert!(response(&record, &[0; 64], full.len()).is_some());
        assert!(response(&record, &[0; 64], full.len() - 1).is_none());
        assert_eq!(split_response(&full), Some((record.as_slice(), [0; 64])));
        assert_eq!(split_response(&full[..full.len() - 1]), None);
        assert_eq!(split_response(&[full.as_slice(), &[0]].concat()), None);
        // Eight IPv6 addresses, a tip wallet and the longest relay URL stay
        // below the request.
        let eight = (0..8).map(|n| SocketAddr::new("2a00:1450::1".parse().unwrap(), 4000 + n));
        let largest = Record {
            endpoint_id: [1; 32],
            nonce: NONCE,
            addrs: eight.collect(),
            tip_wallet: Some([2; 32]),
            relay_url: Some(format!("https://{}", "a".repeat(MAX_RELAY_URL_BYTES - 8))),
        };
        assert!(
            response(&largest.encode(), &[0; 64], REQUEST_BYTES)
                .unwrap()
                .len()
                < 700
        );
    }

    /// A non-canonical record, a wrong address family or length, a wallet
    /// of another length and arbitrary bytes are malformed, never a panic.
    #[test]
    fn malformed_records() {
        let good = record(&["8.8.8.8:4433"], None);
        let mut map = Map::new();
        map.insert(1, Value::B(good.endpoint_id.to_vec()));
        map.insert(2, Value::B(good.nonce.to_vec()));
        let encode = |map: &Map| {
            let mut out = Vec::new();
            Value::M(map.clone()).encode(&mut out);
            out
        };
        for addr in [
            vec![5u8, 8, 8, 8, 8, 0, 1],
            vec![4, 8, 8, 8, 8, 0],
            vec![6; 18],
        ] {
            let mut bad = map.clone();
            bad.insert(3, Value::A(vec![Value::B(addr)]));
            assert_eq!(Record::decode(&encode(&bad)), None);
        }
        let mut wallet = map.clone();
        wallet.insert(3, Value::A(vec![Value::B(addr_bytes(&good.addrs[0]))]));
        assert!(Record::decode(&encode(&wallet)).is_some());
        wallet.insert(4, Value::B(vec![1; 31]));
        assert_eq!(Record::decode(&encode(&wallet)), None);
        // Key 2 with a two-byte head for its 16-byte string is not canonical.
        let mut long_head = good.encode();
        assert_eq!(long_head[36..38], [0x02, 0x50]);
        long_head.splice(37..38, [0x58, 0x10]);
        assert_eq!(Record::decode(&long_head), None);
        for seed in 0u8..32 {
            let bytes = (0..300u32)
                .map(|i| seed.wrapping_add(i as u8))
                .collect::<Vec<_>>();
            let _ = Record::decode(&bytes);
            assert!(accept(&bytes, &NONCE, "8.8.8.8:1".parse().unwrap()).is_err());
        }
    }

    /// The magic and the label are in `spec/registry.json`; the magics of
    /// the earlier name are retired.
    #[test]
    fn magic_and_label_are_registered() {
        let registry: serde_json::Value =
            serde_json::from_str(include_str!("../../../../spec/registry.json")).unwrap();
        assert!(registry["datagrams"]["magics"].get("DGWHO1").is_some());
        assert!(registry["labels"].get("dodged/whoami/2\u{0}").is_some());
        assert!(registry["retired"].get("GPWHO1").is_some());
        assert!(registry["retired"].get("GPWHO2").is_some());
        assert_eq!(std::str::from_utf8(MAGIC).unwrap(), "DGWHO1");
        assert_eq!(LABEL, b"dodged/whoami/2\0");
        assert_eq!(
            registry["whoami"]["recordKeys"].as_object().unwrap().len(),
            5
        );
    }

    #[test]
    fn global_unicast_addresses() {
        for private in [
            "10.0.0.1",
            "172.17.0.2",
            "192.168.1.5",
            "100.64.0.1",
            "100.127.255.1",
            "169.254.1.1",
            "127.0.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "192.0.2.1",
            "198.18.0.1",
            "fd00::1",
            "fc00::1",
            "fe80::1",
            "::1",
            "::",
            "ff02::1",
            "2001:db8::1",
            "::ffff:8.8.8.8",
        ] {
            assert!(!is_global_unicast(private.parse().unwrap()), "{private}");
        }
        for public in ["8.8.8.8", "100.128.0.1", "172.32.0.1", "2a00:1450::1"] {
            assert!(is_global_unicast(public.parse().unwrap()), "{public}");
        }
        // A loopback responder may name loopback addresses (test networks).
        let local = record(&["127.0.0.1:4433"], None);
        let response = signed(&local.encode());
        assert!(accept(&response, &NONCE, "127.0.0.1:6881".parse().unwrap()).is_ok());
        assert_eq!(
            accept(&response, &NONCE, "8.8.8.8:6881".parse().unwrap()),
            Err(Refused::NotPublic)
        );
        // An IPv4 responder seen through a dual-stack socket is the same IP.
        let v4 = signed(&record(&["8.8.8.8:4433"], None).encode());
        assert!(accept(&v4, &NONCE, "[::ffff:8.8.8.8]:6881".parse().unwrap()).is_ok());
    }
}
