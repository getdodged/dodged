#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// DODGED is a Windows program: the sandbox of the games, the native windows
// and the WebView2 settings exist there only.
#[cfg(not(windows))]
compile_error!("DODGED is built for Windows only");

// The modules of the application, bottom-up: a module names only those
// above it in this list. The layers and the test that keeps them are in
// `core/tests.rs`; this file is the one place where the modules meet.
mod registry;
mod authenticode;
mod autostart;
mod folder_dialog;
mod freshness;
mod links;
use links::link_take;
mod runtime;
mod setup;
mod nvidia_profile;
mod startup;
mod webview_memory;
mod webview_privacy;
mod rate;
mod work;

mod tray;

mod releases;

mod ton_reads;

mod delivery;
use delivery::*;

mod catalog;
use catalog::*;

mod core;
use crate::core::*;

mod games;
use games::*;
mod income;
use income::*;
mod preferences_commands;
use preferences_commands::*;
use rate::rate_status;
mod publish;
use publish::{
    publish_bind, publish_board_place, publish_choose, publish_collection,
    publish_collection_status, publish_deposit, publish_drafts, publish_forget, publish_pack,
    publish_record_change, publish_record_status, publish_records, publish_register,
    publish_release, publish_reuse_previous, publish_source,
};
use publish::{publish_image, publish_image_data};
mod servers;
use servers::*;
mod sources;
use sources::{sources_changes, sources_folder, sources_pull};
use sources::{sources_diff, sources_file_history, sources_history};
use sources::{change_mark, change_offer, change_offers};
use sources::{sources_file, sources_save, sources_tree};

use dodged_core::Paths;
use serde::Serialize;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use tauri::{Manager, State};

/// What the window learns from main at start: a startup error (elevated run,
/// data folders, WebView2), the version and the managed folders.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ViewState {
    error: Option<String>,
    library_path: Option<String>,
    saves_path: Option<String>,
    app_version: &'static str,
    vip_split: crate::core::VipSplit,
    promo_ready_at: Option<u64>,
    referral_asked: bool,
    referral_code: Option<String>,
    referral_inviter: Option<String>,
    own_referral_code: Option<String>,
    referral_published_peers: u32,
}

const VIP_PROMO_FIRST_DELAY_SECS: u64 = 12 * 3600;
const VIP_PROMO_COOLDOWN_SECS: u64 = 24 * 3600;
const VIP_PROMO_MAX_SHOWS: u32 = 3;

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromoState {
    first_seen_at: u64,
    shown_count: u32,
    last_shown_at: Option<u64>,
}

fn load_promo_state(state_dir: &std::path::Path, now: u64) -> Option<PromoState> {
    let path = state_dir.join("promo.json");
    if let Ok(raw) = std::fs::read_to_string(&path) {
        if let Ok(state) = serde_json::from_str::<PromoState>(&raw) {
            if state.first_seen_at <= now {
                return Some(state);
            }
        }
    }
    // Migrate legacy `state/first-seen` if present.
    let legacy = state_dir
        .join("first-seen")
        .pipe_or_read(now);
    let state = PromoState {
        first_seen_at: legacy.unwrap_or(now),
        shown_count: 0,
        last_shown_at: None,
    };
    if let Ok(json) = serde_json::to_string(&state) {
        let _ = std::fs::write(&path, json);
    }
    Some(state)
}

trait ReadFirstSeen {
    fn pipe_or_read(&self, now: u64) -> Option<u64>;
}

impl ReadFirstSeen for std::path::PathBuf {
    fn pipe_or_read(&self, now: u64) -> Option<u64> {
        let raw = std::fs::read_to_string(self).ok()?;
        let ts = raw.trim().parse::<u64>().ok()?;
        (ts <= now).then_some(ts)
    }
}

/// Returns the Unix timestamp (seconds) when the VIP promo banner may next be
/// shown: at least 12 hours after install, at most once every 24 hours, and
/// `None` permanently once it has been shown 3 times.
fn promo_ready_at(state: &PromoState) -> Option<u64> {
    if state.shown_count >= VIP_PROMO_MAX_SHOWS {
        return None;
    }
    let first = state.first_seen_at.saturating_add(VIP_PROMO_FIRST_DELAY_SECS);
    let cooldown = state
        .last_shown_at
        .map_or(0, |at| at.saturating_add(VIP_PROMO_COOLDOWN_SECS));
    Some(first.max(cooldown))
}

fn mark_promo_seen(state_dir: &std::path::Path, now: u64) -> Option<u64> {
    let mut state = load_promo_state(state_dir, now)?;
    if state.shown_count < VIP_PROMO_MAX_SHOWS {
        state.shown_count = state.shown_count.saturating_add(1);
        state.last_shown_at = Some(now);
        if let Ok(json) = serde_json::to_string(&state) {
            let _ = std::fs::write(state_dir.join("promo.json"), json);
        }
    }
    promo_ready_at(&state)
}

#[derive(Clone)]
struct LauncherState {
    paths: Option<Paths>,
    view: Arc<Mutex<ViewState>>,
}

impl LauncherState {
    fn fail(&self, message: String) {
        if let Ok(mut state) = self.view.lock() {
            state.error = Some(message);
        }
    }
}

#[tauri::command]
fn app_status(state: State<'_, LauncherState>) -> Result<ViewState, String> {
    if let Some(paths) = &state.paths {
        if let Ok(dir) = paths.ensure_state() {
            let payer = crate::core::wallet_address();
            let ref_view = crate::core::referral_view(&dir, payer.as_ref(), crate::ton_reads::family());
            if let Ok(mut view) = state.view.lock() {
                view.referral_asked = ref_view.asked;
                view.referral_code = ref_view.inviter_code;
                view.referral_inviter = ref_view.referrer.clone();
                view.own_referral_code = ref_view.own_code;
                view.referral_published_peers = ref_view.published_peers;
                view.vip_split = crate::core::vip_split_for(ref_view.referrer.is_some());
            }
        }
    }
    state
        .view
        .lock()
        .map(|view| view.clone())
        .map_err(|_| "Состояние приложения недоступно".into())
}

/// Opens a folder the launcher knows in the file explorer; `sources` — the
/// working folder of `game_key` (from `state/changes.json`), or the folder the
/// last save of sources wrote to when `game_key` is omitted.
#[tauri::command]
fn app_open_folder(
    kind: &str,
    game_key: Option<dodged_sdk_proto::ids::GameKey>,
    state: State<'_, LauncherState>,
    sources: State<'_, sources::Sources>,
) -> Result<(), String> {
    if kind == "sources" {
        if let Some(game) = game_key {
            let state_dir =
                dodged_core::Paths::state_dir().map_err(|e| format!("{e:#}"))?;
            let (folder, _) = sources::folder::working(&state_dir, game)
                .ok_or("Рабочей папки нет")?;
            return open_in_shell(folder.as_os_str());
        }
        let saved = sources.saved().ok_or("Исходники ещё не сохранялись")?;
        return open_in_shell(saved.as_os_str());
    }
    let paths = state.paths.as_ref().ok_or("Каталоги недоступны")?;
    let path = match kind {
        "library" => &paths.library,
        "saves" => &paths.saves,
        "data" => &paths.app_data,
        "licenses" => {
            return open_in_shell(runtime::ensure_licenses(&paths.app_data).as_os_str());
        }
        _ => return Err("Неизвестная папка".into()),
    };
    open_in_shell(path.as_os_str())
}

/// Gives `target` to the shell of Windows: a managed folder opens in the
/// file explorer, a page the launcher built itself ([`explorer_page`]) in
/// the browser of the user. Nothing the window wrote is passed here.
fn open_in_shell(target: &std::ffi::OsStr) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let windows = std::env::var_os("SystemRoot").ok_or("Папка Windows не определена")?;
    let explorer = std::path::PathBuf::from(windows).join("explorer.exe");
    let _spawning = dodged_roles::spawn_lock();
    std::process::Command::new(explorer)
        .arg(target)
        .creation_flags(0x08000000)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// The page of the TON explorer for `value`, in the network of the build.
