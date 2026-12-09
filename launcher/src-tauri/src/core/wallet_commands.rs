//! The wallet store and its commands: the account (create, import, backup,
//! export behind a native window), its balance and profile, the purchase of
//! a game (`game_buy`: the payment window of `payment` signs, not this file)
//! and the state of its license. No command signs arbitrary data or takes a
//! URL or an address to pay to from the WebView. Here, too, is how amounts
//! and addresses are written for people.
use crate::core::sign::Sent;
use crate::ton_reads::{BalanceSnapshot, TESTNET};
use dodged_wallet::{
    BackupChallenge, MnemonicScheme, PublicWalletStatus, SecretString, WalletStore, WalletVersion,
};
use num_bigint::BigUint;
use serde::{Deserialize, Serialize, Serializer};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock,
    },
};
use tauri::State;
use tonlib_core::TonAddress;

pub struct WalletState(Result<Arc<WalletStore>, String>, Arc<AtomicBool>);
impl WalletState {
    pub fn new(root: Option<&Path>, privacy_ready: Arc<AtomicBool>) -> Self {
        Self(
            root.ok_or_else(|| {
                "Каталог кошелька недоступен. Откройте DODGED с обычными правами.".to_owned()
            })
            .and_then(|path| {
                let store = WalletStore::new(path)
                    .map(Arc::new)
                    .map_err(|error| error.to_string())?;
                // The signature, the license check and the SDK broker use it.
                let _ = WALLET.set(store.clone());
                Ok(store)
            }),
            privacy_ready,
        )
    }
}

/// The launcher's wallet store, set once at startup. Its keys stay in this
/// process and the store stays in `core`: the other modules get the
/// address ([`wallet_address`]) and a signature after a native window
/// (`sign::send_after_window`).
static WALLET: OnceLock<Arc<WalletStore>> = OnceLock::new();

pub(super) fn wallet() -> Option<Arc<WalletStore>> {
    WALLET.get().cloned()
}

/// The address of the launcher's account in the network of its payments;
/// `None` without an account or before its backup is confirmed.
pub(crate) fn wallet_address() -> Option<TonAddress> {
    store_address(&*wallet()?)
}

/// The address of the account of `store`, as [`wallet_address`].
pub(super) fn store_address(store: &WalletStore) -> Option<TonAddress> {
    let address = store.chain_address(TESTNET).ok()?;
    dodged_ton::parse_address(&address).ok()
}

/// Whether this computer has an account (made or imported), for the start
/// with Windows: the first account turns it on by default.
pub(crate) fn account_exists() -> bool {
    wallet()
        .and_then(|store| store.status().ok())
        .is_some_and(|status| status.exists)
}

/// True while the user has created/imported a wallet but has not yet
/// confirmed its 12-word seed backup quiz (so auto-restart must wait).
pub(crate) fn account_onboarding() -> bool {
    wallet()
        .and_then(|store| store.status().ok())
        .is_some_and(|status| status.exists && !status.backup_confirmed)
}

/// Blocking work of another module that ends in a signature (the publisher
/// wizard), behind the same gate as the wallet commands.
pub(crate) async fn gated<T: Send + 'static>(
    state: State<'_, WalletState>,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    run(state, move |_| work()).await
}

