//! Identifiers of the open protocol v1 (§2): the network, the player id,
//! the GameKey, the link to a game and the address of a game.
//! Vectors of the address: `store/spec/vectors/identity/game-address.json`.

/// `network: int32` of the family (§2).
pub const MAINNET: i32 = -239;
pub const TESTNET: i32 = -3;

/// What every player id starts with.
pub const PLAYER_ID_PREFIX: &str = "dg_";

/// Player id (`playerId`), one for every game and server: `dg_` + the first
/// 29 hex digits (116 bits) of SHA-256(`dodged/v1/account-id\0` ‖ wallet key).
pub fn player_id(wallet_key: &[u8; 32]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::new()
        .chain_update(b"dodged/v1/account-id\0")
        .chain_update(wallet_key)
        .finalize();
    let hex: String = digest[..15].iter().map(|b| format!("{b:02x}")).collect();
    format!("{PLAYER_ID_PREFIX}{}", &hex[..29])
}

/// The key of a game everywhere (§2): the 32 bytes of its GameSale address
/// in chain 0, that is the hash of its StateInit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GameKey(pub [u8; 32]);

impl GameKey {
    /// 64 lowercase hex digits.
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// 64 hex digits of either case.
    pub fn from_hex(hex: &str) -> Option<Self> {
        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut key = [0; 32];
        for (byte, pair) in key.iter_mut().zip(hex.as_bytes().chunks(2)) {
            *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
        }
        Some(Self(key))
    }
}

impl std::fmt::Display for GameKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// In JSON (the library journal, launcher commands) a GameKey is its 64 hex
/// digits, also as a map key.
impl serde::Serialize for GameKey {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> serde::Deserialize<'de> for GameKey {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let hex = <std::borrow::Cow<str>>::deserialize(d)?;
        Self::from_hex(&hex).ok_or_else(|| serde::de::Error::custom("a GameKey is 64 hex digits"))
    }
}

/// `dodged://<network>/<GameKey hex>` (§2).
pub fn link(network: i32, game: &GameKey) -> String {
    format!("dodged://{network}/{}", game.to_hex())
}

/// The network and the game of a link.
pub fn parse_link(link: &str) -> Option<(i32, GameKey)> {
    let (network, game) = link.strip_prefix("dodged://")?.split_once('/')?;
    Some((network.parse().ok()?, GameKey::from_hex(game)?))
}

/// Why a text is not the address of a game of this network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotAddress {
    /// A link or a friendly TON address of the other network.
    OtherNetwork,
    /// A TON address outside chain 0: no record lives there.
    OtherChain,
    /// None of the three forms.
    Unknown,
}

/// The game a text names, the one reader of every field and link: the
/// address of a game is its link `dodged://<network>/<GameKey>` of
/// `network`, its GameKey of 64 hex digits, or the TON address of its
/// GameSale — raw `0:<64 hex>` or friendly with any flags. A raw address
/// names no network; a friendly one names it by its testnet flag.
pub fn parse_address(text: &str, network: i32) -> Result<GameKey, NotAddress> {
    let text = text.trim();
    if let Some((named, game)) = parse_link(text) {
        return if named == network {
            Ok(game)
        } else {
            Err(NotAddress::OtherNetwork)
        };
    }
    if let Some(game) = GameKey::from_hex(text) {
        return Ok(game);
    }
    let (testnet, chain, game) = match text.split_once(':') {
        Some((chain, hex)) => (
            None,
            chain.parse::<i32>().map_err(|_| NotAddress::Unknown)?,
            GameKey::from_hex(hex).ok_or(NotAddress::Unknown)?,
        ),
        None => {
            let (testnet, chain, game) = friendly(text).ok_or(NotAddress::Unknown)?;
            (Some(testnet), chain, game)
        }
    };
    if chain != 0 {
        return Err(NotAddress::OtherChain);
    }
    if testnet.is_some_and(|testnet| testnet != (network == TESTNET)) {
        return Err(NotAddress::OtherNetwork);
    }
    Ok(game)
}