/// `kind` is `address` — an address of TON as the launcher shows one, or the
/// GameKey of a record (the account of its GameSale) — or `transaction`, the
/// 64 hex digits of the hash of a transaction or of a sent message. The page
/// is written from the parsed value, never from its text: a link, a path or
/// any other line is refused.
fn explorer_page(testnet: bool, kind: &str, value: &str) -> Result<String, String> {
    let site = if testnet {
        "https://testnet.tonviewer.com"
    } else {
        "https://tonviewer.com"
    };
    match kind {
        "address" => {
            let address = match dodged_sdk_proto::ids::GameKey::from_hex(value) {
                Some(game) => crate::releases::sale(game),
                None => dodged_ton::parse_address(value)
                    .map_err(|_| "Обозреватель открывает адрес TON, а это не адрес")?,
            };
            let address = address.to_base64_url_flags(false, testnet);
            Ok(format!("{site}/{address}"))
        }
        "transaction" => {
            let hash = dodged_sdk_proto::ids::GameKey::from_hex(value)
                .ok_or("Хеш транзакции — 64 hex-цифры")?;
            Ok(format!("{site}/transaction/{}", hash.to_hex()))
        }
        _ => Err("Обозреватель открывает адрес или транзакцию".into()),
    }
}

/// The button «↗» next to an address or a hash: opens its page of the TON
/// explorer in the browser of the user. The window names only the kind and
/// the value; the page is built here ([`explorer_page`]).
#[tauri::command]
async fn app_open_explorer(kind: String, value: String) -> Result<(), String> {
    let page = explorer_page(crate::ton_reads::TESTNET, &kind, &value)?;
    crate::work::blocking(move || open_in_shell(page.as_ref())).await
}

/// Builds the HTTPS URL for a verified TON (GRAM) purchase/swap provider after
/// validating `address`. No developer API key is required; the URL is built
/// strictly here from known providers.
fn buy_ton_page(_testnet: bool, provider: &str, address: &str) -> Result<String, String> {
    let _ = dodged_ton::parse_address(address).map_err(|_| "Для пополнения нужен адрес TON")?;
    match provider {
        // Paybis: auto-localized fiat card onramp (Visa/Mastercard, Apple/Google Pay) with GRAM (Ton) preselected.
        "paybis" => Ok("https://paybis.com/buy-toncoin/".to_owned()),
        // ChangeNOW: no-KYC crypto swap preselecting 20 USDT (TRC20) -> GRAM (TON).
        "changenow" => Ok(
            "https://changenow.io/exchange?from=usdttrc20&to=ton&amount=20&fiatMode=false"
                .to_owned(),
        ),
        // CryptoBot (@send): Telegram P2P market (SBP, local cards, crypto swap to TON, no KYC).
        "cryptobot" => Ok("https://t.me/send".to_owned()),
        // Telegram Wallet: native TON wallet & P2P market (rubles, cards).
        "wallet" => Ok("https://t.me/wallet".to_owned()),
        // «Другие способы покупки»: the Russian TON community channel listing all ways to buy.
        "more" => Ok("https://t.me/toncoin_rus".to_owned()),
        _ => Err("Неизвестный сервис покупки TON".into()),
    }
}

/// Opens an external TON purchase / onramp page in the user's browser.
#[tauri::command]
async fn app_open_buy_ton(provider: String, address: String) -> Result<(), String> {
    let page = buy_ton_page(crate::ton_reads::TESTNET, &provider, &address)?;
    crate::work::blocking(move || open_in_shell(page.as_ref())).await
}

/// Records that the VIP promo banner was displayed in this session so its
/// 24-hour cooldown and 3-display cap persist across restarts.
#[tauri::command]
fn app_promo_seen(state: State<'_, LauncherState>) -> Result<(), String> {
    let Some(paths) = &state.paths else {
        return Ok(());
    };
    let dir = paths.ensure_state().map_err(|e| format!("{e:#}"))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    let next_ready = mark_promo_seen(&dir, now);
    if let Ok(mut view) = state.view.lock() {
        view.promo_ready_at = next_ready;
    }
    Ok(())
}

/// Saves a 5-digit inviter referral code (resolving its wallet mapping from
/// DODGED's iroh network) or marks the free-game download prompt skipped when
/// `code` is empty or omitted.
#[tauri::command]
async fn set_referral(
    code: Option<String>,
    state: State<'_, LauncherState>,
    delivery: State<'_, Delivery>,
) -> Result<crate::core::ReferralView, String> {
    let paths = state
        .paths
        .clone()
        .ok_or_else(|| "Папка данных лаунчера недоступна.".to_owned())?;
    let view_lock = state.view.clone();
    let delivery = delivery.inner().clone();
    crate::work::blocking(move || {
        let dir = paths.ensure_state().map_err(|e| format!("{e:#}"))?;
        let now = crate::freshness::unix_now();
        let payer = crate::core::wallet_address();
        let family = crate::ton_reads::family();
        let saved = crate::core::save_referral(
            &dir,
            code.as_deref(),
            payer.as_ref(),
            family,
            &delivery,
            now,
        )?;
        if let Ok(mut view) = view_lock.lock() {
            view.referral_asked = saved.asked;
            view.referral_code = saved.inviter_code.clone();
            view.referral_inviter = saved.referrer.clone();
            view.own_referral_code = saved.own_code.clone();
            view.referral_published_peers = saved.published_peers;
            view.vip_split = crate::core::vip_split_for(saved.referrer.is_some());
        }
        Ok::<_, String>(saved)
    })
    .await
}

/// Changes this account's own 5-digit referral code and publishes the signed
/// `code -> wallet` mapping to DODGED's iroh network (revoking the old code).
#[tauri::command]
async fn set_own_referral_code(
    code: String,
    state: State<'_, LauncherState>,
    delivery: State<'_, Delivery>,
) -> Result<crate::core::ReferralView, String> {
    let paths = state
        .paths
        .clone()
        .ok_or_else(|| "Папка данных лаунчера недоступна.".to_owned())?;
    let view_lock = state.view.clone();
    let delivery = delivery.inner().clone();
    crate::work::blocking(move || {
        let dir = paths.ensure_state().map_err(|e| format!("{e:#}"))?;
        let saved = crate::core::change_own_code(&dir, &code, &delivery)?;
        if let Ok(mut view) = view_lock.lock() {
            view.own_referral_code = saved.own_code.clone();
            view.referral_published_peers = saved.published_peers;
        }
        Ok::<_, String>(saved)
    })
    .await
}

/// Why a start with administrator rights is refused; `None` for an ordinary
/// start. `by_choice`: the user asked for the rights («Запуск от имени
/// администратора»). Otherwise every program of this session has them: UAC is
/// off, or this is the built-in Administrator account.
fn elevation_refusal(elevated: bool, by_choice: bool) -> Option<&'static str> {
    match (elevated, by_choice) {
        (false, _) => None,
        (true, true) => Some("Откройте DODGED обычным запуском, без «Запуск от имени администратора». Установщик может требовать UAC; сама игра и загрузчик работают с обычными правами."),
        (true, false) => Some("DODGED не работает с правами администратора, а в этой Windows их получает каждая программа: выключен контроль учётных записей (UAC) или вы вошли как встроенный «Администратор». Включите UAC (Панель управления → Учётные записи пользователей → Изменить параметры контроля учётных записей) и перезагрузите компьютер либо войдите под обычной учётной записью."),
    }
}