async fn run<T, F>(state: State<'_, WalletState>, operation: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(&WalletStore) -> Result<T, String> + Send + 'static,
{
    let privacy_ready = state.1.clone();
    let store = state.0.clone()?;
    crate::work::blocking(move || {
        // Startup IPC can arrive while the UI-thread callback applies the settings.
        // No form/secret command is enabled before that callback succeeds.
        for _ in 0..80 {
            if privacy_ready.load(Ordering::Acquire) { break; }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        if !privacy_ready.load(Ordering::Acquire) {
            return Err("Не удалось включить приватный режим WebView2. Обновите Microsoft Edge WebView2 Runtime и перезапустите DODGED.".to_owned());
        }
        operation(&store)
    })
    .await
}

#[tauri::command]
pub async fn wallet_status(state: State<'_, WalletState>) -> Result<PublicWalletStatus, String> {
    // Also gate status: it enables the import form and validates the device
    // vault. It writes nothing: the SDK session is written when the account
    // is made, when the window opens the profile (`wallet_open_profile`) and
    // by the SDK channel itself.
    run(state, |store| {
        store
            .status_for_network(TESTNET)
            .map_err(|error| error.to_string())
    })
    .await
}

/// Policy §1: while a preparation or a game (code of a publisher) runs, no
/// screen creates, imports or shows the seed phrase.
pub(crate) const SEED_SCREENS_CLOSED: &str =
    "Закройте игру: пока запущена игра или её подготовка, экраны seed-фразы не открываются.";

pub(crate) fn seed_screens_open(sharing: &crate::delivery::Delivery) -> Result<(), String> {
    if sharing.game_process_alive() {
        return Err(SEED_SCREENS_CLOSED.to_owned());
    }
    Ok(())
}

/// Resets all account-scoped caches and wakes background services whenever the
/// local account is created, imported, or finishes backup confirmation.
fn account_changed(showcase: &crate::catalog::Showcase) {
    super::sdk_host::forget_vip();
    super::sdk_host::forget_persona();
    super::support::forget_known_vip();
    super::support::notify_vip_updated();
    super::keeper::wake_own();
    showcase.notify_updated();
}

#[tauri::command]
pub async fn wallet_create(
    state: State<'_, WalletState>,
    sharing: State<'_, crate::delivery::Delivery>,
    autostart: State<'_, crate::autostart::Autostart>,
    showcase: State<'_, crate::catalog::Showcase>,
    version: WalletVersion,
) -> Result<PublicWalletStatus, String> {
    let sharing = sharing.inner().clone();
    let autostart = autostart.inner().clone();
    let showcase = showcase.inner().clone();
    run(state, move |store| {
        seed_screens_open(&sharing)?;
        let status = store
            .create_local(version)
            .and_then(|_| store.status_for_network(TESTNET))
            .map_err(|error| error.to_string())?;
        let _ = sync_sdk_session(store, None, None);
        autostart.apply(true);
        account_changed(&showcase);
        Ok(status)
    })
    .await
}

#[tauri::command]
pub async fn wallet_import(
    state: State<'_, WalletState>,
    sharing: State<'_, crate::delivery::Delivery>,
    autostart: State<'_, crate::autostart::Autostart>,
    showcase: State<'_, crate::catalog::Showcase>,
    phrase: String,
    version: WalletVersion,
    scheme: Option<MnemonicScheme>,
) -> Result<PublicWalletStatus, String> {
    let phrase = SecretString::new(phrase);
    let sharing = sharing.inner().clone();
    let autostart = autostart.inner().clone();
    let showcase = showcase.inner().clone();
    run(state, move |store| {
        seed_screens_open(&sharing)?;
        let status = store
            .import_local(phrase, version, scheme)
            .and_then(|_| store.status_for_network(TESTNET))
            .map_err(|error| error.to_string())?;
        let _ = sync_sdk_session(store, None, None);
        autostart.apply(true);
        account_changed(&showcase);
        Ok(status)
    })
    .await
}

// Explicit serialization only; the owned Rust secret is cleared after serialization.
// The IPC transport/WebView still makes copies: this is not a secure-memory UI.
pub struct SeedExport(SecretString);
impl Serialize for SeedExport {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.0.expose())
    }
}

#[tauri::command]
pub async fn wallet_paste_phrase(
    state: State<'_, WalletState>,
    sharing: State<'_, crate::delivery::Delivery>,
) -> Result<SeedExport, String> {
    let sharing = sharing.inner().clone();
    run(state, move |store| {
        seed_screens_open(&sharing)?;
        if store.status().map_err(|error| error.to_string())?.exists {
            return Err("На этом компьютере уже настроен аккаунт.".to_owned());
        }
        crate::core::clipboard::read_seed_phrase().map(SeedExport)
    })
    .await
}

#[tauri::command]
pub async fn wallet_export(
    state: State<'_, WalletState>,
    sharing: State<'_, crate::delivery::Delivery>,
) -> Result<SeedExport, String> {
    let sharing = sharing.inner().clone();
    run(state, move |store| {
        seed_screens_open(&sharing)?;
        let question = "Показать секретную фразу аккаунта?\n\nЛюбой, кто её увидит, получит доступ ко всем средствам аккаунта.";
        if !crate::core::sign::confirm(question) {
            return Err("Действие отменено: оно не подтверждено в окне DODGED.".to_owned());
        }
        // A game may have started while the window waited for the click.
        seed_screens_open(&sharing)?;
        store
            .export_local()
            .map(SeedExport)
            .map_err(|error| error.to_string())
    })
    .await
}

// ---- amounts and addresses as people read and type them ----

/// nanoGRAM in one GRAM.
pub(crate) const GRAM: u128 = 1_000_000_000;

