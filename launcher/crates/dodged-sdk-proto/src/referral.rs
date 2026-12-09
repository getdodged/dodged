//! 5-digit VIP referral code directory — `dodged/referrals/1`.
//!
//! Maps a 5-digit code (`"00000"`..`"99999"`) to an inviter's chain-0 TON
//! wallet via a signed canonical CBOR record carrying the wallet's device
//! delegation (§8), stored and queried on DODGED public/open iroh nodes:
//!
//! ```text
//! referralRoot(code) = BLAKE3("dodged/referrals/1\0" ‖ code)
//! stream   = one request, then one response; each is len: u16 LE ‖ message
//! request  = Put { 1: 1, 2: signed }
//!          | Get { 1: 2, 2: code (5 ASCII digits) }
//! response = Stored  { 1: 1, 2: ok: bool }
//!          | Records { 1: 2, 2: [signed] (0–8) }
//! signed   = record ‖ sig: 64                                  (≤ 512 bytes)
//! record   = canonical CBOR { 1: code (5 ASCII digits),
//!                             2: signedAt (unix seconds),
//!                             3: delegation (bytes of §8),
//!                             4?: revoke (bool) }
//! sig      = Ed25519(device key of delegation, "dodged/referral/1\0" ‖ record)
//! ```

use std::collections::BTreeMap;

use ed25519_dalek::{Signer, SigningKey};

use crate::{
    cbor::{encode_map, get_b, get_t, get_u, Map, Value},
    ticket::{verify_strict, Delegation, TicketError, CLOCK_TOLERANCE_SECS, MAINNET, TESTNET},
};

/// ALPN of the referral code directory.
pub const ALPN: &[u8] = b"dodged/referrals/1";
/// Domain label of the record signature.
pub const LABEL: &[u8] = b"dodged/referral/1\0";
/// Domain label of the DHT / rendezvous topic `referral_root(code)`.
pub const ROOT_LABEL: &[u8] = b"dodged/referrals/1\0";
/// Length of a referral code in ASCII digits.
pub const CODE_LEN: usize = 5;
/// Maximum byte length of a signed record (`record || sig`).
pub const MAX_RECORD_BYTES: usize = 512;
/// Maximum records returned by one `Get` response.
pub const MAX_RECORDS: usize = 8;
/// Maximum request bytes (without u16 length prefix).
pub const MAX_REQUEST_BYTES: usize = MAX_RECORD_BYTES + 32;
/// Maximum response bytes (without u16 length prefix).
pub const MAX_RESPONSE_BYTES: usize = MAX_RECORDS * (MAX_RECORD_BYTES + 4) + 32;
/// A signed referral binding stays valid for 30 days without renewal.
pub const MAX_AGE_SECS: u64 = 30 * 86_400;
/// Stream reset codes (same convention as `peers/1` and `changes/1`).
pub const RESET_REQUEST: u32 = 1;
pub const RESET_BUSY: u32 = 2;

const SIGNATURE_BYTES: usize = 64;

/// Strictly 5 ASCII decimal digits (`00000`..`99999`).
pub fn is_valid_code(code: &str) -> bool {
    code.len() == CODE_LEN && code.bytes().all(|b| b.is_ascii_digit())
}

/// Normalizes user input (trim + strip optional `dodged://ref/` / `ref:` wrapper)
/// and returns the 5-digit code if valid.
pub fn normalize_code(input: &str) -> Option<String> {
    let mut s = input.trim();
    for prefix in ["dodged://ref/", "dodged:ref:", "ref:", "#"] {
        if let Some(rest) = s
            .get(..prefix.len())
            .filter(|head| head.eq_ignore_ascii_case(prefix))
            .map(|_| &s[prefix.len()..])
        {
            s = rest.trim().trim_end_matches('/');
            break;
        }
    }
    let digits: String = s.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    is_valid_code(&digits).then_some(digits)
}

/// Deterministic 32-byte DHT topic and open-node order key for a 5-digit `code`.
pub fn referral_root(code: &str) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(ROOT_LABEL);
    hash.update(code.as_bytes());
    *hash.finalize().as_bytes()
}

