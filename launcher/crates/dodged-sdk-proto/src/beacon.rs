//! Game server beacon `DGSRV1` and the server's hello (protocol §9): a
//! client finds the servers of a game by `serverKey(GameKey)` in the DHT
//! (§5.2) and asks each one over UDP; on the game connection the server
//! proves it holds the key whose fingerprint the client was given. Format and
//! acceptance only, without I/O; the server browser is
//! `src-tauri/src/servers.rs`. Vectors: `store/spec/vectors/servers/`.
//!
//! ```text
//! request      = "DGSRV1" ‖ nonce: 16 ‖ zeros                             (≤ 1200 bytes)
//! reply        = "DGSRV1" ‖ nonce: 16 ‖ key: 32 ‖ info_len: u16 LE ‖ info ‖ sig: 64
//!                not longer than the request; info is I-JSON
//! sig          = Ed25519(key, "dodged/beacon/1\0" ‖ every reply byte before sig)
//! fingerprint  = SHA-256("dodged/server-key/2\0" ‖ key)
//! server_hello = key: 32 ‖ Ed25519(key, "dodged/server-hello/1\0" ‖ client_nonce: 32)
//! ```
//!
//! Required `info` fields: `gameKey` (64 hex), `gamePort`, `name`, `players`,
//! `maxPlayers`; unknown ones are skipped. A beacon without `gameKey` or with
//! another game's is dropped.
use crate::ids::GameKey;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// First bytes of a request and of a reply (§5.2: a server may answer it on
/// the port it announced in the DHT).
pub const MAGIC: &[u8; 6] = b"DGSRV1";
/// Domain label of the signature.
pub const LABEL: &[u8] = b"dodged/beacon/1\0";
/// Domain label of the server's hello.
pub const HELLO_LABEL: &[u8] = b"dodged/server-hello/1\0";
/// A server's hello: its key and the signature of the client's nonce.
pub const HELLO_BYTES: usize = 32 + SIGNATURE_BYTES;
/// Domain label of the key fingerprint.
pub const KEY_LABEL: &[u8] = b"dodged/server-key/2\0";
/// A request is at most this long; this client pads its own to it, so a
/// reply may use the whole datagram.
pub const MAX_REQUEST_BYTES: usize = 1200;
pub const SIGNATURE_BYTES: usize = 64;
const NONCE_BYTES: usize = 16;
/// Magic, nonce, key and `info_len`.
const HEAD_BYTES: usize = 6 + NONCE_BYTES + 32 + 2;

/// A request for `nonce`, zero-padded to [`MAX_REQUEST_BYTES`].
pub fn request(nonce: &[u8; 16]) -> Vec<u8> {
    let mut request = vec![0; MAX_REQUEST_BYTES];
    request[..MAGIC.len()].copy_from_slice(MAGIC);
    request[MAGIC.len()..MAGIC.len() + NONCE_BYTES].copy_from_slice(nonce);
    request
}

/// The nonce of a request (the server's side); `None` for another datagram
/// or one longer than [`MAX_REQUEST_BYTES`]. The padding is not read.
pub fn request_nonce(datagram: &[u8]) -> Option<[u8; 16]> {
    if datagram.len() > MAX_REQUEST_BYTES {
        return None;
    }
    datagram
        .strip_prefix(MAGIC)?
        .get(..NONCE_BYTES)?
        .try_into()
        .ok()
}

/// The fingerprint of a server key: what `page.servers`, `context.json`
/// (`connect.fingerprint`) and the login ticket name.
pub fn fingerprint(key: &[u8; 32]) -> [u8; 32] {
    Sha256::new()
        .chain_update(KEY_LABEL)
        .chain_update(key)
        .finalize()
        .into()
}

/// The server's hello to `client_nonce` (a server, or a test): the proof
/// that the other end of the game connection holds the beacon key.
pub fn hello(key: &SigningKey, client_nonce: &[u8; 32]) -> [u8; HELLO_BYTES] {
    let mut hello = [0; HELLO_BYTES];
    hello[..32].copy_from_slice(&key.verifying_key().to_bytes());
    let signature = key.sign(&[HELLO_LABEL, client_nonce].concat());
    hello[32..].copy_from_slice(&signature.to_bytes());
    hello
}