/// (elevated, by the user's choice); see [`elevation_refusal`].
fn elevation() -> (bool, bool) {
    unsafe {
        use windows_sys::Win32::{
            Foundation::CloseHandle,
            Security::{
                GetTokenInformation, TokenElevation, TokenElevationType, TokenElevationTypeFull,
                TOKEN_ELEVATION, TOKEN_QUERY,
            },
            System::Threading::{GetCurrentProcess, OpenProcessToken},
        };
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return (true, true);
        }
        let mut elevation: TOKEN_ELEVATION = std::mem::zeroed();
        let mut size = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut _ as *mut _,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        );
        // Full: an elevated token split by UAC. Default: no split token.
        let mut kind = TokenElevationTypeFull;
        GetTokenInformation(
            token,
            TokenElevationType,
            &mut kind as *mut _ as *mut _,
            std::mem::size_of_val(&kind) as u32,
            &mut size,
        );
        CloseHandle(token);
        (
            ok == 0 || elevation.TokenIsElevated != 0,
            kind == TokenElevationTypeFull,
        )
    }
}

/// Gives delivery and the showcase what they need from the modules above
/// them: they name none of them. `paths` are the data folders, where payment
/// keeps the seeder wallet of this node and its journal of providers.
fn wire(
    delivery: &Delivery,
    showcase: &Showcase,
    games: &Games,
    updater: Option<&Updater>,
    paths: Option<&Paths>,
) {
    // What delivery asks the showcase: the display hints of a game.
    let hints = showcase.clone();
    delivery.set_showcase_hints(move |game| hints.metadata(game));
    // Who hears delivery, in this order. Events of the role: the showcase
    // (the updater and the page of a game wait for their objects in
    // delivery itself, `Delivery::fetch_and_wait`).
    let hears = showcase.clone();
    let upd = updater.cloned();
    delivery.listen(move |notice| match notice {
        Notice::Role(event) => {
            catalog::on_event(&hears, event);
            if matches!(event, dodged_ipc::Event::DownloadComplete { .. }) {
                if let Some(upd) = &upd {
                    if upd.should_auto_restart() {
                        upd.trigger_ready();
                    }
                }
            }
        }
        Notice::Cancelled(request_id) => catalog::cancelled(&hears, *request_id),
        Notice::ReleaseRead(game, read) => hears.apply_read(*game, read),
        Notice::GameStopped => {
            crate::core::wake_vip();
            if let Some(upd) = &upd {
                if upd.should_auto_restart() {
                    upd.trigger_ready();
                }
            }
        }
        _ => {}
    });
    // Payment: it asks the showcase which subscribed curators picked a game
    // (the curator of a payment); the role is told the seeder wallet of this
    // node, the providers that sent a release go into the journal of
    // download reports.
    crate::core::set_showcase(showcase.clone());
    // The sweep of the showcase cache keeps the bases of working folders.
    showcase.hold(crate::sources::folder::held);
    if let Some(paths) = paths.cloned() {
        let state = paths.ensure_state().ok();
        delivery.set_seeder_wallet(state.and_then(|state| crate::core::seeder_wallet(&state)));
        delivery.listen(move |notice| {
            if let Notice::Delivered {
                game, providers, ..
            } = notice
            {
                match paths.ensure_state() {
                    Ok(state) => crate::core::record_delivered(&state, *game, providers),
                    Err(error) => eprintln!("providers journal: {error:#}"),
                }
            }
        });
    }
    // A release that may be ready is prepared; a removed game is forgotten.
    let games = games.clone();
    delivery.listen(move |notice| match notice {
        Notice::MayPrepare(game) => games.may_prepare(*game),
        Notice::Removed(game) => games.forget_consent(*game),
        _ => {}
    });
}

/// Opens what lies in the data folders: the library journal of delivery and,
/// next to it, the saved choices of the showcase. Both open once.
fn open_state(delivery: &Delivery, showcase: &Showcase, paths: &Paths) -> Result<(), String> {
    delivery.open_library(paths)?;
    showcase.open(paths)
}

/// Where the pages of the window come from: `devUrl` in development, the
/// files inside the EXE in a build (`tauri.localhost` in WebView2). Tauri
/// picks the same address itself (`manager::get_app_url`, not public): check
/// the two match when tauri is updated.
fn home_page(dev_url: Option<&tauri::Url>, https: bool) -> tauri::Url {
    match dev_url {
        Some(url) if tauri::is_dev() => url.clone(),
        _ if https => tauri::Url::parse("https://tauri.localhost").expect("a fixed address"),
        _ => tauri::Url::parse("http://tauri.localhost").expect("a fixed address"),
    }
}

/// The window opens `url` only on the origin of its `home` page.
fn own_page(home: &tauri::Url, url: &tauri::Url) -> bool {
    url.origin() == home.origin()
}

/// A newer copy may take this one's place: no code of a game runs — a game
/// or its preparer, as the pause counts them — and no native window is open.
fn newer_copy_may_replace(delivery: Option<&Delivery>) -> bool {
    !delivery.map_or(true, Delivery::game_process_alive) && !window_open()
}

