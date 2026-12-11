//! Delivery: how releases reach the library. The state of the role `net` as
//! main sees it, the download queue, following a release from TON to the
//! library, the install handoff and the gate where a release is enabled.
//!
//! The interface changes only the player's intent; `active` and
//! `backend_ready` change only by a typed event of the role.
//!
//! - `role` — the process of the role, the requests and its events;
//! - `downloads` — the download queue;
//! - `release` — following a release: TON → chain → switch;
//! - `install` — packs into the library, removal;
//! - `holds` — the release gate at the library and what a game page shows;
//! - `operations` — who works with the files of a game now;
//! - `showcase`, `publisher` — what the showcase and the publisher wizard
//!   ask of delivery and put into it;
//! - `notices` — what delivery tells the modules above;
//! - `commands` — the commands of sharing and downloads.
//!
//! Delivery names no module above it. What it needs from them comes down:
//! the answers of the showcase, the listeners and the tip wallet are passed
//! by `main` (`set_showcase_hints`, `listen`, `set_seeder_wallet`); the games
//! module drives the operations on a game through the methods of
//! `operations`. The fields of the state are closed to the modules above.

mod commands;
mod downloads;
mod eta;
mod holds;
mod install;
mod notices;
mod operations;
mod publisher;
mod release;
mod role;
mod showcase;
#[cfg(test)]
mod tests;

pub use commands::{
    download_cancel, game_pause_download, game_uninstall, release_guardian_link, sharing_status,
};
pub(crate) use downloads::DownloadProgress;
pub(crate) use holds::{ReleaseChoice, ReleaseView};
pub(crate) use notices::Notice;
pub(crate) use operations::{InstallTrigger, Phase, Step};
pub(crate) use role::humanize_download_error;
#[cfg(test)]
pub(crate) use tests::{mark_installed, sorted, test_game, v3_package};

use crate::releases::Book;
use anyhow::Context;
use dodged_core::{PackLibrary, Paths};
use dodged_ipc::{Limits, Mode, ObjectHash, ObjectSize, Rates, Reachability, Refusal, Request};
use dodged_roles::{RoleError, RoleSupervisor};
use dodged_sdk_proto::ids::GameKey;
use operations::GameOperations;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

/// Message when a download requiring seeding cannot proceed because sharing is
/// off.
pub(crate) const SEEDING_REQUIRED_DOWNLOAD: &str =
    "Для скачивания этой игры нужна включённая раздача.";
/// Message recorded on a cancelled download when the user turns sharing off
/// while downloading a game with mandatory seeding.
pub(crate) const SEEDING_STOPPED_DOWNLOAD: &str =
    "Загрузка остановлена: для этой игры нужна включённая раздача.";
/// Message recorded when a running game with mandatory seeding is stopped
/// because sharing was turned off.
pub(crate) const SEEDING_STOPPED_GAME: &str =
    "Игра остановлена: для неё требуется включённая раздача.";

/// Gate callback wired by `main` to check VIP / auto-enable sharing when a
/// release requires seeding (`auto_enable == true` on explicit user click).
type SeedingGate = Box<dyn Fn(bool) -> Result<(), String> + Send + Sync>;

/// Takes a lock of the delivery state: the one way to take any of them. A
/// thread that panicked under a lock left the state as it stood at that
/// moment; delivery reads on from there, as `gate()` of payment does, and
/// one panic does not close downloads, installs and the role until the
/// launcher restarts.
pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Default)]
struct NetworkSnapshot {
    active: bool,
    backend_ready: bool,
    mode: Option<Mode>,
    reachability: Option<Reachability>,
    peers: u16,
    rates: Rates,
    download_eta: eta::DownloadEta,
    /// `Status.dht_unreachable` of the role, as it reported last.
    dht_unreachable: bool,
    last_error: Option<String>,
    downloads: BTreeMap<u64, DownloadSnapshot>,
    /// Last request id allocated by main; the WebView never chooses one.
    last_request_id: u64,
    /// Manifest requests in flight: request id -> (GameKey, manifestHash).
    manifests: BTreeMap<u64, (GameKey, ObjectHash)>,
    /// Invalidates TON reads started before the user removed this game.
    removals: BTreeMap<GameKey, u64>,
    /// Release roots the role was asked to announce (policy §5): from the
    /// first verified group of a download, the installed releases and what
    /// the launcher's updater shares.
    announced: BTreeSet<ObjectHash>,
}