/// The game's check before it asks for a ticket (§9): `hello` answers our
/// `client_nonce` and its key is the one of `fingerprint` — the fingerprint
/// of `context.json` or of the server browser.
pub fn accept_hello(hello: &[u8], client_nonce: &[u8; 32], fingerprint: &[u8; 32]) -> bool {
    let Some((key, signature)) = hello.split_first_chunk::<32>() else {
        return false;
    };
    let Ok(signature) = Signature::from_slice(signature) else {
        return false;
    };
    self::fingerprint(key) == *fingerprint
        && VerifyingKey::from_bytes(key)
            .and_then(|k| k.verify_strict(&[HELLO_LABEL, client_nonce].concat(), &signature))
            .is_ok()
}

/// The length of a [`reply`] with `info_len` bytes of info: a server
/// answers only a request at least this long.
pub fn reply_len(info_len: usize) -> usize {
    HEAD_BYTES + info_len + SIGNATURE_BYTES
}

/// A signed reply of the server holding `key` (a server, or a test).
pub fn reply(key: &SigningKey, nonce: &[u8; 16], info: &[u8]) -> Vec<u8> {
    let mut reply = Vec::with_capacity(reply_len(info.len()));
    reply.extend_from_slice(MAGIC);
    reply.extend_from_slice(nonce);
    reply.extend_from_slice(&key.verifying_key().to_bytes());
    reply.extend_from_slice(&(info.len() as u16).to_le_bytes());
    reply.extend_from_slice(info);
    let signature = key.sign(&[LABEL, &reply[..]].concat());
    reply.extend_from_slice(&signature.to_bytes());
    reply
}

/// An accepted beacon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Beacon {
    pub key: [u8; 32],
    pub fingerprint: [u8; 32],
    pub game_key: GameKey,
    pub game_port: u16,
    pub name: String,
    pub players: u32,
    pub max_players: u32,
}

/// Why a reply is not a beacon (the verdicts of the vectors).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Longer than the request it answers.
    TooLong,
    /// Not `DGSRV1`.
    Magic,
    /// Not our nonce.
    Nonce,
    /// Not exactly head ‖ info ‖ signature.
    Length,
    Signature,
    /// Not I-JSON with the required fields of the right types.
    Info,
    /// Another game's server.
    GameKey,
    /// The name has a hidden character (the text rule, §1.5).
    Name,
}

impl Refusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TooLong => "too long",
            Self::Magic => "magic",
            Self::Nonce => "nonce",
            Self::Length => "length",
            Self::Signature => "signature",
            Self::Info => "info",
            Self::GameKey => "game key",
            Self::Name => "name",
        }
    }
}

/// Unknown fields are skipped; a repeated known one is an error (serde).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Info {
    game_key: String,
    game_port: u16,
    name: String,
    players: u32,
    max_players: u32,
}