fn setup_app(app: &mut tauri::App, background: bool) -> Result<(), Box<dyn std::error::Error>> {
    let (elevated, by_choice) = elevation();
    let setup = match elevation_refusal(elevated, by_choice) {
        Some(refusal) => Err(refusal.to_owned()),
        None => Paths::discover().map_err(|e| format!("{e:#}")),
    };
    let (paths, error) = match setup {
        Ok(paths) => match paths.create() {
            Ok(()) => (Some(paths), None),
            Err(error) => (Some(paths), Some(format!("{error:#}"))),
        },
        Err(error) => (None, Some(error)),
    };
    let privacy_ready = Arc::new(AtomicBool::new(false));
    let wallet = WalletState::new(
        paths.as_ref().map(|paths| paths.app_data.as_path()),
        privacy_ready.clone(),
    );
    let mut library = PreferencesState::new(paths.as_ref().map(|paths| paths.app_data.as_path()));
    // The start with Windows: the entry follows the running EXE, and an
    // account that exists turns it on by default (once, `autostart.rs`).
    let autostart = autostart::Autostart::new(
        paths
            .as_ref()
            .and_then(|paths| paths.ensure_state().ok()),
        setup::portable(),
        crate::ton_reads::INSTANCE,
    );
    autostart.apply(account_exists());
    app.manage(autostart);
    let state_dir = paths.as_ref().and_then(|paths| paths.ensure_state().ok());
    let promo_ready = state_dir.as_deref().and_then(|dir| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs();
        let promo = load_promo_state(dir, now)?;
        promo_ready_at(&promo)
    });
    let ref_view = state_dir
        .as_deref()
        .map(|dir| {
            crate::core::referral_view(
                dir,
                crate::core::wallet_address().as_ref(),
                crate::ton_reads::family(),
            )
        })
        .unwrap_or_default();
    let initial_paths = paths.clone();
    let folder = |path: &std::path::Path| Some(path.display().to_string());
    let state = LauncherState {
        view: Arc::new(Mutex::new(ViewState {
            error,
            library_path: paths.as_ref().and_then(|paths| folder(&paths.library)),
            saves_path: paths.as_ref().and_then(|paths| folder(&paths.saves)),
            app_version: env!("CARGO_PKG_VERSION"),
            vip_split: crate::core::vip_split_for(ref_view.referrer.is_some()),
            promo_ready_at: promo_ready,
            referral_asked: ref_view.asked,
            referral_code: ref_view.inviter_code,
            referral_inviter: ref_view.referrer,
            own_referral_code: ref_view.own_code,
            referral_published_peers: ref_view.published_peers,
        })),
        paths,
    };
    let initial = state.clone();
    app.manage(state);
    app.manage(wallet);
    let delivery = Delivery::default();
    let showcase = Showcase::new(delivery.clone());
    let games = Games::new(delivery.clone());
    // The launcher's own updates (policy §2, §9): objects through the role.
    // Its passes begin when the window has opened (`window_opened`).
    let updates = Updater::launcher(&delivery, &showcase);
    wire(&delivery, &showcase, &games, Some(&updates), initial_paths.as_ref());
    // Releases with `requireSeeding` auto-enable sharing on explicit user click
    // unless sharing is already on.
    let gate_delivery = delivery.clone();
    let gate_prefs = library.service().ok();
    let gate_handle = app.handle().clone();
    delivery.set_seeding_gate(move |auto_enable| {
        if gate_delivery.sharing_requested() {
            return Ok(());
        }
        if !auto_enable {
            return Err(crate::delivery::SEEDING_REQUIRED_DOWNLOAD.to_owned());
        }
        gate_delivery.set_sharing(true)?;
        if let Some(prefs) = &gate_prefs {
            if prefs.set_sharing(true).is_ok() {
                if let Some(window) = gate_handle.get_webview_window("main") {
                    let _ = window.eval("window.dispatchEvent(new Event('dodged-preferences'));");
                }
            }
        }
        Ok(())
    });
    // A saved favorite or mark: the collection publishes it when it
    // publishes itself (policy §6).
    let (told, listed) = (delivery.clone(), showcase.clone());
    library.on_marks_changed(move || publish::marks_changed(&told, &listed));
    // A launched game becomes eligible to enter the user's curator collection;
    // if it was already bookmarked, refresh the UI and auto-publish.
    let launch_prefs = library.service().ok();
    let launch_handle = app.handle().clone();
    let (launch_delivery, launch_showcase) = (delivery.clone(), showcase.clone());
    delivery.listen(move |notice| {
        let delivery::Notice::GameLaunched(game) = notice else {
            return;
        };
        let Some(prefs) = &launch_prefs else {
            return;
        };
        let hex = game.to_hex();
        if let Ok(true) = prefs.record_launched(&hex) {
            if let Some(window) = launch_handle.get_webview_window("main") {
                let _ = window.eval(
                    "window.dispatchEvent(new Event('dodged-preferences'));\
                     window.dispatchEvent(new Event('dodged-collection'));",
                );
            }
            if prefs
                .status()
                .is_ok_and(|saved| saved.favorites.contains(&hex))
            {
                publish::marks_changed(&launch_delivery, &launch_showcase);
            }
        }
    });
    // Restore the journal before public sharing or the catalogue can start
    // the role: its first restore_requests must include installed packs.
    let mut initial_open_failed = false;
    if let Some(paths) = &initial_paths {
        if let Err(message) = open_state(&delivery, &showcase, paths) {
            initial_open_failed = true;
            delivery.role_failed(message);
        }
    }
    if let Ok(saved) = library.status() {
        let _ = delivery.set_limits(
            saved.download_bytes_per_second,
            saved.upload_bytes_per_second,
        );
        let _ = delivery.set_dht_nodes(saved.dht_nodes, false);
        let _ = delivery.set_relays(saved.relays, false);
        delivery.apply_saved_sharing(saved.sharing);
        updates.set_auto(saved.launcher_auto_update);
    } else {
        updates.set_auto(true);
    }
    {
        let handle = app.handle().clone();
        let updater = updates.clone();
        let delivery = delivery.clone();
        let restarting = Arc::new(AtomicBool::new(false));
        updates.on_ready(move || {
            if restarting.swap(true, Ordering::AcqRel) {
                return;
            }
            let (handle, updater, delivery, restarting) = (
                handle.clone(),
                updater.clone(),
                delivery.clone(),
                restarting.clone(),
            );
            std::thread::spawn(move || {
                crate::core::auto_restart_if_ready(&handle, &updater, &delivery);
                restarting.store(false, Ordering::Release);
            });
        });
    }
    showcase.own_wallet(|| crate::core::wallet_address().map(|w| w.to_hex()));
    let has_paths = initial_paths.is_some();
    // The open nodes of the Board, read with proofs in the background and
    // saved for the next start of the role — only needed as a standalone pass
    // on hidden tray startups (visible launches read the Board via `catalog_refresh`).
    if background {
        let board_delivery = delivery.clone();
        std::thread::spawn(move || {
            ton_reads::in_background(|| {
                if let Ok(count) = ton_reads::refresh_board_nodes() {
                    if count > 0 {
                        board_delivery.apply_board_nodes();
                    }
                }
            });
        });
    }
    // Background keeper: flushes timed-out UsdRate quotes and refreshes DHT
    // node lists for this wallet's places on the Board.
    let keeper = delivery.clone();
    std::thread::spawn(move || crate::core::run_keeper(keeper));
    // Own change offers: renewed every 7 days and given to the role.
    let offers = delivery.clone();
    std::thread::spawn(move || crate::core::run_propose(offers));
    // Own 5-digit VIP referral code: signed & replicated on DODGED iroh nodes.
    let referrals = delivery.clone();
    let referral_paths = initial_paths.clone();
    std::thread::spawn(move || crate::core::run_referral_publisher(referral_paths, referrals));
    app.manage(library);
    if let Some(paths) = initial_paths {
        // Unfinished release downloads continue after a launcher restart.
        let (resumed, showcase) = (delivery.clone(), showcase.clone());
        std::thread::spawn(move || {
            let result = if initial_open_failed {
                open_state(&resumed, &showcase, &paths).and_then(|()| {
                    showcase.notify_updated();
                    resumed.resume(&paths)
                })
            } else {
                resumed.resume(&paths)
            };
            if let Err(message) = result {
                resumed.role_failed(message);
            }
        });
    }
    app.manage(updates);
    app.manage(sources::Sources::default());
    app.manage(showcase);
    app.manage(games);
    app.manage(delivery);
    // The JSON dataDirectory field accepts only relative paths. The builder
    // explicitly places this profile in our trusted per-user root instead.
    let config = app
        .config()
        .app
        .windows
        .first()
        .ok_or("Missing main window configuration")?;
    // Started with Windows: no window, the tray icon alone. The window stays
    // on its own pages: another address is not opened in it.
    let work_area = app.primary_monitor().ok().flatten().map(|monitor| {
        let scale = monitor.scale_factor().max(0.5);
        let size = monitor.work_area().size;
        (size.width as f64 / scale, size.height as f64 / scale)
    });
    let min_size = (
        config.min_width.unwrap_or(800.0),
        config.min_height.unwrap_or(620.0),
    );
    let (width, height) = startup_window_size((config.width, config.height), min_size, work_area);
    let home = home_page(app.config().build.dev_url.as_ref(), config.use_https_scheme);
    let mut window = tauri::WebviewWindowBuilder::from_config(app, config)?
        .inner_size(width, height)
        .center()
        .incognito(true)
        .visible(!background)
        .on_navigation(move |url| own_page(&home, url))
        .on_page_load(|window, load| {
            if matches!(load.event(), tauri::webview::PageLoadEvent::Finished) {
                tray::told(&window);
            }
        });
    if background {
        // Set `dodgedShown = false` before page scripts run so hidden tray
        // startups do not trigger an initial burst of polls before `on_page_load`.
        window = window.initialization_script("window.dodgedShown = false;");
    }
    if let Some(paths) = &initial.paths {
        window = window.data_directory(paths.app_data.join("webview"));
        window = window.with_environment(webview_privacy::create_environment(&paths.app_data)?);
    } else {
        let reason = initial
            .view
            .lock()
            .ok()
            .and_then(|view| view.error.clone())
            .unwrap_or_else(|| "DODGED не может открыть защищённый каталог приложения".to_owned());
        return Err(reason.into());
    }
    window.build()?;
    if let Some(paths) = &initial.paths {
        let licenses_root = paths.app_data.clone();
        std::thread::spawn(move || {
            let _ = runtime::ensure_licenses(&licenses_root);
        });
    }
    tray::install(app)?;
    if let Some(window) = app.get_webview_window("main") {
        let emit = |event: &'static str| {
            let window = window.clone();
            let script = format!("window.dispatchEvent(new Event('{event}'));");
            move || {
                let _ = window.eval(&script);
            }
        };
        if let Some(showcase) = app.try_state::<Showcase>() {
            // Coalesce bursts of showcase downloads/reads into at most one
            // WebView `dodged-catalog` dispatch per ~150 ms.
            let catalog_window = window.clone();
            let pending = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            showcase.on_updated(move || {
                if !pending.swap(true, std::sync::atomic::Ordering::AcqRel) {
                    let window = catalog_window.clone();
                    let pending = pending.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(150));
                        pending.store(false, std::sync::atomic::Ordering::Release);
                        let _ = window.eval("window.dispatchEvent(new Event('dodged-catalog'));");
                    });
                }
            });
            showcase.on_preferences_changed(emit("dodged-preferences"));
            if has_paths {
                showcase.watch();
            }
        }
        if let Some(updater) = app.try_state::<Updater>() {
            updater.on_updated(emit("dodged-updater"));
            // Notify after listener registration so early updater events aren't dropped.
            updater.window_opened();
        }
        crate::core::on_vip_updated(emit("dodged-vip"));
        publish::on_collection_updated(emit("dodged-collection"));
        publish::on_preferences_updated(emit("dodged-preferences"));
        ton_reads::on_vote_confirmed(emit("dodged-refresh"));
        let privacy_state = initial.clone();
        let fail_window = window.clone();
        window.with_webview(move |webview| {
            let result = (|| -> windows_core::Result<()> {
                use windows_core::Interface;
                use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2Settings4, ICoreWebView2_13};
                unsafe {
                    let core = webview.controller().CoreWebView2()?;
                    let private_core: ICoreWebView2_13 = core.cast()?;
                    let profile = private_core.Profile()?;
                    let mut is_private = Default::default();
                    profile.IsInPrivateModeEnabled(&mut is_private)?;
                    if !is_private.as_bool() {
                        return Err(windows_core::Error::from_hresult(windows_core::HRESULT(0x80004005u32 as i32)));
                    }
                    let settings = core.Settings()?;
                    let settings: ICoreWebView2Settings4 = settings.cast()?;
                    settings.SetIsPasswordAutosaveEnabled(false)?;
                    settings.SetIsGeneralAutofillEnabled(false)?;
                }
                Ok(())
            })();
            if result.is_ok() {
                privacy_ready.store(true, Ordering::Release);
            } else {
                privacy_state.fail("Кошелёк недоступен: обновите Microsoft Edge WebView2 Runtime и перезапустите DODGED.".into());
                let _ = fail_window.eval("window.dispatchEvent(new Event('dodged-app'));");
            }
        })?;
        let memory_window = window.clone();
        if background {
            webview_memory::update(&memory_window, false);
        }
        window.on_window_event(move |event| {
            if let tauri::WindowEvent::Focused(active) = event {
                webview_memory::update(&memory_window, *active);
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if tray::hide(&memory_window).is_ok() {
                    api.prevent_close();
                }
            }
            if matches!(event, tauri::WindowEvent::Resized(_))
                && memory_window.is_minimized().unwrap_or(false)
            {
                let _ = tray::hide(&memory_window);
            }
        });
    }
    Ok(())
}