#[derive(Clone, Copy)]
struct InstallHandoff {
    game: GameKey,
    manifest: ObjectHash,
    removal: u64,
    request_id: Option<u64>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadSnapshot {
    request_id: u64,
    /// The game of the release this object belongs to; none for a catalog index.
    #[serde(rename = "gameKey")]
    game: Option<GameKey>,
    /// BLAKE3 of the object.
    #[serde(rename = "blake3")]
    hash: String,
    state: DownloadState,
    verified_bytes: u64,
    total_bytes: u64,
    downloaded_bytes: u64,
    providers_used: u16,
    peers: u16,
    error: Option<String>,
    /// Main is verifying/committing this game's completed objects locally.
    installing: bool,
    /// Completion receipts remain until main hands this game's objects off.
    /// Otherwise concurrent catalog requests can evict a large release before
    /// the final Complete event has reserved its local worker.
    #[serde(skip)]
    retain_for_install: bool,
    /// Sent again with the same request id after a role restart.
    #[serde(skip)]
    size: ObjectSize,
    /// The release root of the object (a catalog index is its own root),
    /// announced from the first verified group.
    #[serde(skip)]
    root: Option<ObjectHash>,
}

/// State of one object download, as the UI sees it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadState {
    Downloading,
    Paused,
    Completed,
    Failed,
}

struct RoleHandle {
    supervisor: RoleSupervisor,
    stop: Arc<AtomicBool>,
}

impl RoleHandle {
    fn send(&mut self, request: &Request) -> Result<(), RoleError> {
        self.supervisor.send(request)
    }
}

#[derive(Clone, Default)]
pub struct Delivery {
    requested: Arc<AtomicBool>,
    network: Arc<Mutex<NetworkSnapshot>>,
    role: Arc<Mutex<Option<RoleHandle>>>,
    /// The added libraries the running role has stores for, in their order
    /// after the default library's ([`Delivery::role_store`]).
    role_libraries: Arc<Mutex<Vec<std::path::PathBuf>>>,
    /// Installed packs and the release chains in `state/` (§5, §7.3).
    library: Arc<Mutex<Option<PackLibrary>>>,
    /// Serializes release planning, manifest handoff, installation and
    /// removal; an operation on a game holds it for its short transitions
    /// ([`Delivery::serial`]).
    installing: Arc<Mutex<()>>,
    /// Only handoff workers wait here; UI and release transitions stay free
    /// while one worker pins and hashes a shared sealed cache object.
    handoffs: Arc<Mutex<()>>,
    /// Limits from the settings (`PreferencesService`) for `Start`/`SetLimits`.
    limits: Arc<Mutex<Limits>>,
    /// The user's own DHT nodes from the settings, for `Start`.
    dht_nodes: Arc<Mutex<Vec<String>>>,
    /// Board DHT nodes handed to the currently running role at `Start`, so
    /// `apply_board_nodes` restarts once when fresh nodes differ and never loops.
    booted_board_nodes: Arc<Mutex<Vec<SocketAddr>>>,
    /// The user's own relays from the settings, for `Start`.
    relays: Arc<Mutex<Vec<String>>>,
    game_running: Arc<AtomicBool>,
    /// Who works with the files of a game now (`operations`).
    operations: Arc<Mutex<GameOperations>>,
    /// Bumped on commit/operation transitions so unlocked status snapshots retry
    /// cleanly instead of returning torn cross-lock state.
    state_epoch: Arc<AtomicU64>,
    /// `FindServers` waiting for their `ServersFound`, by request id.
    server_lookups: Arc<Mutex<Replies<Vec<SocketAddr>>>>,
    /// `CountSeeders` waiting for their `SeedersCounted`, by request id.
    seeder_counts: Arc<Mutex<Replies<u32>>>,
    /// `FindOffers` waiting for their `OffersFound`, by request id.
    offer_lookups: Arc<Mutex<Replies<Vec<dodged_ipc::FoundOffer>>>>,
    /// `BoardNodes` waiting for their answer: candidates and silent ones.
    board_lookups: Arc<Mutex<Replies<(Vec<SocketAddr>, u16)>>>,
    /// `PublishReferral` waiting for its `ReferralPublished` count.
    referral_publishes: Arc<Mutex<Replies<u32>>>,
    /// `FindReferral` waiting for its `ReferralFound` signed records.
    referral_lookups: Arc<Mutex<Replies<Vec<Vec<u8>>>>>,
    /// `Accept` requests waiting for the answer about each of their objects.
    acceptances: Arc<Mutex<Replies<AcceptAnswer>>>,
    /// Release gate and alarms (policy §2): choices, baselines, last reads.
    releases: Arc<Mutex<Book>>,
    /// Games whose record is being read again for the gate.
    refreshing: Arc<Mutex<BTreeMap<GameKey, std::time::Instant>>>,
    /// Last TON read error per game while checking the release gate, cleared on
    /// the next proven read.
    release_errors: Arc<Mutex<BTreeMap<GameKey, String>>>,
    /// Who hears the notices, in the order `main` registered them.
    listeners: Arc<Mutex<Vec<notices::Listener>>>,
    /// The display hints of the showcase, passed by `main` once.
    showcase: Arc<OnceLock<showcase::Hints>>,
    /// Gate for releases with `payload.requireSeeding`, passed by `main` once.
    seeding_gate: Arc<OnceLock<SeedingGate>>,
    /// Games whose download/update was explicitly started by the user and may
    /// auto-enable sharing if their manifest has `requireSeeding`.
    auto_seed: Arc<Mutex<BTreeSet<GameKey>>>,
    /// The seeder wallet of this node's public record, as it was put last.
    seeder_wallet: Arc<Mutex<Option<[u8; 32]>>>,
    /// What the launcher's updater shares, as it passed it last
    /// ([`Delivery::share_launcher`]).
    launcher: Arc<Mutex<showcase::LauncherShare>>,
    /// Who waits for the end of an object ([`Delivery::fetch_and_wait`]),
    /// by the request id of its fetch.
    awaited: Arc<Mutex<BTreeMap<u64, std::sync::mpsc::Sender<Result<(), String>>>>>,
    /// The own change offers the role gives away, by game
    /// ([`Delivery::give_offers`]).
    offers: Arc<Mutex<BTreeMap<GameKey, Vec<Vec<u8>>>>>,
    /// Requests main sent to the role, for tests without a role process.
    #[cfg(test)]
    sent: Arc<Mutex<Vec<Request>>>,
}