/// nanoGRAM as people read a GRAM amount, with a decimal comma («1,5»), as
/// the window writes it (`format.ts`, `gram`): every text of the main
/// process for a person — the payment window, the questions, the errors.
/// Never a value for a machine: those stay nanoGRAM.
pub(crate) fn gram(nano: u128) -> String {
    let fraction = format!("{:09}", nano % GRAM);
    let fraction = fraction.trim_end_matches('0');
    let whole = nano / GRAM;
    if fraction.is_empty() {
        whole.to_string()
    } else {
        format!("{whole},{fraction}")
    }
}

/// [`gram`] of an amount read from a contract.
pub(crate) fn grams(nano: &BigUint) -> String {
    gram(u128::try_from(nano).unwrap_or(u128::MAX))
}

/// A decimal GRAM amount as typed («1.5», «0,25», «.5») in nanoGRAM; at
/// most 9 digits after the point.
pub(crate) fn parse_gram(text: &str) -> Option<u128> {
    let text = text.trim().replace(',', ".");
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    if whole.is_empty() && fraction.is_empty()
        || fraction.len() > 9
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let whole: u128 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    let fraction: u128 = format!("{fraction:0<9}").parse().ok()?;
    whole.checked_mul(GRAM)?.checked_add(fraction)
}

/// Micro-USD₮ in one dollar: prices in dollars carry 6 decimals (§3.14).
pub(crate) const USD: u128 = dodged_ton::usd_rate::USD_UNIT as u128;

/// The largest sum of one payment typed in dollars — «Поблагодарить» and
/// VIP: 100 000 $, micro-USD₮.
pub(crate) const MAX_PAYMENT: u128 = 100_000 * USD;

/// micro-USD₮ as people read a sum in dollars, with a decimal comma and at
/// most two digits after it, rounded up: «5», «0,05», «12,5».
pub(crate) fn dollars(micro: &BigUint) -> String {
    let micro = u128::try_from(micro).unwrap_or(u128::MAX);
    let cents = micro.div_ceil(USD / 100);
    let fraction = format!("{:02}", cents % 100);
    let fraction = fraction.trim_end_matches('0');
    let whole = cents / 100;
    if fraction.is_empty() {
        whole.to_string()
    } else {
        format!("{whole},{fraction}")
    }
}

/// A sum in dollars as typed («5», «0,05») in micro-USD₮; at most `digits`
/// after the point: 2 for a sum, 6 (the micro-USD₮ of §3.14) for a price of
/// a record, which comes back to its field unchanged.
pub(crate) fn parse_dollars(text: &str, digits: usize) -> Option<u128> {
    let text = text.trim().replace(',', ".");
    let (_, fraction) = text.split_once('.').unwrap_or((&text, ""));
    if fraction.len() > digits {
        return None;
    }
    // The digits of GRAM are nine: the same number in units of 10⁻⁹, then 10⁻⁶.
    parse_gram(&text).map(|nano| nano / 1_000)
}

/// `amount` dollars (2 digits) within `min..=max`, else `low` / `high`; an
/// unreadable sum is `low`. The one rule of a sum typed in dollars.
pub(crate) fn dollars_within(
    amount: &str,
    min: u128,
    max: u128,
    low: &str,
    high: &str,
) -> Result<u128, String> {
    match parse_dollars(amount, 2) {
        Some(micro) if micro > max => Err(high.to_owned()),
        Some(micro) if micro >= min => Ok(micro),
        _ => Err(low.to_owned()),
    }
}

/// GRAM at `rate` (nanoGRAM per 1 USD₮, `lastRate`) of `micro` dollars,
/// rounded up as `usdToGram` rounds (`dodged_ton::usd_rate::gram_at`); the
/// refusal without a rate. Every sum in dollars the wallet sends goes here.
pub(crate) fn gram_of_dollars(micro: u128, rate: &BigUint) -> Result<u128, String> {
    dodged_ton::usd_rate::gram_at(&BigUint::from(micro), rate)
        .and_then(|nano| u128::try_from(nano).ok())
        .ok_or_else(|| "Курс сети пока не известен: повторите позже.".to_owned())
}

/// The line a window of a sum in dollars adds for an old network rate
/// ([`crate::freshness::old_rate`]): the date of its `lastAt`, UTC.
pub(crate) fn rate_line(last_at: u32) -> String {
    format!(
        "Курс сети от {}.",
        crate::freshness::date(u64::from(last_at))
    )
}