/// The identifier the single-instance plugin names its mutex and window by:
/// that of the app with the name of the launcher (`ton_reads::INSTANCE`), so
/// a testnet build and a mainnet launcher of one user are two instances.
fn instance_identifier(app: &str, instance: &str) -> String {
    format!("{app}.{instance}")
}

/// The family of the build and its support file name what the product
/// needs (policy §2): mainnet before its deployment does not start.
fn ready_to_start() -> bool {
    ton_reads::family().ensure_production_ready().is_ok()
        && crate::core::ensure_production_ready().is_ok()
}

fn main() {
    // Before any DLL is loaded by name, in every role (`runtime.rs`).
    if let Err(error) = runtime::system_dlls_only() {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
    runtime::harden_image_loads();
    // Windows 10 and 11 only: an older one gets one sentence.
    if !startup::windows_supported() {
        startup::tell(startup::OLD_WINDOWS);
        return;
    }
    // The one reader of the command line: a start by a link `dodged://`
    // takes nothing else from it (`links.rs`).
    let network = || ton_reads::family().network_id;
    let command_line = links::CommandLine::parse(std::env::args_os().skip(1), network);
    if command_line.net_role {
        if let Err(error) = dodged_net::run_net_role() {
            eprintln!("dodged net role failed: {error:#}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(sid) = command_line.prepare_program_files {
        if let Err(error) = setup::prepare_program_files(&sid) {
            eprintln!("prepare Program Files failed: {error}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(exes) = command_line.nvidia_shader_heap {
        if let Err(error) = nvidia_profile::apply_elevated(&exes) {
            eprintln!("nvidia shader heap setup failed: {error:#}");
            std::process::exit(1);
        }
        return;
    }
    // A build that may not start (mainnet before its deployment: the family
    // or the support file is not ready) says so in one sentence before it
    // installs anything, registers links or lays out files.
    if !ready_to_start() {
        startup::tell(crate::core::NOT_READY);
        std::process::exit(1);
    }
    // A copy outside the install folder installs itself and starts the
    // installed one; `--uninstall` removes it (`setup.rs`). A developer's
    // testnet build is always portable (`ton_reads::PORTABLE`).
    let portable = command_line.portable || ton_reads::PORTABLE;
    if setup::before_start(command_line.uninstall, portable, ton_reads::INSTANCE) {
        return;
    }
    // Before Tauri: the wait after «Перезапустить», `--rollback`, the trial
    // of a new version (policy §2) and `--replace` with nobody to replace.
    if before_tauri(
        command_line.after_update,
        command_line.rollback,
        command_line.replace,
    ) {
        return;
    }
    // One-time migration from `%LOCALAPPDATA%\DODGED` into
    // `C:\Program Files\DODGED` after any earlier launcher copy has exited
    // and before the log, runtime, or stores open.
    setup::migrate_legacy_data();
    if let Ok(root) = dodged_ipc::managed_data_root() {
        startup::attach_stderr_log(&root.join("state").join("launcher.log"));
    }
    // The installed copy is the one that opens links for its user (policy §9)
    // and the one «Установленные приложения» names, with its version.
    let installed = installed_exe();
    if let Err(error) = links::register(links::CLASS_KEY, installed.as_deref()) {
        eprintln!("dodged:// registration: {error}");
    }
    if let Some(exe) = &installed {
        setup::refresh_entry(exe);
    }
    let pending = links::Pending::default();
    if let Some(link) = command_line.link {
        pending.put(link);
    }
    // The WebView2 loader inside the EXE, laid in the data folder and loaded
    // before the first call of WebView2 (`runtime.rs`).
    let prepared = dodged_ipc::managed_data_root()
        .map_err(anyhow::Error::from)
        .and_then(|root| runtime::prepare(&root).map(|()| root));
    let root = match prepared {
        Ok(root) => root,
        Err(error) => {
            startup::report_error(&format!("{error:#}"));
            std::process::exit(1);
        }
    };
    // No WebView2 Runtime: the window cannot open. After «Да» the setup of
    // Microsoft inside the EXE installs it, and the start goes on.
    if !startup::webview_ready(
        || tauri::webview_version().is_ok_and(|version| !version.is_empty()),
        runtime::setup_turn,
        startup::ask,
        || runtime::run_webview_setup(&root),
        startup::tell,
    ) {
        return;
    }
    let mut context = tauri::generate_context!();
    // One instance of each launcher of the user (`ton_reads::INSTANCE`): the
    // single-instance plugin names its mutex and window by the identifier.
    let identifier = instance_identifier(&context.config().identifier, ton_reads::INSTANCE);
    context.config_mut().identifier = identifier;
    let result = tauri::Builder::default()
        .manage(pending)
        // Registered first: a second invocation exits before opening local stores,
        // WebView or a tray icon. Its arguments are not executed or logged: only
        // a link is taken from them, and the window opens the page of its record.
        .plugin(tauri_plugin_single_instance::init(
            move |app, args, _cwd| {
                // A newer copy installs itself in this one's place: the
                // launcher exits, but never under a running game or an open
                // native window (the newer copy then asks the player).
                if links::CommandLine::parse(args.iter().skip(1), network).replace {
                    if newer_copy_may_replace(app.try_state::<Delivery>().as_deref()) {
                        app.exit(0);
                    }
                    return;
                }
                // A link that arrives while the player answers a native
                // window is ignored: nothing takes the focus from the window.
                if window_open() {
                    return;
                }
                tray::show(app);
                if app
                    .state::<links::Pending>()
                    .second_instance(&args, network())
                {
                    links::announce(app);
                }
            },
        ))
        .setup(move |app| {
            if let Err(error) = setup_app(app, command_line.background) {
                startup::report_error(&error.to_string());
                app.handle().exit(1);
            }
            // Tauri panics when a setup hook returns Err. Report our startup
            // failures above, then ask its event loop to exit normally instead.
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_status,
            app_open_folder,
            app_open_explorer,
            app_open_buy_ton,
            app_promo_seen,
            autostart_status,
            set_autostart,
            link_take,
            wallet_status,
            wallet_create,
            wallet_import,
            wallet_paste_phrase,
            wallet_export,
            wallet_begin_backup,
            wallet_confirm_backup,
            wallet_balance,
            wallet_open_profile,
            set_profile,
            preferences_status,
            set_game_favorite,
            set_game_mark,
            set_network_limits,
            set_dht_nodes,
            set_relays,
            preferences_libraries,
            preferences_add_library,
            preferences_remove_library,
            set_install_library,
            sharing_status,
            set_sharing_enabled,
            set_launcher_auto_update,
            game_status,
            game_check_update,
            game_download,
            game_update,
            game_find_sources,
            game_choose_source,
            game_choose_dep_folder,
            game_clear_dep_folder,
            game_prepare,
            game_cancel_prepare,
            game_launch,
            game_stop,
            game_uninstall,
            game_license,
            game_buy,
            game_vote,
            game_pause_download,
            download_cancel,
            release_status,
            release_choose,
            release_guardian_link,
            catalog_status,
            catalog_refresh,
            catalog_more,
            catalog_count_seeders,
            catalog_subscribe,
            catalog_unsubscribe,
            catalog_image,
            catalog_open_page,
            catalog_linked,
            sources_tree,
            sources_file,
            sources_save,
            sources_folder,
            sources_changes,
            sources_pull,
            sources_history,
            sources_diff,
            sources_file_history,
            change_propose,
            change_withdraw,
            change_status,
            change_offers,
            change_offer,
            change_accept,
            change_mark,
            thank,
            support_status,
            rate_status,
            support_pay,
            set_referral,
            set_own_referral_code,
            servers_query,
            payment_status,
            payment_income,
            set_seeder_wallet,
            launcher_update_status,
            launcher_versions,
            launcher_history,
            launcher_refresh,
            launcher_install,
            launcher_restart,
            launcher_rollback,
            launcher_diff,
            launcher_compare_build,
            launcher_check_file,
            publish_drafts,
            publish_choose,
            publish_source,
            publish_pack,
            publish_register,
            publish_bind,
            publish_release,
            publish_reuse_previous,
            publish_forget,
            publish_image,
            publish_image_data,
            publish_records,
            publish_deposit,
            publish_record_status,
            publish_record_change,
            publish_collection_status,
            publish_collection,
            publish_board_place
        ])
        .build(context)
        .map(|app| {
            app.run(|app, event| {
                // The net role is stopped only when the launcher exits.
                if let tauri::RunEvent::Exit = event {
                    let delivery = app.state::<Delivery>();
                    delivery.shutdown_games();
                    let _ = delivery.stop_role();
                    if let Some(showcase) = app.try_state::<Showcase>() {
                        showcase.flush_snapshot();
                    }
                    crate::core::flush_delivered();
                    // A version staged for the automatic update: the next
                    // start runs it.
                    if let Some(updater) = app.try_state::<Updater>() {
                        updater.switch_at_exit();
                    }
                }
            })
        });
    if let Err(error) = result {
        startup::report_error(&error.to_string());
        std::process::exit(1);
    }
}

/// Picks a startup window size proportional to the monitor's logical
/// `work_area`: fills ~88 % of the available height (capped at 1550 px on
/// ultra-large screens) with the configured tall aspect ratio (`wanted.0 / wanted.1`),
/// while keeping a comfortable width floor on 1080p/laptop screens and never
/// exceeding ~92 % of `work_area` so it never hides behind the taskbar.
fn startup_window_size(
    wanted: (f64, f64),
    min: (f64, f64),
    work_area: Option<(f64, f64)>,
) -> (f64, f64) {
    let Some((work_w, work_h)) = work_area else {
        return wanted;
    };
    if work_w <= 0.0 || work_h <= 0.0 {
        return wanted;
    }
    let aspect = if wanted.1 > 0.0 {
        wanted.0 / wanted.1
    } else {
        1440.0 / 1240.0
    };
    let max_h = (work_h * 0.92).floor().max(min.1.min(work_h));
    let max_w = (work_w * 0.92).floor().max(min.0.min(work_w));
    let target_h = (work_h * 0.88)
        .round()
        .min(1550.0)
        .clamp(min.1.min(max_h), max_h);
    let preferred_w = (target_h * aspect)
        .round()
        .max(1200.0_f64.min((work_w * 0.88).floor()));
    let target_w = preferred_w.clamp(min.0.min(max_w), max_w);
    (target_w, target_h)
}

#[cfg(test)]
mod tests {
    use crate::catalog::{self, Showcase};
    use crate::delivery::{test_game, Delivery, Notice};
    use crate::games::{self, Games};
    use crate::releases;
    use dodged_core::Paths;
    use dodged_ipc::{DeliveredBy, Event, Request};
    use std::collections::BTreeSet;
    use std::time::{Duration, Instant};

    /// A testnet build and the mainnet launcher are two instances: neither
    /// hands its start over to the other. The identifier of the app is that
    /// of the release (17.11), not of a development build.
    #[test]
    fn each_launcher_is_its_own_instance() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let app = config["identifier"].as_str().unwrap();
        assert_eq!(app, "app.dodged.launcher");
        let mainnet = super::instance_identifier(app, "DODGED");
        let testnet = super::instance_identifier(app, crate::ton_reads::INSTANCE);
        assert_eq!(crate::ton_reads::INSTANCE, "DODGED-testnet");
        assert_eq!(mainnet, "app.dodged.launcher.DODGED");
        assert_eq!(testnet, "app.dodged.launcher.DODGED-testnet");
        assert_ne!(mainnet, testnet);
    }

    /// The build of the tests (testnet, its support file filled) starts; the
    /// mainnet file before its deployment is refused by the same check
    /// (`core::updater::tests::developer`).
    #[test]
    fn a_build_with_its_family_and_support_file_starts() {
        assert!(super::ready_to_start());
    }

    #[test]
    fn startup_window_size_fits_monitor_work_area() {
        let wanted = (1440.0, 1240.0);
        let min = (800.0, 620.0);
        assert_eq!(super::startup_window_size(wanted, min, None), wanted);
        // 4K @ 100% DPI (work area ~3840x2100) scales up proportionally to cap.
        assert_eq!(
            super::startup_window_size(wanted, min, Some((3840.0, 2100.0))),
            (1800.0, 1550.0)
        );
        // 2560x1440 @ 100% or 4K @ 150% DPI (work area ~2560x1400) keeps tall 1431x1232.
        assert_eq!(
            super::startup_window_size(wanted, min, Some((2560.0, 1400.0))),
            (1431.0, 1232.0)
        );
        // 1920x1080 @ 100% DPI (work area ~1920x1040) scales height cleanly to 88%.
        assert_eq!(
            super::startup_window_size(wanted, min, Some((1920.0, 1040.0))),
            (1200.0, 915.0)
        );
        // 1920x1080 @ 125% DPI (work area ~1536x824) stays proportional above taskbar.
        assert_eq!(
            super::startup_window_size(wanted, min, Some((1536.0, 824.0))),
            (1200.0, 725.0)
        );
        // 1366x768 @ 100% DPI (work area ~1366x728) stays within work area and >= min.
        assert_eq!(
            super::startup_window_size(wanted, min, Some((1366.0, 728.0))),
            (1200.0, 641.0)
        );
    }

    /// M-09: the window opens only the pages of its own origin — `devUrl` in
    /// development, `tauri.localhost` in a build.
    #[test]
    fn the_window_stays_on_its_own_pages() {
        let parse = |text: &str| tauri::Url::parse(text).unwrap();
        let dev = parse("http://127.0.0.1:1420");
        let opens = |home: &tauri::Url, to: &str| super::own_page(home, &parse(to));
        // With `custom-protocol` (a build) `devUrl` is not used.
        let expected = if tauri::is_dev() {
            dev.clone()
        } else {
            parse("http://tauri.localhost")
        };
        assert_eq!(super::home_page(Some(&dev), false), expected);
        let built = super::home_page(None, false);
        assert_eq!(built, parse("http://tauri.localhost"));
        assert_eq!(super::home_page(None, true), parse("https://tauri.localhost"));
        assert!(opens(&dev, "http://127.0.0.1:1420/?mock#/library"));
        assert!(opens(&built, "http://tauri.localhost/index.html#/game/x"));
        for elsewhere in [
            "http://localhost:1420/",
            "http://127.0.0.1:1421/",
            "https://tauri.localhost/",
            "http://tauri.localhost.example.com/",
            "http://tauri.localhost:8080/",
            "http://ipc.localhost/",
            "http://asset.localhost/x.png",
            "file:///C:/Windows/win.ini",
            "about:blank",
            "data:text/html,x",
            "https://example.com/",
        ] {
            assert!(!opens(&built, elsewhere) && !opens(&dev, elsewhere), "{elsewhere}");
        }
    }

    /// A5: with UAC off nobody chose «Запуск от имени администратора», so
    /// the refusal names UAC instead of blaming the way the launcher was
    /// opened.
    #[test]
    fn refusal_of_administrator_rights_names_its_cause() {
        assert_eq!(super::elevation_refusal(false, false), None);
        assert_eq!(super::elevation_refusal(false, true), None);
        let chosen = super::elevation_refusal(true, true).unwrap();
        assert!(chosen.contains("без «Запуск от имени администратора»"));
        let always = super::elevation_refusal(true, false).unwrap();
        assert!(always.contains("UAC") && always.contains("Включите"));
        assert!(!always.contains("обычным запуском"));
    }

    /// The page of the explorer is built from a parsed address or hash, for
    /// the network of the build; nothing else becomes a page.
    #[test]
    fn app_open_explorer_builds_the_page_only_from_an_address_or_a_hash() {
        let page = super::explorer_page;
        let key = "A5".repeat(32);
        let account = dodged_ton::chain0([0xa5; 32]);
        let (test, main) = (
            account.to_base64_url_flags(false, true),
            account.to_base64_url_flags(false, false),
        );
        // The product's network: mainnet, the bounceable form `EQ…`, on
        // tonviewer.com itself.
        assert!(main.starts_with("EQ"), "{main}");
        let product = page(false, "address", &key).unwrap();
        assert!(!product.contains("testnet"), "{product}");
        // An address: the GameKey of a record, the raw form, the friendly
        // form of either kind and of either network — one page of the build.
        let wallet = account.to_base64_url_flags(true, true);
        let raw = format!("0:{}", key.to_lowercase());
        for value in [&key, &key.to_lowercase(), &raw, &test, &main, &wallet] {
            assert_eq!(
                page(true, "address", value),
                Ok(format!("https://testnet.tonviewer.com/{test}")),
                "{value}"
            );
            assert_eq!(
                page(false, "address", value),
                Ok(format!("https://tonviewer.com/{main}")),
                "{value}"
            );
        }
        // A transaction or a sent message: 64 hex digits of either case.
        let hash = key.to_lowercase();
        assert_eq!(
            page(true, "transaction", &key),
            Ok(format!("https://testnet.tonviewer.com/transaction/{hash}"))
        );
        assert_eq!(
            page(false, "transaction", &hash),
            Ok(format!("https://tonviewer.com/transaction/{hash}"))
        );
        // A ready link, a path, a text and a value of the other kind are
        // refused.
        let link = format!("https://tonviewer.com/{main}");
        let longer = format!("{main}/../x");
        let query = format!("{main}?a=1");
        let spaced = format!(" {main}");
        for garbage in [
            "",
            "https://example.com",
            &link,
            &longer,
            &query,
            &spaced,
            "dodged://-3/a5",
            "название игры",
            &key[1..],
            "..",
        ] {
            for kind in ["address", "transaction"] {
                for testnet in [true, false] {
                    assert!(page(testnet, kind, garbage).is_err(), "{kind} {garbage:?}");
                }
            }
        }
        assert!(page(true, "transaction", &test).is_err());
        assert!(page(true, "transaction", &raw).is_err());
        for kind in ["", "url", "Address", "folder"] {
            assert!(page(true, kind, &key).is_err(), "{kind:?}");
        }
    }

    /// The explorer builder validates target kinds/values directly without prompting.
    #[test]
    fn app_open_explorer_validates_target_without_confirmation() -> anyhow::Result<()> {
        let tx = "00".repeat(32);
        assert_eq!(
            super::explorer_page(true, "transaction", &tx).unwrap(),
            format!("https://testnet.tonviewer.com/transaction/{tx}")
        );
        assert!(super::explorer_page(true, "url", "https://example.com").is_err());
        Ok(())
    }

    /// `buy_ton_page` builds fixed HTTPS URLs with TON (GRAM) preselected and
    /// rejects unknown providers or invalid addresses.
    #[test]
    fn buy_ton_page_builds_known_providers_and_rejects_bad_input() -> anyhow::Result<()> {
        let raw = format!("0:{}", "11".repeat(32));

        assert_eq!(
            super::buy_ton_page(false, "paybis", &raw).unwrap(),
            "https://paybis.com/buy-toncoin/"
        );
        assert_eq!(
            super::buy_ton_page(false, "changenow", &raw).unwrap(),
            "https://changenow.io/exchange?from=usdttrc20&to=ton&amount=20&fiatMode=false"
        );
        assert_eq!(
            super::buy_ton_page(false, "cryptobot", &raw).unwrap(),
            "https://t.me/send"
        );
        assert_eq!(
            super::buy_ton_page(false, "wallet", &raw).unwrap(),
            "https://t.me/wallet"
        );
        assert_eq!(
            super::buy_ton_page(true, "more", &raw).unwrap(),
            "https://t.me/toncoin_rus"
        );

        for provider in ["", "simpleswap", "changenow_swap", "moonpay", "url", "Paybis", "ton"] {
            assert!(super::buy_ton_page(false, provider, &raw).is_err(), "{provider:?}");
        }
        for bad_addr in ["", "https://evil.test", "not-an-address"] {
            for provider in ["paybis", "changenow", "cryptobot", "wallet", "more"] {
                assert!(
                    super::buy_ton_page(false, provider, bad_addr).is_err(),
                    "{provider} / {bad_addr:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn promo_cooldown_enforces_12h_start_24h_step_and_max_3_shows() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let t0 = 1_700_000_000u64;
        let initial = super::load_promo_state(dir.path(), t0).unwrap();
        assert_eq!(
            super::promo_ready_at(&initial),
            Some(t0 + super::VIP_PROMO_FIRST_DELAY_SECS)
        );
        // Re-reading at a later time preserves `first_seen_at`.
        let again = super::load_promo_state(dir.path(), t0 + 1_000).unwrap();
        assert_eq!(again.first_seen_at, t0);

        // Show 1 at t0 + 12h -> next allowed after 24h.
        let t1 = t0 + super::VIP_PROMO_FIRST_DELAY_SECS;
        assert_eq!(
            super::mark_promo_seen(dir.path(), t1),
            Some(t1 + super::VIP_PROMO_COOLDOWN_SECS)
        );

        // Show 2 at t1 + 24h -> next allowed after another 24h.
        let t2 = t1 + super::VIP_PROMO_COOLDOWN_SECS;
        assert_eq!(
            super::mark_promo_seen(dir.path(), t2),
            Some(t2 + super::VIP_PROMO_COOLDOWN_SECS)
        );

        // Show 3 at t2 + 24h -> permanently stops showing (`None`).
        let t3 = t2 + super::VIP_PROMO_COOLDOWN_SECS;
        assert_eq!(super::mark_promo_seen(dir.path(), t3), None);
        let final_state = super::load_promo_state(dir.path(), t3 + 100_000).unwrap();
        assert_eq!(super::promo_ready_at(&final_state), None);
        Ok(())
    }

    /// The workers of the tests below end in a moment.
    fn wait(what: &str, done: impl Fn() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(30), "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// `wire` and the showcase: the notices of delivery end its objects, and
    /// delivery gets the display hints of a game.
    #[test]
    fn wire_connects_the_showcase() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let delivery = Delivery::default();
        let pick = test_game(8);
        let (showcase, page) =
            catalog::awaiting_lists(delivery.clone(), &dir.path().join("objects"), pick);
        let games = Games::new(delivery.clone());
        super::wire(&delivery, &showcase, &games, None, None);
        let curator =
            |n: usize, field: &str| catalog::window(&showcase)["curators"][n][field].clone();

        // `Cancelled`: the list the player cancelled is shown as failed.
        delivery.notify(Notice::Cancelled(2));
        assert_eq!(curator(1, "error"), "Загрузка отменена");
        // `Role`: the list that arrived is read and shown...
        delivery.notify(Notice::Role(&Event::DownloadComplete {
            request_id: 1,
            hash: [0; 32],
            total_bytes: 1,
            downloaded_bytes: 1,
            providers_used: 1,
        }));
        assert_eq!(curator(0, "state"), "ready");

        // The display hints: the page the showcase read names the game that
        // delivery puts into the library.
        wait("the page of the pick", || showcase.metadata(pick).is_some());
        let opened = delivery.open_library(&Paths::for_test(dir.path()));
        opened.map_err(anyhow::Error::msg)?;
        let downloaded = delivery.library_mut(|library| {
            library.start_release(pick, page, 1)?;
            std::fs::write(library.pack_path(&[2; 32]), b"pack")?;
            crate::delivery::mark_installed(library, pick, vec![([2; 32], 4)])
        });
        downloaded.map_err(anyhow::Error::msg)?;
        let read = releases::Read {
            game_id: 8,
            record: releases::tests::record(page, 1, 0),
            at: 100,
        };
        let followed = delivery.download_release(pick, |_| Ok(read));
        followed.map_err(anyhow::Error::msg)?;
        let status = serde_json::to_value(delivery.status())?;
        assert_eq!(status["libraryGames"][0]["title"], "Выбранная");
        Ok(())
    }

    /// `wire` and payment, in the data folders it was given: a new process
    /// of the role is told the seeder wallet of the settings, and who sent a
    /// release goes into the journal of download reports.
    #[test]
    fn wire_connects_payment() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = Paths::for_test(dir.path());
        let state = paths.ensure_state()?;
        let wallet = [0x5a; 32];
        let settings = format!(r#"{{"seederWallet":"0:{}"}}"#, hex::encode(wallet));
        std::fs::write(state.join("payment.json"), settings)?;
        let delivery = Delivery::default();
        let (showcase, _) =
            catalog::awaiting_lists(delivery.clone(), &dir.path().join("objects"), test_game(8));
        let games = Games::new(delivery.clone());
        super::wire(&delivery, &showcase, &games, None, Some(&paths));

        let told = delivery.told_at_start();
        assert!(told.contains(&Request::SetTipWallet(Some(wallet))));

        let game = test_game(7);
        let by = DeliveredBy {
            endpoint_id: [0x7e; 32],
            bytes: 1,
            tip_wallet: Some([0x51; 32]),
        };
        delivery.notify(Notice::Delivered {
            game,
            providers: &[by],
        });
        crate::core::flush_delivered();
        let journal = std::fs::read(state.join("payment-providers.json"))?;
        let journal: serde_json::Value = serde_json::from_slice(&journal)?;
        let seeder = &journal["games"][game.to_hex()]["seeders"]["51".repeat(32)];
        assert_eq!(seeder["bytes"], 1);
        assert!(
            seeder["allowed"].is_null(),
            "not checked yet: not in a report"
        );
        Ok(())
    }

    /// `wire` and the games: a release that may be ready is prepared
    /// without a click.
    #[test]
    fn wire_connects_the_games() -> anyhow::Result<()> {
        let delivery = Delivery::default();
        let (temp, games) = games::downloaded_release(delivery.clone())?;
        let showcase = Showcase::new(delivery.clone());
        super::wire(&delivery, &showcase, &games, None, None);

        // `MayPrepare`: the preparation begins by itself and ends well.
        let game = test_game(7);
        let job = || {
            let job = delivery.operation(game).unwrap()?;
            Some((job.active, job.error))
        };
        assert_eq!(job(), None);
        delivery.notify(Notice::MayPrepare(game));
        assert!(job().is_some(), "a downloaded release is not prepared");
        wait("the preparation", || {
            job().is_some_and(|(active, _)| !active)
        });
        assert_eq!(job(), Some((false, None)));

        // `Removed`: the consent of a removed game is not kept.
        let preferences =
            dodged_core::PreferencesService::new(&Paths::for_test(temp.path()).app_data)?;
        let key = hex::encode(game.0);
        preferences.set_consent(&key, &"01".repeat(32), Default::default())?;
        assert!(preferences.has_consent(&key)?);
        delivery.notify(Notice::Removed(game));
        assert!(!preferences.has_consent(&key)?);
        // The worker's cleanup step ends before the directory goes.
        let _serial = delivery.serial().unwrap();
        Ok(())
    }

    /// Names between `open` and the next `]` after it, without quotes.
    fn names(source: &str, open: &str) -> BTreeSet<String> {
        let (_, list) = source.split_once(open).expect("command list");
        let (list, _) = list.split_once(']').expect("end of command list");
        list.split(',')
            .map(|name| name.trim().trim_matches('"').to_owned())
            .filter(|name| !name.is_empty())
            .collect()
    }

    /// A command missing from the ACL is rejected in the built app; a stale
    /// ACL entry allows a command that no longer exists.
    #[test]
    fn acl_lists_exactly_the_registered_commands() {
        let registered = names(include_str!("main.rs"), "generate_handler![");
        let acl = names(include_str!("../build.rs"), "commands(&[");
        assert_eq!(registered, acl, "build.rs AppManifest::commands");
        let capabilities = names(
            include_str!("../capabilities/main.json"),
            "\"permissions\": [",
        )
        .into_iter()
        .filter_map(|name| Some(name.strip_prefix("allow-")?.replace('-', "_")))
        .collect::<BTreeSet<_>>();
        assert_eq!(registered, capabilities, "capabilities/main.json");
        // The reference names each command symmetrically in a table row.
        let reference = include_str!("../../../docs/launcher-commands.md");
        let documented: BTreeSet<String> = reference
            .lines()
            .filter_map(|line| {
                let name = line.strip_prefix("| `")?.split('`').next()?;
                (!name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
                    .then(|| name.to_owned())
            })
            .collect();
        assert_eq!(registered, documented, "docs/launcher-commands.md");
    }
}
