//! Windows-current-user DPAPI vault. No plaintext account metadata is stored outside the blob.
use crate::{
    mnemonic, storage, unix_now, MnemonicScheme, PublicWalletStatus, SecretString, WalletVersion,
};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

const PROTECTION: &str = "windows-dpapi-current-user";
const DOMAIN: &[u8] = b"DODGED.wallet.dpapi.current-user.v2";
const MAGIC: &[u8] = b"GPWV2\0";
const MAX_PAYLOAD: usize = 4096;
const MAX_BLOB: usize = 12_000;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Envelope {
    format_version: u8,
    protection: String,
    blob: String,
}

/// Borrowed strings avoid a second unprotected serde allocation containing the phrase.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Payload<'a> {
    schema_version: u8,
    vault_id: &'a str,
    network: &'a str,
    wallet_version: WalletVersion,
    mnemonic_scheme: MnemonicScheme,
    word_count: u8,
    derivation_path: Option<&'a str>,
    public_key: &'a str,
    address: &'a str,
    raw_address: &'a str,
    created_at_unix: u64,
    backup_confirmed: bool,
    phrase: &'a str,
}

pub(crate) struct Wallet {
    pub vault_id: String,
    pub wallet_version: WalletVersion,
    pub mnemonic_scheme: MnemonicScheme,
    pub word_count: u8,
    pub public_key: String,
    pub address: String,
    pub raw_address: String,
    pub created_at_unix: u64,
    pub backup_confirmed: bool,
    pub phrase: SecretString,
}

impl Wallet {
    pub fn new(
        phrase: SecretString,
        version: WalletVersion,
        scheme: MnemonicScheme,
        backup_confirmed: bool,
    ) -> Result<Self> {
        let public_key = mnemonic::public_key(phrase.expose(), scheme)?;
        let (address, raw_address) = mnemonic::addresses(&public_key, version, false)?;
        let mut id = [0u8; 16];
        getrandom::getrandom(&mut id).context("Secure OS random source is unavailable")?;
        Ok(Self {
            vault_id: hex::encode(id),
            wallet_version: version,
            mnemonic_scheme: scheme,
            word_count: phrase.expose().split(' ').count() as u8,
            public_key: hex::encode(public_key),
            address,
            raw_address,
            created_at_unix: unix_now()?,
            backup_confirmed,
            phrase,
        })
    }

    pub fn status(&self) -> PublicWalletStatus {
        PublicWalletStatus {
            exists: true,
            authenticated: true,
            version: Some(self.wallet_version),
            address: Some(self.address.clone()),
            raw_address: Some(self.raw_address.clone()),
            backup_confirmed: self.backup_confirmed,
            mnemonic_scheme: Some(self.mnemonic_scheme),
            word_count: Some(self.word_count),
            derivation_path: self.derivation_path(),
        }
    }

    fn derivation_path(&self) -> Option<&'static str> {
        if self.mnemonic_scheme == MnemonicScheme::Bip39 {
            Some(mnemonic::DERIVATION_PATH)
        } else {
            None
        }
    }

    pub fn seal(&self) -> Result<Envelope> {
        ensure!(
            self.phrase.expose().len() <= 1024
                && self.vault_id.len() == 32
                && self.public_key.len() == 64
                && self.address.len() == 48
                && self.raw_address.len() == 66,
            "Wallet payload exceeds its bounded schema"
        );
        let payload = Payload {
            schema_version: 1,
            vault_id: &self.vault_id,
            network: "mainnet",
            wallet_version: self.wallet_version,
            mnemonic_scheme: self.mnemonic_scheme,
            word_count: self.word_count,
            derivation_path: self.derivation_path(),
            public_key: &self.public_key,
            address: &self.address,
            raw_address: &self.raw_address,
            created_at_unix: self.created_at_unix,
            backup_confirmed: self.backup_confirmed,
            phrase: self.phrase.expose(),
        };
        let mut json = Zeroizing::new(Vec::with_capacity(MAX_PAYLOAD));
        serde_json::to_writer(&mut *json, &payload)
            .map_err(|_| anyhow::anyhow!("Cannot encode protected wallet"))?;
        ensure!(
            json.len() <= MAX_PAYLOAD,
            "Wallet payload exceeds size limit"
        );
        let mut inner = Zeroizing::new(Vec::with_capacity(MAGIC.len() + 4 + json.len() + 32));
        inner.extend_from_slice(MAGIC);
        inner.extend_from_slice(&(json.len() as u32).to_le_bytes());
        inner.extend_from_slice(&json);
        let mut checksum = Sha256::digest(&inner);
        inner.extend_from_slice(&checksum);
        checksum.as_mut_slice().zeroize();
        let encrypted = dpapi(&inner, true, DOMAIN)?;
        let blob = STANDARD.encode(encrypted.as_slice());
        ensure!(
            blob.len() <= MAX_BLOB,
            "Protected wallet exceeds size limit"
        );
        Ok(Envelope {
            format_version: 2,
            protection: PROTECTION.into(),
            blob,
        })
    }
}