/// The line a window of a sum in dollars adds for the price without a
/// network rate (`fallback`): above the ceiling `cap` that payment fails.
pub(crate) fn fallback_line(fallback: &BigUint, cap: &BigUint) -> String {
    if fallback <= cap {
        format!("Без курса сети — {} GRAM.", grams(fallback))
    } else {
        format!(
            "Без курса сети — {} GRAM: это больше {} GRAM, оплата не пройдёт и деньги вернутся.",
            grams(fallback),
            grams(cap)
        )
    }
}

pub(crate) use crate::ton_reads::address_shown;

/// What the wallet's own external message may cost on top of what it sends.
pub(super) const WALLET_FEE: u128 = 10_000_000;

/// The one rule and text of a balance before a message of `need` nanoGRAM:
/// it covers the message and at least `fee.max(WALLET_FEE)` of wallet fee on top.
pub(super) fn covers_with_fee(need: u128, fee: u128, balance: u128) -> Result<(), String> {
    if balance >= need.saturating_add(fee.max(WALLET_FEE)) {
        return Ok(());
    }
    Err(format!(
        "Недостаточно GRAM: нужно {} и комиссия кошелька, на счёте {}.",
        gram(need),
        gram(balance)
    ))
}

/// [`covers_with_fee`] with the standard [`WALLET_FEE`] headroom.
pub(crate) fn covers(need: u128, balance: u128) -> Result<(), String> {
    covers_with_fee(need, WALLET_FEE, balance)
}

#[tauri::command]
pub async fn wallet_begin_backup(
    state: State<'_, WalletState>,
    sharing: State<'_, crate::delivery::Delivery>,
) -> Result<BackupChallenge, String> {
    let sharing = sharing.inner().clone();
    run(state, move |store| {
        seed_screens_open(&sharing)?;
        store
            .begin_backup_local()
            .map_err(|error| error.to_string())
    })
    .await
}

#[tauri::command]
pub async fn wallet_confirm_backup(
    state: State<'_, WalletState>,
    sharing: State<'_, crate::delivery::Delivery>,
    showcase: State<'_, crate::catalog::Showcase>,
    challenge_id: String,
    answers: [String; 3],
) -> Result<PublicWalletStatus, String> {
    let answers = answers.map(SecretString::new);
    let sharing = sharing.inner().clone();
    let showcase = showcase.inner().clone();
    run(state, move |store| {
        seed_screens_open(&sharing)?;
        let status = store
            .confirm_backup_local(&challenge_id, answers)
            .and_then(|_| store.status_for_network(TESTNET))
            .map_err(|error| error.to_string())?;
        account_changed(&showcase);
        Ok(status)
    })
    .await
}

#[tauri::command]
pub async fn wallet_balance(state: State<'_, WalletState>) -> Result<BalanceSnapshot, String> {
    run(state, |store| {
        let address = store
            .chain_address(TESTNET)
            .map_err(|error| error.to_string())?;
        crate::ton_reads::balance(&address).map_err(|error| format!("{error:#}"))
    })
    .await
}