/// Signed binding (or revocation) of a 5-digit referral code to a TON wallet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReferralRecord {
    pub code: String,
    pub signed_at: u64,
    pub delegation: Delegation,
    pub revoke: bool,
}

impl ReferralRecord {
    /// Chain-0 account id (32 bytes) of the wallet that signed `delegation`.
    pub fn wallet(&self) -> Option<[u8; 32]> {
        self.delegation.wallet.address()
    }

    /// Canonical CBOR bytes signed by the device key.
    pub fn encode(&self) -> Vec<u8> {
        let mut map = Map::new();
        map.insert(1, Value::T(self.code.clone()));
        map.insert(2, Value::U(self.signed_at));
        map.insert(3, Value::B(self.delegation.to_bytes()));
        if self.revoke {
            map.insert(4, Value::Bool(true));
        }
        let mut out = Vec::new();
        encode_map(&map, &mut out);
        out
    }

    /// Produces `record || sig` signed by `device` (the key named in `delegation`).
    pub fn sign(&self, device: &SigningKey) -> Vec<u8> {
        let record = self.encode();
        let sig = device.sign(&signed_message(&record)).to_bytes();
        [record, sig.to_vec()].concat()
    }
}

pub fn signed_message(record: &[u8]) -> Vec<u8> {
    [LABEL, record].concat()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferralError {
    TooLong,
    Malformed,
    BadCode,
    Stale,
    Future,
    BadDelegation(TicketError),
    BadSignature,
}

/// Verifies `signed = record || sig` for `network` (`MAINNET` or `TESTNET`) at `now`.
pub fn accept(signed: &[u8], network: i32, now: u64) -> Result<ReferralRecord, ReferralError> {
    if signed.len() > MAX_RECORD_BYTES {
        return Err(ReferralError::TooLong);
    }
    if signed.len() <= SIGNATURE_BYTES {
        return Err(ReferralError::Malformed);
    }
    let split = signed.len() - SIGNATURE_BYTES;
    let (body, sig_bytes) = (&signed[..split], &signed[split..]);
    let Value::M(map) = Value::decode(body).ok_or(ReferralError::Malformed)? else {
        return Err(ReferralError::Malformed);
    };
    let code = get_t(&map, 1).ok_or(ReferralError::Malformed)?.to_owned();
    if !is_valid_code(&code) {
        return Err(ReferralError::BadCode);
    }
    let signed_at = get_u(&map, 2).ok_or(ReferralError::Malformed)?;
    let deleg_bytes = get_b(&map, 3).ok_or(ReferralError::Malformed)?;
    let revoke = match map.get(&4) {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(ReferralError::Malformed),
    };
    if signed_at > now.saturating_add(CLOCK_TOLERANCE_SECS) {
        return Err(ReferralError::Future);
    }
    if now.saturating_sub(signed_at) > MAX_AGE_SECS {
        return Err(ReferralError::Stale);
    }
    let delegation =
        Delegation::from_bytes(deleg_bytes, network).map_err(ReferralError::BadDelegation)?;
    delegation
        .verify(now)
        .map_err(ReferralError::BadDelegation)?;
    delegation
        .verify(signed_at)
        .map_err(ReferralError::BadDelegation)?;
    if delegation.wallet.address().is_none() {
        return Err(ReferralError::Malformed);
    }
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| ReferralError::Malformed)?;
    verify_strict(&delegation.device_key, &signed_message(body), &sig_arr)
        .map_err(|_| ReferralError::BadSignature)?;
    Ok(ReferralRecord {
        code,
        signed_at,
        delegation,
        revoke,
    })
}

/// Verifies `signed` against either `MAINNET` or `TESTNET` (used by neutral
/// iroh relay/open nodes that store signed records before main filters by build network).
pub fn accept_any_network(signed: &[u8], now: u64) -> Result<(i32, ReferralRecord), ReferralError> {
    match accept(signed, MAINNET, now) {
        Ok(rec) => Ok((MAINNET, rec)),
        Err(ReferralError::BadDelegation(TicketError::BadSignature)) => {
            accept(signed, TESTNET, now).map(|rec| (TESTNET, rec))
        }
        Err(err) => Err(err),
    }
}