impl Envelope {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.format_version == 2
                && self.protection == PROTECTION
                && (16..=MAX_BLOB).contains(&self.blob.len()),
            "Unsupported or damaged device wallet wrapper"
        );
        Ok(())
    }

    pub fn open(&self) -> Result<Wallet> {
        self.validate()?;
        let encrypted = STANDARD
            .decode(&self.blob)
            .map_err(|_| anyhow::anyhow!("Invalid protected wallet encoding"))?;
        let inner = dpapi(&encrypted, false, DOMAIN)?;
        let header_len = MAGIC.len() + 4;
        ensure!(
            inner.len() >= header_len + 32 && inner.starts_with(MAGIC),
            "Device wallet integrity check failed"
        );
        let length = u32::from_le_bytes(
            inner[MAGIC.len()..header_len]
                .try_into()
                .expect("fixed-length slice"),
        ) as usize;
        ensure!(
            length <= MAX_PAYLOAD && inner.len() == header_len + length + 32,
            "Invalid protected wallet length"
        );
        let data_end = header_len + length;
        let actual: Zeroizing<[u8; 32]> = Zeroizing::new(Sha256::digest(&inner[..data_end]).into());
        ensure!(
            bool::from(actual.as_ref().ct_eq(&inner[data_end..])),
            "Device wallet integrity check failed"
        );
        let payload: Payload<'_> = serde_json::from_slice(&inner[header_len..data_end])
            .map_err(|_| anyhow::anyhow!("Invalid protected wallet payload"))?;
        ensure!(
            payload.schema_version == 1
                && payload.network == "mainnet"
                && payload.vault_id.len() == 32
                && payload.vault_id.bytes().all(|b| b.is_ascii_hexdigit()),
            "Unsupported protected wallet identity"
        );
        let phrase = mnemonic::normalize(payload.phrase)?;
        ensure!(
            phrase.expose() == payload.phrase
                && phrase.expose().split(' ').count() == payload.word_count as usize,
            "Invalid protected recovery phrase"
        );
        mnemonic::select_scheme(phrase.expose(), Some(payload.mnemonic_scheme))?;
        let public_key = mnemonic::public_key(phrase.expose(), payload.mnemonic_scheme)?;
        ensure!(
            payload.public_key == hex::encode(public_key),
            "Protected wallet public key does not match its recovery phrase"
        );
        let (address, raw_address) =
            mnemonic::addresses(&public_key, payload.wallet_version, false)?;
        ensure!(
            address == payload.address && raw_address == payload.raw_address,
            "Protected wallet address does not match its identity"
        );
        let expected_path = if payload.mnemonic_scheme == MnemonicScheme::Bip39 {
            Some(mnemonic::DERIVATION_PATH)
        } else {
            None
        };
        ensure!(
            payload.derivation_path == expected_path,
            "Unsupported protected wallet derivation path"
        );
        Ok(Wallet {
            vault_id: payload.vault_id.into(),
            wallet_version: payload.wallet_version,
            mnemonic_scheme: payload.mnemonic_scheme,
            word_count: payload.word_count,
            public_key: payload.public_key.into(),
            address,
            raw_address,
            created_at_unix: payload.created_at_unix,
            backup_confirmed: payload.backup_confirmed,
            phrase,
        })
    }
}

pub(crate) fn decode_envelope(bytes: &[u8]) -> Result<Envelope> {
    let envelope: Envelope = serde_json::from_slice(bytes).map_err(|_| {
        anyhow::anyhow!("Unknown or damaged wallet format; the existing file was not modified")
    })?;
    envelope.validate()?;
    Ok(envelope)
}

pub(crate) fn read_optional(directory: &Path) -> Result<Option<Envelope>> {
    let Some(bytes) = storage::read_optional(directory)? else {
        return Ok(None);
    };
    Ok(Some(decode_envelope(&bytes)?))
}

pub(crate) fn read_device(directory: &Path) -> Result<Wallet> {
    read_optional(directory)?
        .context("Create or import a wallet first")?
        .open()
}

#[cfg(windows)]
pub(crate) fn dpapi(input: &[u8], protect: bool, domain: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    use std::ptr;
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };

    struct LocalBlob(CRYPT_INTEGER_BLOB);
    impl Drop for LocalBlob {
        fn drop(&mut self) {
            if !self.0.pbData.is_null() {
                unsafe {
                    // Clear OS-owned plaintext before releasing it, including on any later error.
                    if self.0.cbData > 0 {
                        std::slice::from_raw_parts_mut(self.0.pbData, self.0.cbData as usize)
                            .zeroize();
                    }
                    LocalFree(self.0.pbData.cast());
                }
            }
        }
    }
    ensure!(
        !input.is_empty() && input.len() <= MAX_BLOB,
        "DPAPI input exceeds size limit"
    );
    let source = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_ptr() as *mut u8,
    };
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: domain.len() as u32,
        pbData: domain.as_ptr() as *mut u8,
    };
    let mut output = LocalBlob(CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    });
    let success = unsafe {
        if protect {
            CryptProtectData(
                &source,
                ptr::null(),
                &entropy,
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output.0,
            )
        } else {
            CryptUnprotectData(
                &source,
                ptr::null_mut(),
                &entropy,
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output.0,
            )
        }
    };
    ensure!(
        success != 0,
        "Windows could not protect or open the wallet for this user profile"
    );
    ensure!(
        !output.0.pbData.is_null() && output.0.cbData > 0 && output.0.cbData as usize <= MAX_BLOB,
        "Invalid DPAPI output size"
    );
    let result = unsafe { std::slice::from_raw_parts(output.0.pbData, output.0.cbData as usize) };
    Ok(Zeroizing::new(result.to_vec()))
}

#[cfg(not(windows))]
pub(crate) fn dpapi(_input: &[u8], _protect: bool, _domain: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    anyhow::bail!("Device wallet protection is supported on Windows only")
}
