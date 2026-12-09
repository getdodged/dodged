//! The launcher device key (docs/identity-and-signatures.md §2.3): ed25519,
//! kept under Windows DPAPI (current user) in `wallet/device-key.json` next to
//! the vault. It signs the login tickets under the wallet's `Delegation`. The
//! seed never leaves this module.
use crate::{device, storage};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use std::path::Path;
use zeroize::Zeroizing;

const FILE: &str = "device-key.json";
const PROTECTION: &str = "windows-dpapi-current-user";
const DOMAIN: &[u8] = b"DODGED.device-key.dpapi.current-user.v1";

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Stored {
    format_version: u8,
    protection: String,
    /// Raw address of the account the key belongs to.
    account: String,
    public_key: String,
    blob: String,
}

fn open(stored: &Stored) -> Result<SigningKey> {
    ensure!(
        stored.format_version == 1 && stored.protection == PROTECTION,
        "Unsupported device key format"
    );
    let seed = device::dpapi(&STANDARD.decode(&stored.blob)?, false, DOMAIN)?;
    let seed: &[u8; 32] = seed[..].try_into().context("Damaged device key")?;
    let key = SigningKey::from_bytes(seed);
    ensure!(
        hex::encode(key.verifying_key().as_bytes()) == stored.public_key,
        "Damaged device key"
    );
    Ok(key)
}

/// The stored device key of `account`; none when it is missing, damaged or
/// another account's. Call under the wallet lock.
pub(crate) fn load(directory: &Path, account: &str) -> Result<Option<SigningKey>> {
    let Some(bytes) = storage::read_file(directory, FILE)? else {
        return Ok(None);
    };
    Ok(serde_json::from_slice::<Stored>(&bytes)
        .ok()
        .filter(|stored| stored.account == account)
        .and_then(|stored| open(&stored).ok()))
}

/// The device key of `account`; a missing, damaged or another account's key
/// is replaced by a new one (the next delegation names it). Call under the
/// wallet lock.
pub(crate) fn load_or_create(directory: &Path, account: &str) -> Result<SigningKey> {
    if let Some(key) = load(directory, account)? {
        return Ok(key);
    }
    let mut seed = Zeroizing::new([0u8; 32]);
    getrandom::getrandom(&mut *seed).context("Secure OS random source is unavailable")?;
    let key = SigningKey::from_bytes(&seed);
    let stored = Stored {
        format_version: 1,
        protection: PROTECTION.into(),
        account: account.into(),
        public_key: hex::encode(key.verifying_key().as_bytes()),
        blob: STANDARD.encode(device::dpapi(&seed[..], true, DOMAIN)?.as_slice()),
    };
    storage::write_file(directory, FILE, &stored)?;
    Ok(key)
}