/// Deterministic resolution of a 5-digit referral code across records returned
/// by iroh nodes:
/// 1. Only valid records matching `code` and `network` count.
/// 2. Per wallet, the latest `signed_at` wins (if `revoke == true`, that wallet
///    released the code).
/// 3. Among active wallets claiming `code`, the earliest `signed_at` wins
///    (tie-break: lexicographically smallest wallet hash) so all honest clients
///    resolve the same inviter.
pub fn resolve_winner(
    raw_records: &[Vec<u8>],
    code: &str,
    network: i32,
    now: u64,
) -> Option<[u8; 32]> {
    if !is_valid_code(code) {
        return None;
    }
    let mut latest_by_wallet: BTreeMap<[u8; 32], (u64, bool)> = BTreeMap::new();
    for raw in raw_records {
        let Ok(rec) = accept(raw, network, now) else {
            continue;
        };
        if rec.code != code {
            continue;
        }
        let Some(wallet) = rec.wallet() else {
            continue;
        };
        match latest_by_wallet.get(&wallet) {
            Some(&(prev_at, prev_revoke))
                if prev_at > rec.signed_at || (prev_at == rec.signed_at && prev_revoke) => {}
            _ => {
                latest_by_wallet.insert(wallet, (rec.signed_at, rec.revoke));
            }
        }
    }
    latest_by_wallet
        .into_iter()
        .filter(|(_, (_, revoked))| !revoked)
        .min_by_key(|(wallet, (signed_at, _))| (*signed_at, *wallet))
        .map(|(wallet, _)| wallet)
}

/// Wire requests on `dodged/referrals/1`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Put { signed: Vec<u8> },
    Get { code: String },
}

impl Request {
    pub fn encode(&self) -> Vec<u8> {
        let mut map = Map::new();
        match self {
            Self::Put { signed } => {
                map.insert(1, Value::U(1));
                map.insert(2, Value::B(signed.clone()));
            }
            Self::Get { code } => {
                map.insert(1, Value::U(2));
                map.insert(2, Value::T(code.clone()));
            }
        }
        let mut out = Vec::new();
        encode_map(&map, &mut out);
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_REQUEST_BYTES {
            return None;
        }
        let Value::M(map) = Value::decode(bytes)? else {
            return None;
        };
        match get_u(&map, 1)? {
            1 => {
                let signed = get_b(&map, 2)?;
                if signed.len() > MAX_RECORD_BYTES {
                    return None;
                }
                Some(Self::Put {
                    signed: signed.to_vec(),
                })
            }
            2 => {
                let code = get_t(&map, 2)?;
                if !is_valid_code(code) {
                    return None;
                }
                Some(Self::Get {
                    code: code.to_owned(),
                })
            }
            _ => None,
        }
    }
}

/// Wire responses on `dodged/referrals/1`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Response {
    Stored { ok: bool },
    Records { records: Vec<Vec<u8>> },
}

