//! DODGED wallet: the account vault, TON transfers of typed
//! messages, the launcher device key and the node keys of the phrase. Keys never leave this crate, and
//! it has no network code: the launcher sends what it signs.
mod device;
mod device_key;
mod mnemonic;
mod storage;

use anyhow::{ensure, Context, Result};
use dodged_sdk_proto::{ids::player_id, text::clean_nickname};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

/// Owned secret with redacted Debug. No Serialize, Display or Clone implementation.
pub struct SecretString(Zeroizing<String>);
impl SecretString {
    pub fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}
impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretString([REDACTED])")
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum WalletVersion {
    V4R2,
    V5R1,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MnemonicScheme {
    Bip39,
    Ton,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PublicWalletStatus {
    pub exists: bool,
    pub authenticated: bool,
    pub version: Option<WalletVersion>,
    pub address: Option<String>,
    pub raw_address: Option<String>,
    pub backup_confirmed: bool,
    pub mnemonic_scheme: Option<MnemonicScheme>,
    pub word_count: Option<u8>,
    pub derivation_path: Option<&'static str>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupChallenge {
    pub challenge_id: String,
    /// Unique, one-based indices, sorted ascending.
    pub positions: [u8; 3],
    pub expires_at_unix: u64,
}
struct PendingChallenge {
    public: BackupChallenge,
    expires: Instant,
    attempts_left: u8,
    vault_id: String,
}

/// Cached public metadata of `vault.json`, keyed by the exact raw file bytes
/// so any edit, replacement, tampering, or deletion invalidates immediately.
/// Never stores the recovery phrase or any secret key material.
struct CachedStatus {
    vault_bytes: Vec<u8>,
    status: PublicWalletStatus,
    public_key: [u8; 32],
    version: WalletVersion,
}

#[derive(Clone)]
pub struct WalletStore {
    directory: PathBuf,
    challenge: Arc<Mutex<Option<PendingChallenge>>>,
    status_cache: Arc<Mutex<Option<CachedStatus>>>,
}

impl WalletStore {
    /// `app_data` is the launcher's trusted LocalAppData/DODGED root, never supplied by a game or web page.
    pub fn new(app_data: &Path) -> Result<Self> {
        ensure!(app_data.is_absolute(), "Wallet root must be absolute");
        let directory = app_data.join("wallet");
        storage::prepare_directory(&directory)?;
        Ok(Self {
            directory,
            challenge: Arc::new(Mutex::new(None)),
            status_cache: Arc::new(Mutex::new(None)),
        })
    }

    pub fn status(&self) -> Result<PublicWalletStatus> {
        self.status_for_network(false)
    }

    /// Public address in the caller's active network. The protected vault keeps
    /// its original identity/derivation; selecting a network never rewrites it.
    pub fn status_for_network(&self, testnet: bool) -> Result<PublicWalletStatus> {
        let _lock = storage::lock(&self.directory)?;
        let Some(bytes) = storage::read_optional(&self.directory)? else {
            if let Ok(mut cache) = self.status_cache.lock() {
                *cache = None;
            }
            return Ok(no_wallet_status());
        };
        let (mut status, public_key, version) = {
            let cached = self.status_cache.lock().ok().and_then(|guard| {
                guard.as_ref().and_then(|entry| {
                    (entry.vault_bytes == bytes)
                        .then(|| (entry.status.clone(), entry.public_key, entry.version))
                })
            });
            match cached {
                Some(hit) => hit,
                None => {
                    let wallet = device::decode_envelope(&bytes)?.open()?;
                    let public_key: [u8; 32] = hex::decode(&wallet.public_key)?
                        .try_into()
                        .map_err(|_| anyhow::anyhow!("Damaged wallet public key"))?;
                    let status = wallet.status();
                    let version = wallet.wallet_version;
                    if let Ok(mut cache) = self.status_cache.lock() {
                        *cache = Some(CachedStatus {
                            vault_bytes: bytes,
                            status: status.clone(),
                            public_key,
                            version,
                        });
                    }
                    (status, public_key, version)
                }
            }
        };
        if testnet {
            let (address, raw_address) = mnemonic::addresses(&public_key, version, true)?;
            status.address = Some(address);
            status.raw_address = Some(raw_address);
        }
        Ok(status)
    }

    /// Default Windows wallet: no DODGED account, server login or application password.
    pub fn create_local(&self, version: WalletVersion) -> Result<PublicWalletStatus> {
        let _lock = storage::lock(&self.directory)?;
        ensure!(
            device::read_optional(&self.directory)?.is_none(),
            "A wallet already exists; replacement and deletion are disabled"
        );
        self.persist_device_new(mnemonic::generate()?, version, MnemonicScheme::Bip39, false)
    }

    pub fn import_local(
        &self,
        phrase: SecretString,
        version: WalletVersion,
        scheme: Option<MnemonicScheme>,
    ) -> Result<PublicWalletStatus> {
        let _lock = storage::lock(&self.directory)?;
        ensure!(
            device::read_optional(&self.directory)?.is_none(),
            "A wallet already exists; replacement and deletion are disabled"
        );
        let normalized = mnemonic::normalize(phrase.expose())?;
        let scheme = mnemonic::select_scheme(normalized.expose(), scheme)?;
        self.persist_device_new(normalized, version, scheme, true)
    }

    fn persist_device_new(
        &self,
        phrase: SecretString,
        version: WalletVersion,
        scheme: MnemonicScheme,
        backup_confirmed: bool,
    ) -> Result<PublicWalletStatus> {
        let wallet = device::Wallet::new(phrase, version, scheme, backup_confirmed)?;
        let encrypted = self.seal_and_check(&wallet)?;
        storage::write_new(&self.directory, &encrypted)?;
        Ok(wallet.status())
    }

    fn seal_and_check(&self, wallet: &device::Wallet) -> Result<device::Envelope> {
        let encrypted = wallet.seal()?;
        let checked = encrypted.open()?;
        ensure!(
            checked.status() == wallet.status()
                && checked.vault_id == wallet.vault_id
                && checked.created_at_unix == wallet.created_at_unix
                && bool::from(
                    checked
                        .phrase
                        .expose()
                        .as_bytes()
                        .ct_eq(wallet.phrase.expose().as_bytes())
                ),
            "Protected wallet round-trip check failed; the existing file was not modified"
        );
        Ok(encrypted)
    }

    /// Explicit recovery-phrase export. UI must require a separate deliberate action.
    pub fn export_local(&self) -> Result<SecretString> {
        let _lock = storage::lock(&self.directory)?;
        Ok(device::read_device(&self.directory)?.phrase)
    }

    pub fn begin_backup_local(&self) -> Result<BackupChallenge> {
        let _lock = storage::lock(&self.directory)?;
        let wallet = device::read_device(&self.directory)?;
        self.issue_challenge(&wallet.vault_id, wallet.word_count, wallet.backup_confirmed)
    }

    pub fn confirm_backup_local(
        &self,
        challenge_id: &str,
        answers: [SecretString; 3],
    ) -> Result<PublicWalletStatus> {
        ensure!(
            challenge_id.len() == 32
                && answers
                    .iter()
                    .all(|a| a.expose().len() <= 32 && a.expose().is_ascii()),
            "Invalid backup confirmation input"
        );
        let _lock = storage::lock(&self.directory)?;
        let mut wallet = device::read_device(&self.directory)?;
        ensure!(
            !wallet.backup_confirmed,
            "Recovery phrase backup is already confirmed"
        );
        let mut pending = self
            .challenge
            .lock()
            .map_err(|_| anyhow::anyhow!("Backup state unavailable"))?;
        let challenge = pending.as_mut().context(
            "Backup challenge expired or application restarted; start a new confirmation",
        )?;
        ensure!(
            challenge.public.challenge_id == challenge_id
                && challenge.expires > Instant::now()
                && challenge.attempts_left > 0
                && challenge.vault_id == wallet.vault_id,
            "Backup challenge expired or wallet changed; start a new confirmation"
        );
        challenge.attempts_left -= 1;
        let words: Vec<&str> = wallet.phrase.expose().split(' ').collect();
        let mut correct = true;
        for (answer, position) in answers.iter().zip(challenge.public.positions) {
            let normalized = Zeroizing::new(answer.expose().trim().to_ascii_lowercase());
            correct &= bool::from(
                normalized
                    .as_bytes()
                    .ct_eq(words[(position - 1) as usize].as_bytes()),
            );
        }
        ensure!(
            correct,
            "Recovery words do not match; try again or start a new confirmation"
        );
        wallet.backup_confirmed = true;
        let encrypted = self.seal_and_check(&wallet)?;
        storage::replace(&self.directory, &encrypted)?;
        *pending = None;
        Ok(wallet.status())
    }

    fn issue_challenge(
        &self,
        vault_id: &str,
        word_count: u8,
        backup_confirmed: bool,
    ) -> Result<BackupChallenge> {
        ensure!(
            !backup_confirmed,
            "Recovery phrase backup is already confirmed"
        );
        ensure!(
            [12, 24].contains(&word_count),
            "Invalid recovery word count"
        );
        let mut random_id = [0u8; 16];
        getrandom::getrandom(&mut random_id).context("Secure OS random source is unavailable")?;
        let mut positions = [0u8; 3];
        for index in 0..3 {
            loop {
                let mut byte = [0u8; 1];
                getrandom::getrandom(&mut byte)
                    .context("Secure OS random source is unavailable")?;
                let limit = 256u16 - (256 % word_count as u16);
                if byte[0] as u16 >= limit {
                    continue;
                }
                let candidate = byte[0] % word_count + 1;
                if !positions[..index].contains(&candidate) {
                    positions[index] = candidate;
                    break;
                }
            }
        }
        positions.sort();
        let public = BackupChallenge {
            challenge_id: hex::encode(random_id),
            positions,
            expires_at_unix: unix_now()? + 600,
        };
        *self
            .challenge
            .lock()
            .map_err(|_| anyhow::anyhow!("Backup state unavailable"))? = Some(PendingChallenge {
            public: public.clone(),
            expires: Instant::now() + Duration::from_secs(600),
            attempts_left: 5,
            vault_id: vault_id.into(),
        });
        Ok(public)
    }

    /// Raw address for chain reads (balance, seqno) in the network
    /// (`testnet`); only after an explicit user action and the confirmed
    /// backup. The reads are proven in the launcher (`dodged-ton`, L1);
    /// this crate does not read the chain.
    pub fn chain_address(&self, testnet: bool) -> Result<String> {
        let status = self.status_for_network(testnet)?;
        ensure!(status.exists, "Create or import a wallet first");
        ensure!(
            status.backup_confirmed,
            "Confirm the recovery phrase backup before refreshing the balance"
        );
        status
            .raw_address
            .context("Create or import a wallet first")
    }

    /// `wallet_id` of this wallet when it is not deployed yet (a deployed
    /// one keeps the id in its proven data).
    pub fn default_wallet_id(&self, testnet: bool) -> Result<i32> {
        let version = self
            .status()?
            .version
            .context("Create or import a wallet first")?;
        Ok(mnemonic::wallet_id(version, testnet))
    }

    /// Signs one wallet transaction of 1..=4 internal messages (a `Purchase`,
    /// …) with the wallet `seqno`
    /// and `wallet_id` the caller proved (seqno 0 deploys the wallet). The
    /// key is derived inside this crate and never leaves it. Returns the
    /// signed external message BoC; the launcher sends it.
    ///
    /// The expiry `valid_until` is the caller's, so it journals the exact
    /// signed validity window before broadcasting: it must not reserve an
    /// approximate time and then sign a transaction whose actual expiry is later.
    pub fn sign_transfer_until(
        &self,
        messages: &[Outgoing],
        seqno: u32,
        wallet_id: i32,
        valid_until: u32,
    ) -> Result<Vec<u8>> {
        use std::sync::Arc;
        use tonlib_core::cell::{ArcCell, BagOfCells, CellBuilder};
        use tonlib_core::message::{CommonMsgInfo, InternalMessage, TonMessage, TransferMessage};
        use tonlib_core::wallet::{ton_wallet::TonWallet, version_helper::VersionHelper};
        use tonlib_core::TonAddress;

        ensure!(
            (1..=4).contains(&messages.len()),
            "A wallet transaction carries 1 to 4 messages"
        );
        let _lock = storage::lock(&self.directory)?;
        let device = device::read_device(&self.directory)?;
        ensure!(
            device.backup_confirmed,
            "Confirm the recovery phrase backup before sending"
        );
        let key_pair = mnemonic::key_pair(device.phrase.expose(), device.mnemonic_scheme)?;
        let version = mnemonic::ton_version(device.wallet_version);
        let wallet = TonWallet::new_with_params(version, key_pair, 0, wallet_id)
            .map_err(|e| anyhow::anyhow!("wallet: {e}"))?;
        let mut built = Vec::with_capacity(messages.len());
        for m in messages {
            // Built by hand: new_default_internal sets bounced=true, which would
            // route to the receiver's onBounced handler. A fresh message is
            // bounced=false; `bounce` is the sender's choice.
            let info = CommonMsgInfo::InternalMessage(InternalMessage {
                ihr_disabled: true,
                bounce: m.bounce,
                bounced: false,
                src: TonAddress::NULL,
                dest: m.dest.clone(),
                value: num_bigint::BigUint::from(m.value_nanoton),
                ihr_fee: 0u32.into(),
                fwd_fee: 0u32.into(),
                created_lt: 0,
                created_at: 0,
            });
            let mut transfer = TransferMessage::new(info, m.body.clone());
            if let Some(init) = &m.init {
                transfer.with_state_init_ref(init);
            }
            let msg: ArcCell = Arc::new(
                transfer
                    .build()
                    .map_err(|e| anyhow::anyhow!("build message: {e}"))?,
            );
            built.push(msg);
        }
        let sign = |e: tonlib_core::cell::TonCellError| anyhow::anyhow!("sign external: {e}");
        let body = wallet
            .create_external_body(valid_until, seqno, built)
            .map_err(sign)?;
        let signed = Arc::new(wallet.sign_external_body(&body).map_err(sign)?);
        // ext_in to the wallet with the body (and the deploying StateInit) by
        // reference: inline, a 4-message body leaves no ref for the StateInit.
        let mut b = CellBuilder::new();
        b.store_u8(4, 0b1000).map_err(sign)?; // ext_in, src addr_none
        b.store_address(&wallet.address).map_err(sign)?;
        b.store_coins(&num_bigint::BigUint::ZERO).map_err(sign)?;
        if seqno == 0 {
            let code = VersionHelper::get_code(version).map_err(sign)?;
            let data =
                VersionHelper::get_data(version, &wallet.key_pair, wallet_id).map_err(sign)?;
            let mut init = CellBuilder::new();
            init.store_u8(2, 0).map_err(sign)?; // no split_depth, no special
            init.store_bit(true).map_err(sign)?;
            init.store_reference(code).map_err(sign)?;
            init.store_bit(true).map_err(sign)?;
            init.store_reference(&Arc::new(data)).map_err(sign)?;
            init.store_bit(false).map_err(sign)?; // no library
            b.store_u8(2, 0b11).map_err(sign)?;
            b.store_reference(&Arc::new(init.build().map_err(sign)?))
                .map_err(sign)?;
        } else {
            b.store_bit(false).map_err(sign)?;
        }
        b.store_bit(true).map_err(sign)?;
        b.store_reference(&signed).map_err(sign)?;
        BagOfCells::from_root(b.build().map_err(sign)?)
            .serialize(true)
            .map_err(|e| anyhow::anyhow!("serialize BoC: {e}"))
    }

    /// Public ed25519 key of this launcher (docs/player-profile-spec.md §3),
    /// created on first use and kept under DPAPI next to the vault. One key
    /// per account: another account gets a fresh key.
    pub fn device_public_key(&self) -> Result<[u8; 32]> {
        let _lock = storage::lock(&self.directory)?;
        let account = device::read_device(&self.directory)?.raw_address;
        Ok(device_key::load_or_create(&self.directory, &account)?
            .verifying_key()
            .to_bytes())
    }

    /// Public key of the DHT nodes of this wallet's places on the Board
    /// (`Propose.nodeKey`): derived from the recovery phrase in its own
    /// domain (`mnemonic::nodes_key`), so a restored wallet keeps writing the
    /// nodes of its places. It is not the device key.
    pub fn nodes_public_key(&self) -> Result<[u8; 32]> {
        Ok(self.nodes_signer()?.0.verifying_key().to_bytes())
    }

    /// The signer of `SetNodes` of this wallet's places ([`NodesSigner`]).
    pub fn nodes_signer(&self) -> Result<NodesSigner> {
        let _lock = storage::lock(&self.directory)?;
        let device = device::read_device(&self.directory)?;
        Ok(NodesSigner(mnemonic::nodes_key(
            device.phrase.expose(),
            device.mnemonic_scheme,
        )?))
    }

    /// Public key that authorizes background `UpdatePlan` external messages on
    /// this wallet's `VipPass` (`BuyVip.vipKey`, §3.13): derived from the
    /// recovery phrase in its own domain (`mnemonic::vip_key`), so switching
    /// PCs or reinstalling restores the same key automatically.
    pub fn vip_public_key(&self) -> Result<[u8; 32]> {
        Ok(self.vip_signer()?.0.verifying_key().to_bytes())
    }

    /// The signer of `UpdatePlan` external messages for this wallet's
    /// `VipPass` ([`VipSigner`]).
    pub fn vip_signer(&self) -> Result<VipSigner> {
        let _lock = storage::lock(&self.directory)?;
        let device = device::read_device(&self.directory)?;
        Ok(VipSigner(mnemonic::vip_key(
            device.phrase.expose(),
            device.mnemonic_scheme,
        )?))
    }

    /// Updates the launcher's profile state (`state_dir/sdk-session.json`:
    /// nickname, avatar and the wallet's `signData` delegation to the device
    /// key in the network). The file
    /// holds no secret and never goes to a game: games ask main through the
    /// SDK channel. The delegation is renewed with the next `seq`
    /// when ≤ 7 days are left or the wallet, device or network changed
    /// (identity §2.3).
    pub fn export_sdk_session(
        &self,
        state_dir: &Path,
        testnet: bool,
        nickname: Option<&str>,
        avatar_blake3: Option<[u8; 32]>,
    ) -> Result<SdkSessionInfo> {
        use dodged_sdk_proto::ticket::{Delegation, WalletRef, WALLET_V4R2, WALLET_V5R1};
        let _lock = storage::lock(&self.directory)?;
        let device = device::read_device(&self.directory)?;
        let wallet_signing = mnemonic::signing_key(device.phrase.expose(), device.mnemonic_scheme)?;
        let wallet_pubkey = wallet_signing.verifying_key().to_bytes();
        let device_pubkey = device_key::load_or_create(&self.directory, &device.raw_address)?
            .verifying_key()
            .to_bytes();
        let account = player_id(&wallet_pubkey);
        let now = unix_now()?;
        let network = ton_network(testnet);
        let wallet = WalletRef {
            version: match device.wallet_version {
                WalletVersion::V4R2 => WALLET_V4R2,
                WalletVersion::V5R1 => WALLET_V5R1,
            },
            wallet_id: mnemonic::wallet_id(device.wallet_version, testnet),
            public_key: wallet_pubkey,
        };

        #[derive(Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct StoredSdkSession {
            wallet_pubkey: String,
            /// `Delegation::to_bytes` hex; empty in a file of an earlier build.
            #[serde(default)]
            delegation: String,
            account: String,
            nickname: String,
            avatar_blake3: String,
            #[serde(default)]
            updated_unix: u64,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            connect_server: Option<String>,
        }

        let session_path = state_dir.join("sdk-session.json");
        // A file of an earlier build keeps its nickname and avatar.
        let existing = std::fs::read(&session_path)
            .ok()
            .and_then(|b| serde_json::from_slice::<StoredSdkSession>(&b).ok())
            .filter(|s| s.wallet_pubkey == hex::encode(wallet_pubkey));
        let stored = existing
            .as_ref()
            .and_then(|s| hex::decode(&s.delegation).ok())
            .and_then(|b| Delegation::from_bytes(&b, network).ok());
        let delegation = match stored {
            Some(d)
                if d.wallet == wallet
                    && d.device_key == device_pubkey
                    && d.rights == DELEGATION_RIGHTS
                    && delegation_fresh(d.expires as u64, now)
                    && d.verify(now).is_ok() =>
            {
                d
            }
            previous => {
                let mut d = Delegation {
                    wallet,
                    network,
                    seq: previous.map_or(1, |p| p.seq.saturating_add(1)),
                    not_before: u32::try_from(now)?,
                    expires: u32::try_from(now + DELEGATION_TTL_SECS)?,
                    device_key: device_pubkey,
                    enc_key: [0; 32],
                    rights: DELEGATION_RIGHTS,
                    revoked: Vec::new(),
                    signed_at: now,
                    signature: [0; 64],
                };
                d.sign(&wallet_signing);
                d
            }
        };

        let prev_nick = existing.as_ref().map(|s| s.nickname.as_str()).unwrap_or("");
        let final_nick = sanitize_nickname(nickname.unwrap_or(prev_nick), &wallet_pubkey);
        let final_avatar = avatar_blake3.unwrap_or_else(|| {
            existing
                .as_ref()
                .and_then(|s| hex::decode(&s.avatar_blake3).ok())
                .and_then(|v| v.try_into().ok())
                .unwrap_or([0u8; 32])
        });

        // Edits within one second stay ordered: each one is newer than the last.
        let updated_unix = match &existing {
            Some(s) if nickname.is_none() && avatar_blake3.is_none() => s.updated_unix,
            Some(s) => now.max(s.updated_unix.saturating_add(1)),
            None => now,
        };

        let stored = StoredSdkSession {
            wallet_pubkey: hex::encode(wallet_pubkey),
            delegation: hex::encode(delegation.to_bytes()),
            account: account.clone(),
            nickname: final_nick.clone(),
            avatar_blake3: hex::encode(final_avatar),
            updated_unix,
            connect_server: existing.and_then(|s| s.connect_server),
        };
        std::fs::create_dir_all(state_dir)?;
        storage::write_file(state_dir, "sdk-session.json", &stored)?;

        Ok(SdkSessionInfo {
            account,
            wallet_pubkey: hex::encode(wallet_pubkey),
            device_pubkey: hex::encode(device_pubkey),
            delegation_expires: delegation.expires as u64,
            delegation: stored.delegation,
            nickname: final_nick,
            avatar_blake3: hex::encode(final_avatar),
            updated_unix,
        })
    }

    /// A `ticket/3` for a server of the game `game_key` (SDK
    /// `get_auth_ticket`; protocol §8): signed here by the device key under
    /// the current delegation; the game never sees a key. `game_key` is the
    /// GameKey of the game's SDK channel, never one the game asked for.
    pub fn sign_auth_ticket(
        &self,
        state_dir: &Path,
        testnet: bool,
        game_key: &[u8; 32],
        server_fingerprint: &[u8; 32],
        server_nonce: &[u8; 32],
    ) -> Result<Vec<u8>> {
        let (info, delegation, key) = self.device_delegation(state_dir, testnet)?;
        Ok(dodged_sdk_proto::ticket::Ticket::sign(
            delegation,
            &key,
            game_key,
            (server_fingerprint, server_nonce),
            unix_now()?,
            &info.nickname,
        )
        .to_bytes())
    }

    /// A change offer for game `game_key` in `slot` (protocol §5.5), signed
    /// now by the device key under the current delegation (right
    /// `PROPOSE`). Without `source` (and `parent`) it is the revocation of
    /// the slot. Only `core/propose.rs` of the launcher calls it.
    pub fn sign_change(
        &self,
        state_dir: &Path,
        testnet: bool,
        game_key: &[u8; 32],
        slot: u8,
        parent: Option<[u8; 32]>,
        source: Option<dodged_sdk_proto::change::Source>,
    ) -> Result<Vec<u8>> {
        use dodged_sdk_proto::{change, ticket::rights::PROPOSE};
        ensure!(slot < change::SLOTS, "No such slot");
        ensure!(
            parent.is_none() || source.is_some(),
            "A parent without a source"
        );
        let (_, delegation, key) = self.device_delegation(state_dir, testnet)?;
        ensure!(
            delegation.rights & PROPOSE != 0,
            "The delegation does not carry PROPOSE"
        );
        let offer = change::Change {
            game_key: *game_key,
            slot,
            signed_at: unix_now()?,
            delegation,
            parent,
            source,
        };
        Ok(offer.sign(&key))
    }

    /// A 5-digit VIP referral code binding (or revocation), signed by the
    /// device key under the wallet's current delegation.
    pub fn sign_referral(
        &self,
        state_dir: &Path,
        testnet: bool,
        code: &str,
        revoke: bool,
    ) -> Result<Vec<u8>> {
        use dodged_sdk_proto::referral;
        ensure!(referral::is_valid_code(code), "Invalid referral code");
        let (_, delegation, key) = self.device_delegation(state_dir, testnet)?;
        let record = referral::ReferralRecord {
            code: code.to_owned(),
            signed_at: unix_now()?,
            delegation,
            revoke,
        };
        Ok(record.sign(&key))
    }

    /// The current delegation and the device key it names.
    fn device_delegation(
        &self,
        state_dir: &Path,
        testnet: bool,
    ) -> Result<(
        SdkSessionInfo,
        dodged_sdk_proto::ticket::Delegation,
        ed25519_dalek::SigningKey,
    )> {
        use dodged_sdk_proto::ticket::Delegation;
        let info = self.export_sdk_session(state_dir, testnet, None, None)?;
        let damaged = || anyhow::anyhow!("Damaged profile state");
        let delegation = hex::decode(&info.delegation)
            .ok()
            .and_then(|b| Delegation::from_bytes(&b, ton_network(testnet)).ok())
            .ok_or_else(damaged)?;
        let _lock = storage::lock(&self.directory)?;
        let account = device::read_device(&self.directory)?.raw_address;
        let key = device_key::load_or_create(&self.directory, &account)?;
        ensure!(
            key.verifying_key().to_bytes() == delegation.device_key,
            "The device key changed; try again"
        );
        Ok((info, delegation, key))
    }
}

/// Delegation lifetime and the remainder at which main renews it (identity §2.3).
pub const DELEGATION_TTL_SECS: u64 = 30 * 86_400;
pub const DELEGATION_RENEW_SECS: u64 = 7 * 86_400;
/// Launcher logins and change offers; social rights come with their
/// features (§2.2). A stored delegation with other rights is signed anew,
/// as at renewal.
const DELEGATION_RIGHTS: u32 =
    dodged_sdk_proto::ticket::rights::GAME_LOGIN | dodged_sdk_proto::ticket::rights::PROPOSE;
/// The stored delegation is kept while more than 7 days are left.
fn delegation_fresh(expires: u64, now: u64) -> bool {
    expires > now.saturating_add(DELEGATION_RENEW_SECS)
}
/// TON Connect network id of claims (identity §3.3).
pub fn ton_network(testnet: bool) -> i32 {
    use dodged_sdk_proto::ticket::{MAINNET, TESTNET};
    if testnet {
        TESTNET
    } else {
        MAINNET
    }
}

/// The node key of the wallet's places on the Board
/// ([`WalletStore::nodes_signer`]): it signs only hashes of `NodesEntry`
/// cells (`dodged_ton::board::nodes_entry`), the DHT nodes of a place. The
/// wallet key signs nothing here, so no window is asked; the caller sends
/// `SetNodes`. The key is not handed out and is zeroed on drop.
pub struct NodesSigner(ed25519_dalek::SigningKey);

impl NodesSigner {
    pub fn sign_entry(&self, hash: &[u8; 32]) -> [u8; 64] {
        use ed25519_dalek::Signer;
        self.0.sign(hash).to_bytes()
    }
}

/// The VIP plan key of this wallet ([`WalletStore::vip_signer`]): it signs
/// only hashes of `PlanEntry` cells (`dodged_ton::vip::plan_entry`) for
/// background `UpdatePlan` external messages to `VipPass`. The wallet key
/// signs nothing here, so no payment window is shown; the key is never handed
/// out and is zeroed on drop.
pub struct VipSigner(ed25519_dalek::SigningKey);

impl VipSigner {
    pub fn sign_plan(&self, hash: &[u8; 32]) -> [u8; 64] {
        use ed25519_dalek::Signer;
        self.0.sign(hash).to_bytes()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SdkSessionInfo {
    pub account: String,
    pub wallet_pubkey: String,
    pub device_pubkey: String,
    pub delegation_expires: u64,
    /// `dodged_sdk_proto::ticket::Delegation` bytes, hex.
    pub delegation: String,
    pub nickname: String,
    pub avatar_blake3: String,
    pub updated_unix: u64,
}

/// The nickname by the text rule ([`clean_nickname`]); an empty result
/// becomes `Survivor_XXXX` from the player id.
pub fn sanitize_nickname(raw: &str, wallet_pubkey: &[u8; 32]) -> String {
    let cut = clean_nickname(raw);
    if !cut.is_empty() {
        return cut;
    }
    let acct = player_id(wallet_pubkey);
    let suffix = acct
        .strip_prefix(dodged_sdk_proto::ids::PLAYER_ID_PREFIX)
        .unwrap_or("0000");
    format!("Survivor_{}", &suffix[..4.min(suffix.len())].to_uppercase())
}

/// One internal message of a wallet transaction: destination, value, body
/// and optional StateInit — the cells the launcher built, as it built them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outgoing {
    pub dest: tonlib_core::TonAddress,
    pub value_nanoton: u128,
    pub body: tonlib_core::cell::ArcCell,
    pub init: Option<tonlib_core::cell::ArcCell>,
    /// Comes back when the receiver refuses it: `true` for every message to a
    /// contract. `false` only for a plain transfer to a wallet — a wallet
    /// that has never sent anything has no code yet, and a bounceable
    /// transfer to it would return to the sender.
    pub bounce: bool,
}

fn no_wallet_status() -> PublicWalletStatus {
    PublicWalletStatus {
        exists: false,
        authenticated: false,
        version: None,
        address: None,
        raw_address: None,
        backup_confirmed: false,
        mnemonic_scheme: None,
        word_count: None,
        derivation_path: None,
    }
}

fn unix_now() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("System clock is before Unix epoch")?
        .as_secs())
}

/// The broker of one game's SDK channel (protocol §7.3, §8): the persona
/// and server tickets of this wallet, signed in main.
pub struct SdkBroker<'a> {
    pub store: &'a WalletStore,
    pub state_dir: &'a Path,
    pub testnet: bool,
}

impl dodged_sdk_proto::Broker for SdkBroker<'_> {
    fn persona(&mut self) -> Result<dodged_sdk_proto::Persona, u64> {
        let info = self
            .store
            .export_sdk_session(self.state_dir, self.testnet, None, None)
            .map_err(|_| dodged_sdk_proto::error::UNAVAILABLE)?;
        Ok(dodged_sdk_proto::Persona {
            id: info.account,
            name: info.nickname,
        })
    }

    fn auth_ticket(
        &mut self,
        game_key: &[u8; 32],
        fp: &[u8; 32],
        nonce: &[u8; 32],
    ) -> Result<Vec<u8>, u64> {
        self.store
            .sign_auth_ticket(self.state_dir, self.testnet, game_key, fp, nonce)
            .map_err(|_| dodged_sdk_proto::error::UNAVAILABLE)
    }
}

#[cfg(test)]
mod tests;