/// A friendly TON address: 48 base64 characters of either alphabet for 36
/// bytes — the tag (`0x11` bounceable or `0x51` not, `+0x80` in testnet),
/// the chain, the 32 bytes of the account and CRC16-XMODEM of those 34.
/// Gives the testnet flag, the chain and the account.
fn friendly(text: &str) -> Option<(bool, i32, GameKey)> {
    if text.len() != 48 {
        return None;
    }
    let mut bytes = [0u8; 36];
    for (out, four) in bytes.chunks_mut(3).zip(text.as_bytes().chunks(4)) {
        let mut bits = 0u32;
        for &c in four {
            let six = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' | b'-' => 62,
                b'/' | b'_' => 63,
                _ => return None,
            };
            bits = bits << 6 | u32::from(six);
        }
        out.copy_from_slice(&bits.to_be_bytes()[1..]);
    }
    let crc = bytes[..34].iter().fold(0u16, |crc, &byte| {
        (0..8).fold(crc ^ u16::from(byte) << 8, |crc, _| {
            crc << 1 ^ if crc & 0x8000 != 0 { 0x1021 } else { 0 }
        })
    });
    if crc.to_be_bytes() != bytes[34..] || !matches!(bytes[0] & 0x7f, 0x11 | 0x51) {
        return None;
    }
    let game = GameKey(bytes[2..34].try_into().ok()?);
    Some((bytes[0] & 0x80 != 0, i32::from(bytes[1] as i8), game))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `spec/vectors/identity/game-address.json`, written by Python
    /// (`base64`, `binascii.crc_hqx`): what each text names for a reader of
    /// each network, or why it names nothing.
    #[test]
    fn shared_vectors_of_the_address() {
        let file = include_str!("../../../../spec/vectors/identity/game-address.json");
        let vectors: serde_json::Value = serde_json::from_str(file).unwrap();
        let cases = vectors["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 35);
        for case in cases {
            let text = case["text"].as_str().unwrap();
            let network = case["network"].as_i64().unwrap() as i32;
            let expected = match case["refusal"].as_str() {
                None => Ok(GameKey::from_hex(case["game"].as_str().unwrap()).unwrap()),
                Some("otherNetwork") => Err(NotAddress::OtherNetwork),
                Some("otherChain") => Err(NotAddress::OtherChain),
                Some("unknown") => Err(NotAddress::Unknown),
                Some(other) => panic!("{other}"),
            };
            assert_eq!(parse_address(text, network), expected, "{network} {text}");
        }
    }

    /// Every form of one address names the same game; what `link` writes is
    /// read back.
    #[test]
    fn the_three_forms_name_one_game() {
        let game = GameKey([0xa7; 32]);
        for network in [MAINNET, TESTNET] {
            assert_eq!(parse_address(&link(network, &game), network), Ok(game));
            assert_eq!(parse_address(&game.to_hex(), network), Ok(game));
            assert_eq!(parse_address(&format!("0:{game}"), network), Ok(game));
        }
        assert_eq!(
            parse_address(&link(MAINNET, &game), TESTNET),
            Err(NotAddress::OtherNetwork)
        );
    }

    /// `spec/vectors/identity/player-id.json`, written by Python
    /// (`hashlib.sha256`): the wallet key of seed `01…01` and two more.
    #[test]
    fn player_id_vector() {
        let wallet = ed25519_dalek::SigningKey::from_bytes(&[1; 32])
            .verifying_key()
            .to_bytes();
        assert_eq!(player_id(&wallet), "dg_694880ace767be8f127c9fd330373");
        let file = include_str!("../../../../spec/vectors/identity/player-id.json");
        let vectors: serde_json::Value = serde_json::from_str(file).unwrap();
        let cases = vectors["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 3);
        assert_eq!(cases[0]["walletKey"], GameKey(wallet).to_hex());
        for case in cases {
            let key = GameKey::from_hex(case["walletKey"].as_str().unwrap()).unwrap();
            assert_eq!(player_id(&key.0), case["playerId"].as_str().unwrap());
        }
    }

    #[test]
    fn game_key_and_link_round_trip() {
        let mut bytes = [0; 32];
        bytes
            .iter_mut()
            .enumerate()
            .for_each(|(i, b)| *b = i as u8 * 8);
        let game = GameKey(bytes);
        let text = link(MAINNET, &game);
        assert_eq!(
            text,
            "dodged://-239/0008101820283038404850586068707880889098a0a8b0b8c0c8d0d8e0e8f0f8"
        );
        assert_eq!(parse_link(&text), Some((MAINNET, game)));
        assert_eq!(GameKey::from_hex(&game.to_hex().to_uppercase()), Some(game));
        // JSON: 64 hex digits, also as a map key.
        let map = std::collections::BTreeMap::from([(game, 1)]);
        let json = serde_json::to_string(&map).unwrap();
        assert_eq!(json, format!("{{\"{game}\":1}}"));
        assert_eq!(
            serde_json::from_str::<std::collections::BTreeMap<GameKey, i32>>(&json).unwrap(),
            map
        );
        assert!(serde_json::from_str::<GameKey>("\"5\"").is_err());
        assert!(serde_json::from_str::<GameKey>("5").is_err());
        for bad in [
            "dodged://-3/".to_owned() + &"0".repeat(63),
            "dodged://-3/".to_owned() + &"+".repeat(64),
            "dodged://x/".to_owned() + &game.to_hex(),
            "https://-3/".to_owned() + &game.to_hex(),
            "dodged://-3".to_owned(),
        ] {
            assert_eq!(parse_link(&bad), None, "{bad}");
        }
    }
}
