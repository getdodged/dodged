use crate::{MnemonicScheme, SecretString, WalletVersion};
use anyhow::{bail, ensure, Context, Result};
use bip39::{Language, Mnemonic};
use ed25519_dalek::SigningKey;
use hmac::{Hmac, Mac};
use pbkdf2::pbkdf2_hmac;
use sha2::Sha512;
use tonlib_core::wallet::versioned::{
    DEFAULT_WALLET_ID, DEFAULT_WALLET_ID_V5R1, DEFAULT_WALLET_ID_V5R1_TESTNET,
};
use tonlib_core::wallet::{
    mnemonic::KeyPair, ton_wallet::TonWallet, wallet_version::WalletVersion as TonVersion,
};
use zeroize::{Zeroize, Zeroizing};

pub(crate) const DERIVATION_PATH: &str = "m/44'/607'/0'";

pub(crate) fn normalize(input: &str) -> Result<SecretString> {
    ensure!(
        input.len() <= 1024 && input.is_ascii(),
        "Use an English 12- or 24-word recovery phrase"
    );
    let mut normalized = Zeroizing::new(String::with_capacity(input.len()));
    for word in input.split_whitespace() {
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        normalized.extend(word.chars().map(|c| c.to_ascii_lowercase()));
    }
    let count = normalized.split(' ').count();
    ensure!(
        count == 12 || count == 24,
        "Recovery phrase must contain 12 or 24 words"
    );
    ensure!(
        normalized
            .split(' ')
            .all(|word| Language::English.word_list().binary_search(&word).is_ok()),
        "Recovery phrase contains an unknown English word"
    );
    Ok(SecretString(normalized))
}

pub(crate) fn generate() -> Result<SecretString> {
    let mut entropy = Zeroizing::new([0u8; 16]);
    getrandom::getrandom(entropy.as_mut()).context("Secure OS random source is unavailable")?;
    let words = Mnemonic::from_entropy_in(Language::English, entropy.as_ref())
        .map_err(|_| anyhow::anyhow!("Cannot generate recovery phrase"))?;
    // bip39's zeroize feature clears the mnemonic's internal word indices on drop.
    Ok(SecretString::new(words.to_string()))
}

fn ton_entropy(phrase: &str) -> Zeroizing<[u8; 64]> {
    // TON uses the joined words as HMAC key and the TON mnemonic password as data.
    // This preview supports the standard empty TON mnemonic password only.
    let mac = Hmac::<Sha512>::new_from_slice(phrase.as_bytes())
        .expect("HMAC accepts arbitrary key length");
    let mut digest = mac.finalize().into_bytes();
    let mut output = Zeroizing::new([0u8; 64]);
    output.copy_from_slice(&digest);
    digest.as_mut_slice().zeroize();
    output
}

fn valid_ton(phrase: &str) -> bool {
    if phrase.split(' ').count() != 24 {
        return false;
    }
    let entropy = ton_entropy(phrase);
    let mut version = Zeroizing::new([0u8; 64]);
    pbkdf2_hmac::<Sha512>(
        entropy.as_ref(),
        b"TON seed version",
        100_000 / 256,
        version.as_mut(),
    );
    version[0] == 0
}

pub(crate) fn select_scheme(
    phrase: &str,
    requested: Option<MnemonicScheme>,
) -> Result<MnemonicScheme> {
    let bip = Mnemonic::parse_in_normalized(Language::English, phrase).is_ok();
    let ton = valid_ton(phrase);
    match requested {
        Some(MnemonicScheme::Bip39) if bip => Ok(MnemonicScheme::Bip39),
        Some(MnemonicScheme::Ton) if ton => Ok(MnemonicScheme::Ton),
        Some(_) => bail!("Recovery phrase does not match the selected mnemonic format; TON mnemonic passwords are not supported"),
        None => match (bip, ton) {
            (true, false) => Ok(MnemonicScheme::Bip39),
            (false, true) => Ok(MnemonicScheme::Ton),
            (true, true) => bail!("This phrase matches both BIP39 and TON formats. Select its original format explicitly"),
            _ => bail!("Recovery phrase checksum or TON seed version is invalid; mnemonic passphrases are not supported"),
        },
    }
}

// The 32-byte Ed25519 private key for the phrase. Single source of derivation so
// address (public_key) and signing (key_pair) can never diverge per scheme.
fn private_key(phrase: &str, scheme: MnemonicScheme) -> Result<Zeroizing<[u8; 32]>> {
    Ok(match scheme {
        MnemonicScheme::Ton => {
            ensure!(valid_ton(phrase), "Invalid TON recovery phrase");
            let entropy = ton_entropy(phrase);
            let mut derived = Zeroizing::new([0u8; 64]);
            pbkdf2_hmac::<Sha512>(
                entropy.as_ref(),
                b"TON default seed",
                100_000,
                derived.as_mut(),
            );
            let mut private = Zeroizing::new([0u8; 32]);
            private.copy_from_slice(&derived[..32]);
            private
        }
        MnemonicScheme::Bip39 => {
            let words = Mnemonic::parse_in_normalized(Language::English, phrase)
                .map_err(|_| anyhow::anyhow!("Invalid BIP39 recovery phrase"))?;
            // Empty BIP39 passphrase.
            let seed = Zeroizing::new(words.to_seed_normalized(""));
            slip10_ton_key(seed.as_ref())
        }
    })
}