impl Response {
    pub fn encode(&self) -> Vec<u8> {
        let mut map = Map::new();
        match self {
            Self::Stored { ok } => {
                map.insert(1, Value::U(1));
                map.insert(2, Value::Bool(*ok));
            }
            Self::Records { records } => {
                map.insert(1, Value::U(2));
                map.insert(
                    2,
                    Value::A(
                        records
                            .iter()
                            .take(MAX_RECORDS)
                            .map(|r| Value::B(r.clone()))
                            .collect(),
                    ),
                );
            }
        }
        let mut out = Vec::new();
        encode_map(&map, &mut out);
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_RESPONSE_BYTES {
            return None;
        }
        let Value::M(map) = Value::decode(bytes)? else {
            return None;
        };
        match get_u(&map, 1)? {
            1 => match map.get(&2) {
                Some(Value::Bool(ok)) => Some(Self::Stored { ok: *ok }),
                _ => None,
            },
            2 => {
                let Some(Value::A(items)) = map.get(&2) else {
                    return None;
                };
                if items.len() > MAX_RECORDS {
                    return None;
                }
                let mut records = Vec::with_capacity(items.len());
                for item in items {
                    let Value::B(raw) = item else {
                        return None;
                    };
                    if raw.len() > MAX_RECORD_BYTES {
                        return None;
                    }
                    records.push(raw.clone());
                }
                Some(Self::Records { records })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ticket::{rights, WalletRef, WALLET_V5R1};

    fn signed_record(
        seed: u8,
        code: &str,
        signed_at: u64,
        revoke: bool,
    ) -> (Vec<u8>, [u8; 32]) {
        let wallet_key = SigningKey::from_bytes(&[seed; 32]);
        let device_key = SigningKey::from_bytes(&[seed.wrapping_add(100); 32]);
        let wallet = WalletRef {
            version: WALLET_V5R1,
            wallet_id: 2147483409,
            public_key: wallet_key.verifying_key().to_bytes(),
        };
        let mut delegation = Delegation {
            wallet,
            network: MAINNET,
            seq: 1,
            not_before: (signed_at - 60) as u32,
            expires: (signed_at + 86_400) as u32,
            device_key: device_key.verifying_key().to_bytes(),
            enc_key: [0u8; 32],
            rights: rights::GAME_LOGIN | rights::PROPOSE,
            revoked: Vec::new(),
            signed_at,
            signature: [0u8; 64],
        };
        delegation.sign(&wallet_key);
        let addr = delegation.wallet.address().unwrap();
        let rec = ReferralRecord {
            code: code.to_owned(),
            signed_at,
            delegation,
            revoke,
        };
        (rec.sign(&device_key), addr)
    }

    #[test]
    fn code_validation_and_normalization_require_five_digits() {
        assert!(is_valid_code("00000"));
        assert!(is_valid_code("48291"));
        assert!(!is_valid_code("4829"));
        assert!(!is_valid_code("482910"));
        assert!(!is_valid_code("4829a"));
        assert_eq!(normalize_code(" 48 291 ").as_deref(), Some("48291"));
        assert_eq!(normalize_code("dodged://ref/00742/").as_deref(), Some("00742"));
        assert_eq!(normalize_code("UQabc"), None);
    }

    #[test]
    fn accept_verifies_signature_delegation_and_deterministic_winner() {
        let now = 1_800_000_000;
        let (raw_a, wallet_a) = signed_record(1, "48291", now - 100, false);
        let (raw_b, wallet_b) = signed_record(2, "48291", now - 50, false);

        assert!(raw_a.len() <= MAX_RECORD_BYTES);
        let parsed = accept(&raw_a, MAINNET, now).unwrap();
        assert_eq!(parsed.wallet(), Some(wallet_a));
        assert_eq!(accept_any_network(&raw_a, now).unwrap().0, MAINNET);

        // Tampered byte fails signature check.
        let mut tampered = raw_a.clone();
        tampered[2] ^= 0xff;
        assert!(accept(&tampered, MAINNET, now).is_err());

        // First claimant (wallet_a, signed earlier) wins over wallet_b.
        assert_eq!(
            resolve_winner(&[raw_b.clone(), raw_a.clone()], "48291", MAINNET, now),
            Some(wallet_a)
        );

        // Once wallet_a revokes "48291", wallet_b becomes the owner.
        let (revoke_a, _) = signed_record(1, "48291", now - 10, true);
        assert_eq!(
            resolve_winner(&[raw_a, revoke_a, raw_b], "48291", MAINNET, now),
            Some(wallet_b)
        );
    }

    #[test]
    fn wire_request_and_response_roundtrip() {
        let now = 1_800_000_000;
        let (raw, _) = signed_record(3, "99123", now, false);
        let put = Request::Put {
            signed: raw.clone(),
        };
        assert_eq!(Request::decode(&put.encode()), Some(put));
        let get = Request::Get {
            code: "99123".to_owned(),
        };
        assert_eq!(Request::decode(&get.encode()), Some(get));
        let stored = Response::Stored { ok: true };
        assert_eq!(Response::decode(&stored.encode()), Some(stored));
        let found = Response::Records { records: vec![raw] };
        assert_eq!(Response::decode(&found.encode()), Some(found));
    }
}