/// The role's answer about one object of an `Accept`: accepted, or why not.
type AcceptAnswer = (ObjectHash, Result<(), Refusal>);

/// Requests to the role that wait for its answer, by the request id main
/// gave them.
struct Replies<T> {
    next: u64,
    waiting: BTreeMap<u64, std::sync::mpsc::Sender<T>>,
}

impl<T> Default for Replies<T> {
    fn default() -> Self {
        Self {
            next: 0,
            waiting: BTreeMap::new(),
        }
    }
}

impl<T> Replies<T> {
    /// A new request id, with `answers` waiting under it.
    fn wait(&mut self, answers: std::sync::mpsc::Sender<T>) -> Result<u64, String> {
        self.next = self
            .next
            .checked_add(1)
            .ok_or("Исчерпан счётчик запросов к сетевой роли")?;
        self.waiting.insert(self.next, answers);
        Ok(self.next)
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallingGame {
    #[serde(rename = "gameKey")]
    pub game: GameKey,
    pub phase: &'static str,
    pub message: String,
    pub completed: u64,
    pub total: Option<u64>,
    pub remaining_seconds: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SharingStatus {
    requested: bool,
    active: bool,
    backend_ready: bool,
    mode: String,
    reachability: String,
    peers: u16,
    download_bytes_per_second: u64,
    download_remaining_seconds: Option<u64>,
    upload_bytes_per_second: u64,
    error: Option<String>,
    /// The role could not enter the DHT: no bootstrap node answers.
    dht_unreachable: bool,
    downloads: Vec<DownloadSnapshot>,
    /// Games undergoing local file verification or installation.
    installing_games: Vec<InstallingGame>,
    /// Games whose current release is installed in the library.
    installed_games: Vec<GameKey>,
    /// Journal-owned cards survive catalogue replacement and offline startup.
    library_games: Vec<LibraryGame>,
    /// Installed games whose update the player started and that is not
    /// switched to yet.
    updating_games: Vec<GameKey>,
    /// Installed games whose record names a newer release: it is offered,
    /// nothing of it is downloaded.
    available_updates: Vec<GameKey>,
    /// Installed games with an active release alarm or frozen record (so
    /// Library «Обновить» opens the game page to show the alarm first).
    alarmed_games: Vec<GameKey>,
    /// Currently running game, if any (lets Library cards show «Остановить»).
    running_game: Option<GameKey>,
    /// A preparation or a game runs: the seed-phrase screens stay closed.
    game_process_alive: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LibraryObject {
    blake3: String,
    size: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LibraryGame {
    #[serde(rename = "gameKey")]
    game: GameKey,
    title: String,
    genre: String,
    price: Option<String>,
    /// A price in dollars, micro-USD₮; none for a price in GRAM only.
    #[serde(skip_serializing_if = "Option::is_none")]
    price_usd: Option<String>,
    asset_notice: Option<dodged_package::AssetNotice>,
    open_source: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    cover: Option<LibraryObject>,
}

impl Delivery {
    fn with_library<T>(
        &self,
        f: impl FnOnce(&mut PackLibrary) -> anyhow::Result<T>,
    ) -> Result<T, String> {
        let mut library = lock(&self.library);
        let library = library
            .as_mut()
            .ok_or_else(|| "Каталог библиотеки недоступен".to_owned())?;
        f(library).map_err(|error| format!("{error:#}"))
    }

    /// The library, to read: its releases, their files and the bound
    /// originals. Only delivery writes its journal.
    pub(crate) fn library<T>(
        &self,
        f: impl FnOnce(&PackLibrary) -> anyhow::Result<T>,
    ) -> Result<T, String> {
        self.with_library(|library| f(library))
    }

    /// The lock of the short transitions of a game: release planning,
    /// manifest handoff, installation, removal and the beginning of an
    /// operation. It is held across a transition, never across the work.
    pub(crate) fn serial(&self) -> Result<MutexGuard<'_, ()>, String> {
        Ok(lock(&self.installing))
    }

    /// Load installed packs before any role can restore its sharing state.
    pub fn open_library(&self, paths: &Paths) -> Result<(), String> {
        let mut library = lock(&self.library);
        if library.is_none() {
            *library = Some(PackLibrary::open(paths).map_err(|error| format!("{error:#}"))?);
            let book = paths
                .ensure_state()
                .map(|state| Book::open(state.join("releases.json")))
                .map_err(|error| format!("{error:#}"))?;
            *lock(&self.releases) = book;
        }
        Ok(())
    }

    /// A game of the library: its record is bound in the journal.
    pub(crate) fn ensure_library_game(&self, game: GameKey) -> Result<(), String> {
        self.with_library(|library| {
            library
                .identity(game)
                .map(|_| ())
                .context("Игра не найдена в библиотеке")
        })
    }

    /// `main` wires the seeding gate once (checks sharing, VIP, and persists
    /// auto-enabled sharing on explicit user downloads).
    pub(crate) fn set_seeding_gate(
        &self,
        gate: impl Fn(bool) -> Result<(), String> + Send + Sync + 'static,
    ) {
        let _ = self.seeding_gate.set(Box::new(gate));
    }

    /// Ensures a release requiring seeding may download now; when `auto_enable`
    /// is true (explicit user download/update click), turns sharing on unless
    /// VIP already covers it.
    pub(crate) fn check_seeding_gate(&self, auto_enable: bool) -> Result<(), String> {
        if self.sharing_requested() {
            return Ok(());
        }
        if let Some(gate) = self.seeding_gate.get() {
            return gate(auto_enable);
        }
        if auto_enable {
            return self.set_sharing(true);
        }
        Err(SEEDING_REQUIRED_DOWNLOAD.to_owned())
    }

    /// Whether the verified release manifest `manifest` currently on disk
    /// requires active seeding (`payload.requireSeeding`).
    pub(super) fn manifest_requires_seeding(&self, manifest: &dodged_package::Hash) -> bool {
        let stores = self.pack_stores();
        dodged_core::game::read_manifest(&stores, manifest)
            .is_ok_and(|(manifest, _)| manifest.require_seeding())
    }
}