/// The beacon in `reply` to our request of `request_len` bytes with `nonce`.
/// With `game`, a beacon of another game is refused; without it (no game
/// chosen yet) any game's beacon is accepted, with its `gameKey`.
pub fn accept(
    reply: &[u8],
    nonce: &[u8; 16],
    request_len: usize,
    game: Option<&GameKey>,
) -> Result<Beacon, Refusal> {
    if reply.len() > request_len.min(MAX_REQUEST_BYTES) {
        return Err(Refusal::TooLong);
    }
    let rest = reply.strip_prefix(MAGIC).ok_or(Refusal::Magic)?;
    let (head, rest) = rest
        .split_at_checked(NONCE_BYTES + 32 + 2)
        .ok_or(Refusal::Length)?;
    if head[..NONCE_BYTES] != nonce[..] {
        return Err(Refusal::Nonce);
    }
    let key: [u8; 32] = head[NONCE_BYTES..NONCE_BYTES + 32].try_into().unwrap();
    let info_len = u16::from_le_bytes([head[48], head[49]]) as usize;
    if rest.len() != info_len + SIGNATURE_BYTES {
        return Err(Refusal::Length);
    }
    let (info, signature) = rest.split_at(info_len);
    let signature = Signature::from_slice(signature).map_err(|_| Refusal::Signature)?;
    let signed = [LABEL, &reply[..reply.len() - SIGNATURE_BYTES]].concat();
    VerifyingKey::from_bytes(&key)
        .and_then(|k| k.verify_strict(&signed, &signature))
        .map_err(|_| Refusal::Signature)?;
    let info: Info = serde_json::from_slice(info).map_err(|_| Refusal::Info)?;
    let game_key = GameKey::from_hex(&info.game_key).ok_or(Refusal::Info)?;
    if info.game_port == 0 {
        return Err(Refusal::Info);
    }
    if game.is_some_and(|game| *game != game_key) {
        return Err(Refusal::GameKey);
    }
    if info.name.chars().any(crate::text::is_hidden) {
        return Err(Refusal::Name);
    }
    Ok(Beacon {
        key,
        fingerprint: fingerprint(&key),
        game_key,
        game_port: info.game_port,
        name: info.name,
        players: info.players,
        max_players: info.max_players,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONCE: [u8; 16] = [9; 16];
    const GAME: GameKey = GameKey([0x50; 32]);

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }
    fn info(game: &str, extra: &str) -> String {
        format!(
            r#"{{"gameKey":"{game}","gamePort":2302,"name":"Vector","players":3,"maxPlayers":60{extra}}}"#
        )
    }

    /// The public test key of the vectors: seed `07…07`.
    fn key() -> SigningKey {
        SigningKey::from_bytes(&[7; 32])
    }

    /// (case, reply, request length, expected game, verdict).
    type Case = (&'static str, Vec<u8>, usize, Option<GameKey>, &'static str);

    fn cases() -> Vec<Case> {
        let game = GAME.to_hex();
        let ok = reply(&key(), &NONCE, info(&game, "").as_bytes());
        assert_eq!(ok.len(), reply_len(info(&game, "").len()));
        let mut tampered = ok.clone();
        tampered[HEAD_BYTES + 3] ^= 1;
        let mut bad_signature = ok.clone();
        *bad_signature.last_mut().unwrap() ^= 1;
        let mut other_magic = ok.clone();
        other_magic[..6].copy_from_slice(b"GPSRV2");
        let mut trailing = ok.clone();
        trailing.push(0);
        let signed = |text: &str| reply(&key(), &NONCE, text.as_bytes());
        vec![
            ("ok", ok.clone(), MAX_REQUEST_BYTES, Some(GAME), "ok"),
            (
                "unknown info fields are skipped",
                signed(&info(
                    &game,
                    r#","map":"mapPlus","future":{"kept":[1,2]}"#,
                )),
                MAX_REQUEST_BYTES,
                Some(GAME),
                "ok",
            ),
            (
                "no game chosen: any game",
                ok.clone(),
                MAX_REQUEST_BYTES,
                None,
                "ok",
            ),
            (
                "gameKey in upper case",
                signed(&info(&game.to_uppercase(), "")),
                MAX_REQUEST_BYTES,
                Some(GAME),
                "ok",
            ),
            (
                "another game",
                signed(&info(&"51".repeat(32), "")),
                MAX_REQUEST_BYTES,
                Some(GAME),
                "game key",
            ),
            (
                "no gameKey",
                signed(r#"{"gamePort":2302,"name":"Vector","players":3,"maxPlayers":60}"#),
                MAX_REQUEST_BYTES,
                Some(GAME),
                "info",
            ),
            (
                "no players",
                signed(&format!(
                    r#"{{"gameKey":"{game}","gamePort":2302,"name":"Vector","maxPlayers":60}}"#
                )),
                MAX_REQUEST_BYTES,
                Some(GAME),
                "info",
            ),
            (
                "repeated member gamePort",
                signed(&info(&game, r#","gamePort":2303"#)),
                MAX_REQUEST_BYTES,
                Some(GAME),
                "info",
            ),
            (
                "game port 0",
                signed(&format!(
                    r#"{{"gameKey":"{game}","gamePort":0,"name":"Vector","players":3,"maxPlayers":60}}"#
                )),
                MAX_REQUEST_BYTES,
                Some(GAME),
                "info",
            ),
            (
                "hidden character in the name",
                signed(&format!(
                    r#"{{"gameKey":"{game}","gamePort":2302,"name":"Vec{bidi}tor","players":3,"maxPlayers":60}}"#,
                    bidi = '\u{202e}'
                )),
                MAX_REQUEST_BYTES,
                Some(GAME),
                "name",
            ),
            (
                "another nonce",
                reply(&key(), &[8; 16], info(&game, "").as_bytes()),
                MAX_REQUEST_BYTES,
                Some(GAME),
                "nonce",
            ),
            (
                "info changed after signing",
                tampered,
                MAX_REQUEST_BYTES,
                Some(GAME),
                "signature",
            ),
            (
                "signature changed",
                bad_signature,
                MAX_REQUEST_BYTES,
                Some(GAME),
                "signature",
            ),
            (
                "longer than the request",
                ok.clone(),
                100,
                Some(GAME),
                "too long",
            ),
            (
                "another magic",
                other_magic,
                MAX_REQUEST_BYTES,
                Some(GAME),
                "magic",
            ),
            (
                "a byte after the signature",
                trailing,
                MAX_REQUEST_BYTES,
                Some(GAME),
                "length",
            ),
        ]
    }

    fn verdict(case: &serde_json::Value) -> Result<Beacon, Refusal> {
        let nonce: [u8; 16] = unhex(case["nonce"].as_str().unwrap()).try_into().unwrap();
        let game = case["game"].as_str().map(|g| GameKey::from_hex(g).unwrap());
        accept(
            &unhex(case["reply"].as_str().unwrap()),
            &nonce,
            case["requestLength"].as_u64().unwrap() as usize,
            game.as_ref(),
        )
    }

    /// `DODGED_WRITE_VECTORS=1` rewrites the file; every case of the file
    /// is then checked as another client would read it.
    #[test]
    fn shared_vectors() {
        let public = key().verifying_key().to_bytes();
        let entries: Vec<_> = cases()
            .into_iter()
            .map(|(name, reply, request_length, game, verdict)| {
                let mut entry = serde_json::json!({
                    "case": name,
                    "nonce": hex(&NONCE),
                    "requestLength": request_length,
                    "game": game.map(|g| g.to_hex()),
                    "reply": hex(&reply),
                    "verdict": verdict,
                });
                if verdict == "ok" {
                    let beacon = accept(&reply, &NONCE, request_length, game.as_ref()).unwrap();
                    entry["beacon"] = serde_json::json!({
                        "fingerprint": hex(&beacon.fingerprint),
                        "gameKey": beacon.game_key.to_hex(),
                        "gamePort": beacon.game_port,
                        "name": beacon.name,
                        "players": beacon.players,
                        "maxPlayers": beacon.max_players,
                    });
                }
                entry
            })
            .collect();
        let expected = serde_json::json!({
            "spec": "docs/open-protocol-v1.md §9",
            "request": hex(&request(&NONCE)),
            "key": {"seed": hex(&[7; 32]), "public": hex(&public), "fingerprint": hex(&fingerprint(&public))},
            "cases": entries,
        });
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../spec/vectors/servers/beacon.json"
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
        for case in actual["cases"].as_array().unwrap() {
            let got = verdict(case).map(|b| b.name);
            match case["verdict"].as_str().unwrap() {
                "ok" => assert_eq!(
                    got.ok().as_deref(),
                    case["beacon"]["name"].as_str(),
                    "{case}"
                ),
                refused => assert_eq!(got.unwrap_err().as_str(), refused, "{}", case["case"]),
            }
        }
    }

    #[test]
    fn requests_pad_to_the_datagram_and_name_their_nonce() {
        let request = request(&NONCE);
        assert_eq!(request.len(), MAX_REQUEST_BYTES);
        assert_eq!(request_nonce(&request), Some(NONCE));
        assert_eq!(
            request_nonce(&request[..22]),
            Some(NONCE),
            "padding is not read"
        );
        assert_eq!(request_nonce(&request[..21]), None);
        assert_eq!(request_nonce(&[request.clone(), vec![0]].concat()), None);
        assert_eq!(
            request_nonce(
                b"GPSRV2\x09\x09\x09\x09\x09\x09\x09\x09\x09\x09\x09\x09\x09\x09\x09\x09"
            ),
            None
        );
    }

    /// The hello of the vectors' key to nonce `0b…0b`
    /// (`spec/vectors/servers/server-hello.json`): accepted for its nonce
    /// and its fingerprint only.
    #[test]
    fn shared_server_hello() {
        let nonce = [0x0b; 32];
        let public = key().verifying_key().to_bytes();
        let ok = hello(&key(), &nonce);
        let other_key = hello(&SigningKey::from_bytes(&[8; 32]), &nonce);
        let mut tampered = ok;
        tampered[95] ^= 1;
        let cases = [
            ("ok", ok.to_vec(), nonce, true),
            ("another nonce", ok.to_vec(), [0x0c; 32], false),
            (
                "the key of another server",
                other_key.to_vec(),
                nonce,
                false,
            ),
            ("signature changed", tampered.to_vec(), nonce, false),
            (
                "a byte after the signature",
                [&ok[..], &[0]].concat(),
                nonce,
                false,
            ),
            ("cut short", ok[..95].to_vec(), nonce, false),
        ];
        let entries: Vec<_> = cases
            .iter()
            .map(|(name, hello, nonce, accepted)| {
                serde_json::json!({
                    "case": name,
                    "clientNonce": hex(nonce),
                    "serverHello": hex(hello),
                    "accepted": accepted,
                })
            })
            .collect();
        let expected = serde_json::json!({
            "spec": "docs/open-protocol-v1.md §9: server_hello = key: 32 ‖ Ed25519(key, \"dodged/server-hello/1\\0\" ‖ client_nonce: 32); accepted when the signature holds and SHA-256(\"dodged/server-key/2\\0\" ‖ key) is the fingerprint the client was given",
            "key": {"seed": hex(&[7; 32]), "public": hex(&public), "fingerprint": hex(&fingerprint(&public))},
            "cases": entries,
        });
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../spec/vectors/servers/server-hello.json"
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
        let given: [u8; 32] = unhex(actual["key"]["fingerprint"].as_str().unwrap())
            .try_into()
            .unwrap();
        for case in actual["cases"].as_array().unwrap() {
            let nonce: [u8; 32] = unhex(case["clientNonce"].as_str().unwrap())
                .try_into()
                .unwrap();
            let hello = unhex(case["serverHello"].as_str().unwrap());
            assert_eq!(
                accept_hello(&hello, &nonce, &given),
                case["accepted"].as_bool().unwrap(),
                "{}",
                case["case"]
            );
        }
    }

    /// Magic and labels are in `spec/registry.json`; the earlier beacons are
    /// retired.
    #[test]
    fn magic_labels_and_fields_are_registered() {
        let registry: serde_json::Value =
            serde_json::from_str(include_str!("../../../../spec/registry.json")).unwrap();
        assert!(registry["datagrams"]["magics"].get("DGSRV1").is_some());
        assert!(registry["retired"].get("GPSRV2").is_some());
        for label in [LABEL, KEY_LABEL, HELLO_LABEL] {
            let label = std::str::from_utf8(label).unwrap();
            assert!(registry["labels"].get(label).is_some(), "{label:?}");
        }
        assert_eq!(
            registry["beaconInfoRequired"],
            serde_json::json!(["gameKey", "gamePort", "name", "players", "maxPlayers"])
        );
    }
}