/// Buy a game: the license of its `dodged-open-1` record at the effective
/// price, through the native payment window (`payment`): the exact value,
/// `Refs` (the download report, the curators), nothing signed before the
/// player confirms. The key never leaves the wallet crate.
#[tauri::command]
pub async fn game_buy(
    state: State<'_, WalletState>,
    game_key: dodged_sdk_proto::ids::GameKey,
) -> Result<Sent, String> {
    run(state, move |_| {
        crate::core::payment::pay(game_key, crate::core::payment::Pay::License, None)
            .map(|paid| Sent { hash: paid.hash })
            .map_err(|failure| failure.message())
    })
    .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LicenseInfo {
    pub paid: bool,
    pub voted: bool,
    pub license_address: String,
}

/// The license of the launcher's own account for `game_key`, for the game page:
/// reuses remembered paid/voted status (`state/licenses.json`) and remembers a
/// newly proven paid license; purchase and vote read TON directly (`policy §4`).
#[tauri::command]
pub async fn game_license(game_key: dodged_sdk_proto::ids::GameKey) -> Result<LicenseInfo, String> {
    crate::work::blocking(move || -> anyhow::Result<LicenseInfo> {
        let owner = wallet_address();
        let owner = owner
            .ok_or_else(|| anyhow::anyhow!("Войдите в аккаунт: лицензия читается для него."))?;
        let license = crate::ton_reads::license_view(game_key, &owner)?;
        Ok(LicenseInfo {
            paid: license.paid,
            voted: license.voted,
            license_address: license.address.to_base64_url(),
        })
    })
    .await
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileView {
    pub account: String,
    pub nickname: String,
    pub avatar_blake3: String,
    pub avatar_data_url: Option<String>,
    pub wallet_pubkey: String,
    /// Unix seconds.
    pub delegation_expires_at: u64,
}

/// The own avatar: `<blake3>.bin`.
const AVATARS_DIR: &str = "state/avatars";

fn sync_sdk_session(
    store: &WalletStore,
    nickname: Option<&str>,
    avatar_blake3: Option<[u8; 32]>,
) -> Result<ProfileView, String> {
    let paths = dodged_core::Paths::discover().map_err(|e| format!("{e:#}"))?;
    let state_dir = paths.ensure_state().map_err(|e| format!("{e:#}"))?;
    let info = store
        .export_sdk_session(&state_dir, TESTNET, nickname, avatar_blake3)
        .map_err(|e| e.to_string())?;
    let avatars = paths.app_data.join(AVATARS_DIR);
    Ok(ProfileView {
        account: info.account,
        nickname: info.nickname,
        avatar_data_url: load_avatar_data_url(&avatars, &info.avatar_blake3),
        avatar_blake3: info.avatar_blake3,
        wallet_pubkey: info.wallet_pubkey,
        delegation_expires_at: info.delegation_expires,
    })
}

fn load_avatar_data_url(avatars: &Path, avatar_hex: &str) -> Option<String> {
    if avatar_hex.is_empty() || avatar_hex.bytes().all(|b| b == b'0') {
        return None;
    }
    let bytes = std::fs::read(avatars.join(format!("{avatar_hex}.bin"))).ok()?;
    crate::catalog::data_url(&bytes)
}

/// The bytes of an avatar data URL the window made (`pageImage.ts`,
/// avatar): a still WebP or JPEG within the limits of an avatar. Its type is
/// read from the bytes, not from the URL.
fn decode_avatar(data_url: &str) -> Result<Vec<u8>, String> {
    let payload = data_url
        .strip_prefix("data:image/")
        .and_then(|rest| rest.split_once(";base64,"))
        .ok_or("Аватар не дошёл целым: выберите его ещё раз.")?
        .1;
    crate::catalog::Picture::Avatar.received(payload)
}

/// Writes the avatar and removes every older one from `avatars`.
fn store_avatar(avatars: &Path, bytes: &[u8]) -> Result<[u8; 32], String> {
    let hash = *blake3::hash(bytes).as_bytes();
    let name = format!("{}.bin", hex::encode(hash));
    std::fs::create_dir_all(avatars).map_err(|e| e.to_string())?;
    std::fs::write(avatars.join(&name), bytes).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(avatars)
        .map_err(|e| e.to_string())?
        .flatten()
    {
        if entry.file_name() != name.as_str() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    Ok(hash)
}

/// The profile of the account as games see it. An action, not a read: it
/// writes the SDK session of the account anew (`state/sdk-session.json`,
/// the delegation of the device key).
#[tauri::command]
pub async fn wallet_open_profile(state: State<'_, WalletState>) -> Result<ProfileView, String> {
    run(state, move |store| sync_sdk_session(store, None, None)).await
}

#[tauri::command]
pub async fn set_profile(
    state: State<'_, WalletState>,
    nickname: String,
    avatar_data_url: Option<String>,
) -> Result<ProfileView, String> {
    run(state, move |store| {
        let trimmed = dodged_sdk_proto::text::validate_nickname(&nickname).map_err(|_| {
            "Никнейм должен содержать от 1 до 32 символов без управляющих и невидимых символов."
                .to_owned()
        })?;
        let new_avatar = match avatar_data_url.as_deref() {
            None => None,
            Some("") => Some([0u8; 32]),
            Some(data_url) => {
                let bytes = decode_avatar(data_url)?;
                let paths = dodged_core::Paths::discover().map_err(|e| format!("{e:#}"))?;
                Some(store_avatar(&paths.app_data.join(AVATARS_DIR), &bytes)?)
            }
        };
        let profile = sync_sdk_session(store, Some(trimmed), new_avatar)?;
        super::sdk_host::forget_persona();
        Ok(profile)
    })
    .await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ton_reads::tests::{balance_of, explorer, friendly, gram as exact};

    /// The throwaway testnet wallet of the stands (`#[ignore]`): a managed
    /// DPAPI wallet in `DODGED_E2E_WALLET` (default
    /// `%TEMP%\dodged-e2e-wallet`), created on the first run with the
    /// backup confirmed. Fund it with test GRAM from any testnet wallet.
    pub(crate) fn e2e_wallet(need: u128) -> anyhow::Result<TonAddress> {
        let dir = std::env::var_os("DODGED_E2E_WALLET")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("dodged-e2e-wallet"));
        e2e_wallet_in(&dir, need)
    }

    /// A throwaway testnet wallet in `dir` (see [`e2e_wallet`]). It becomes
    /// the launcher's wallet of this test process, the one that signs:
    /// returns its address.
    pub(crate) fn e2e_wallet_in(dir: &Path, need: u128) -> anyhow::Result<TonAddress> {
        let store = WalletStore::new(dir)?;
        if !store.status()?.exists {
            store.create_local(WalletVersion::V4R2)?;
        }
        if !store.status()?.backup_confirmed {
            let challenge = store.begin_backup_local()?;
            let phrase = store.export_local()?;
            let words: Vec<&str> = phrase.expose().split(' ').collect();
            let answers = challenge
                .positions
                .map(|p| SecretString::new(words[p as usize - 1].to_owned()));
            store.confirm_backup_local(&challenge.challenge_id, answers)?;
        }
        let address = dodged_ton::parse_address(&store.chain_address(true)?)?;
        let _ = WALLET.set(Arc::new(store));
        anyhow::ensure!(
            wallet_address().as_ref() == Some(&address),
            "another stand's wallet signs in this process: run one stand at a time"
        );
        let balance = balance_of(&address)?;
        println!(
            "e2e wallet {} balance {}",
            explorer(&address),
            exact(balance)
        );
        if balance < need {
            anyhow::bail!(
                "fund the e2e wallet {} with {} test GRAM",
                friendly(&address),
                exact(need - balance + 1_000_000_000 / 10)
            );
        }
        Ok(address)
    }

    /// The balance covers the message and the wallet fee on top; a balance
    /// of the message alone does not.
    #[test]
    fn a_balance_covers_the_message_and_the_wallet_fee() {
        let need = 1_000_000_000;
        assert_eq!(covers(need, need + WALLET_FEE), Ok(()));
        assert_eq!(
            covers(need, need),
            Err("Недостаточно GRAM: нужно 1 и комиссия кошелька, на счёте 1.".to_owned())
        );
        assert!(covers(u128::MAX, u128::MAX).is_ok());
    }

    /// The avatar the window sends is checked like any picture of it: a
    /// still WebP or JPEG within 64 KiB and the pixels of a picture.
    #[test]
    fn avatar_must_be_a_webp_or_jpeg_within_the_limit() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let url = |kind: &str, bytes: &[u8]| {
            format!("data:image/{kind};base64,{}", STANDARD.encode(bytes))
        };
        let jpeg = b"\xFF\xD8\xFF\xC0\x00\x11\x08\x01\x00\x01\x00".to_vec();
        let webp = b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\0\0\0\x9D\x01\x2A\x00\x01\x00\x01".to_vec();
        assert_eq!(decode_avatar(&url("jpeg", &jpeg)).unwrap(), jpeg);
        assert_eq!(decode_avatar(&url("webp", &webp)).unwrap(), webp);
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\x01\0\0\0\x01\0";
        assert!(decode_avatar(&url("png", png)).is_err());
        assert!(decode_avatar(&url("jpeg", b"<svg onload=x>")).is_err());
        assert!(decode_avatar(&STANDARD.encode(&jpeg)).is_err());
        let huge = [jpeg.as_slice(), &vec![0; 64 * 1024]].concat();
        assert!(decode_avatar(&url("jpeg", &huge)).is_err());
    }

    /// M7: the avatar folder keeps only the current image.
    #[test]
    fn storing_an_avatar_removes_the_older_ones() {
        let root = tempfile::tempdir().unwrap();
        let jpeg = b"\xFF\xD8\xFF\xC0\x00\x11\x08\x01\x00\x01\x00";
        std::fs::write(root.path().join("old.url"), "data:old").unwrap();
        let first = store_avatar(root.path(), b"one").unwrap();
        let second = store_avatar(root.path(), jpeg).unwrap();
        assert_ne!(first, second);
        let mut names = std::fs::read_dir(root.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        names.sort();
        let hex = hex::encode(second);
        assert_eq!(names, [format!("{hex}.bin")]);
        let shown = load_avatar_data_url(root.path(), &hex).unwrap();
        assert!(shown.starts_with("data:image/jpeg;base64,"));
    }
}