pub(crate) fn signing_key(phrase: &str, scheme: MnemonicScheme) -> Result<SigningKey> {
    let private = private_key(phrase, scheme)?;
    Ok(SigningKey::from_bytes(&private))
}

pub(crate) fn public_key(phrase: &str, scheme: MnemonicScheme) -> Result<[u8; 32]> {
    Ok(signing_key(phrase, scheme)?.verifying_key().to_bytes())
}

/// Full signing key pair for transaction signing. Derived identically to
/// `public_key`, so the signer always matches the wallet's address. The secret
/// is the 64-byte Ed25519 form (seed ‖ public) that tonlib-core/NaCl expects.
pub(crate) fn key_pair(phrase: &str, scheme: MnemonicScheme) -> Result<KeyPair> {
    let private = private_key(phrase, scheme)?;
    let signing_key = SigningKey::from_bytes(&private);
    Ok(KeyPair {
        public_key: signing_key.verifying_key().to_bytes().to_vec(),
        secret_key: signing_key.to_keypair_bytes().to_vec(),
    })
}

fn domain_key(domain: &[u8], phrase: &str, scheme: MnemonicScheme) -> Result<SigningKey> {
    let private = private_key(phrase, scheme)?;
    let node = hmac512(domain, private.as_ref());
    let mut seed = Zeroizing::new([0u8; 32]);
    seed.copy_from_slice(&node[..32]);
    Ok(SigningKey::from_bytes(&seed))
}

/// The key of the DHT nodes of the wallet's places on the Board
/// (`Propose.nodeKey`, `SetNodes`), derived in its own domain so the phrase
/// restores it on any computer and it signs nothing the wallet key signs.
pub(crate) fn nodes_key(phrase: &str, scheme: MnemonicScheme) -> Result<SigningKey> {
    domain_key(b"DODGED.nodes.v1", phrase, scheme)
}

/// The key that signs background `UpdatePlan` external messages for this
/// wallet's `VipPass` (`BuyVip.vipKey`, §3.13), derived in its own domain so
/// switching PCs or reinstalling keeps the same key and it signs nothing the
/// wallet or Board node key signs.
pub(crate) fn vip_key(phrase: &str, scheme: MnemonicScheme) -> Result<SigningKey> {
    domain_key(b"DODGED.vip.v1", phrase, scheme)
}

fn hmac512(key: &[u8], data: &[u8]) -> Zeroizing<[u8; 64]> {
    let mut mac = Hmac::<Sha512>::new_from_slice(key).expect("HMAC accepts arbitrary key length");
    mac.update(data);
    let mut digest = mac.finalize().into_bytes();
    let mut output = Zeroizing::new([0u8; 64]);
    output.copy_from_slice(&digest);
    digest.as_mut_slice().zeroize();
    output
}

// SLIP-0010 Ed25519 hardened private derivation, fixed TON path only.
fn slip10_ton_key(seed: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut node = hmac512(b"ed25519 seed", seed);
    for index in [44u32, 607u32, 0u32] {
        let mut input = Zeroizing::new([0u8; 37]);
        input[1..33].copy_from_slice(&node[..32]);
        input[33..].copy_from_slice(&(index | 0x8000_0000).to_be_bytes());
        node = hmac512(&node[32..], input.as_ref());
    }
    let mut private = Zeroizing::new([0u8; 32]);
    private.copy_from_slice(&node[..32]);
    private
}

/// `wallet_id` of a new standard wallet: V4R2 has one for every network; V5R1
/// includes the network id, so testnet differs from mainnet.
pub(crate) fn wallet_id(version: WalletVersion, testnet: bool) -> i32 {
    match (version, testnet) {
        (WalletVersion::V4R2, _) => DEFAULT_WALLET_ID,
        (WalletVersion::V5R1, false) => DEFAULT_WALLET_ID_V5R1,
        (WalletVersion::V5R1, true) => DEFAULT_WALLET_ID_V5R1_TESTNET,
    }
}

/// User-friendly (network flags) and raw address of the standard wallet in
/// the network (`testnet`).
pub(crate) fn addresses(
    public_key: &[u8; 32],
    version: WalletVersion,
    testnet: bool,
) -> Result<(String, String)> {
    // tonlib-core only receives PUBLIC data. Its mnemonic/private-key helpers are unused.
    let key_pair = KeyPair {
        public_key: public_key.to_vec(),
        secret_key: Vec::new(),
    };
    let wallet = TonWallet::new_with_params(
        ton_version(version),
        key_pair,
        0,
        wallet_id(version, testnet),
    )
    .context("Cannot derive the standard TON wallet address")?;
    Ok((
        wallet.address.to_base64_url_flags(true, testnet),
        wallet.address.to_hex(),
    ))
}

pub(crate) fn ton_version(version: WalletVersion) -> TonVersion {
    match version {
        WalletVersion::V4R2 => TonVersion::V4R2,
        WalletVersion::V5R1 => TonVersion::V5R1,
    }
}
