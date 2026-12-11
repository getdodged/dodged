//! TON reads of the launcher: proven liteserver reads (L1,
//! `docs/ton-liteserver-proofs.md`) of the family `dodged-open-1`.
//! Verification, the server pool, the providers and the family description
//! live in `dodged-ton` and run in this process on the async runtime; here
//! are the server list and the record of a `GameKey`; the commands that read
//! live with the modules that own what they show.
//! Signed wallet transactions go out through the same liteservers
//! (`sendMessage`, two waves); TON Center and TonAPI are not read and only stay
//! sequential fallbacks for sending them ([`send`]). No key is here: the wallet
//! signs in `core`.
//!
//! Games are named by their `GameKey`, the account id of their GameSale (§2).
//! The record's `gameId` is shown to people; [`game_key_by_id`] turns one into
//! its GameKey: «Отборочные» go by the last numbers, and the wizard finds the
//! record its `Register` made.

use crate::freshness::unix_now;
use crate::releases::sale;
use anyhow::{anyhow, Context, Result};
use dodged_sdk_proto::ids::GameKey;
use dodged_ton::lite::config::{embedded_liteservers, liteservers, public_liteservers, Network};
pub(crate) use dodged_ton::lite::pool::Freshness;
use dodged_ton::lite::pool::{merge_servers, Adnl, ReadError, TonReader, HEAD_REFRESH};
use dodged_ton::lite::transport::LiteServer;
use dodged_ton::parse_address as parse_addr;
use dodged_ton::providers::{self, Store, WalletInfo};
use dodged_ton::read;
use dodged_ton::Family;
use num_bigint::BigUint;
use serde::Serialize;
#[cfg(test)]
use serde_json::Value;
use std::cell::Cell;
use std::collections::HashMap;
use std::future::Future;
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tauri::async_runtime::Mutex;
use tonlib_core::cell::BagOfCells;
use tonlib_core::TonAddress;

mod licenses;

/// The one network of the launcher: contracts, payments and the wallet
/// balance all read it. The product is mainnet; testnet is only for the
/// tests and for a developer's build with the feature `testnet` (stands,
/// `docs/testnet-state.md`). Nothing else names the network: file names,
/// the support file and the fallback address take it from here. Trust
/// cache and marks are in `state/ton-trust-<net>.json` and
/// `state/ton-reads-<net>.json`.
#[cfg(not(any(test, feature = "testnet")))]
const NETWORK: Network = Network::Mainnet;
#[cfg(any(test, feature = "testnet"))]
const NETWORK: Network = Network::Testnet;
/// [`NETWORK`] as the flag of addresses and of the wallet.
pub(crate) const TESTNET: bool = matches!(NETWORK, Network::Testnet);
/// A developer's testnet build runs where it lies (`setup::portable`) and
/// keeps its own data folder (`dodged-ipc`, feature `testnet`): it never
/// takes the place, the registry entries or the data of an installed
/// mainnet launcher.
pub(crate) const PORTABLE: bool = cfg!(feature = "testnet");
/// The name of the launcher of [`NETWORK`] among the launchers of one user:
/// its value of the start with Windows (`autostart`) and its one instance
/// (the single-instance plugin, `main`). A testnet build beside an installed
/// mainnet launcher neither hands itself over to it nor takes its entry.
pub(crate) const INSTANCE: &str = instance(TESTNET);

const fn instance(testnet: bool) -> &'static str {
    if testnet {
        "DODGED-testnet"
    } else {
        "DODGED"
    }
}

/// An address of [`NETWORK`] as people see it, all 48 characters:
/// bounceable or not (the form a wallet shows of itself). The window gets
/// it ready; it does not encode addresses itself.
pub(crate) fn address_shown(address: &TonAddress, bounceable: bool) -> String {
    address.to_base64_url_flags(!bounceable, TESTNET)
}

/// [`NETWORK`] for file names: `mainnet` or `testnet`. People are told only
/// «TON»: the build has one network.
pub(crate) fn network_name() -> &'static str {
    NETWORK.name()
}

/// The family description of the launcher's network,
/// `spec/families/dodged-open-1/<net>.json` embedded in `dodged-ton`.
pub(crate) fn family() -> &'static Family {
    Family::embedded(NETWORK)
}

/// The GameKey of the record `gameId` of the family (the address formula,
/// §2): «Отборочные» and the search for a new record go by numbers.
/// Everything else names a game by its GameKey.
pub(crate) fn game_key_by_id(game_id: u64) -> Result<GameKey> {
    Ok(GameKey(
        family()
            .game_sale(game_id)?
            .hash_part
            .as_slice()
            .try_into()?,
    ))
}

/// The record a library game belongs to: the network and StoreRoot of the
/// pinned family description and the GameSale the key names. Only such an
/// installation is prepared and launched (the plan of a game operation); a
/// key of another family reads no record of ours (`Store::game`).
pub(crate) fn game_identity(game: GameKey) -> dodged_core::game::GameIdentity {
    dodged_core::game::GameIdentity {
        network: format!("ton-{}", family().network.name()),
        store_root: family().store_root.to_hex(),
        game_sale: sale(game).to_hex(),
    }
}

static READS: OnceLock<Result<Mutex<Store<Adnl>>, String>> = OnceLock::new();
static GATE: Gate = Gate::new();

/// Optional user-supplied liteservers (`global.config.json` format), tried
/// ahead of public servers; local/LAN addresses are allowed, `validator` is
/// ignored (trust root is always the build's).
const USER_LITESERVERS_FILE: &str = "ton-liteservers.json";
/// How often the official `global.config.json` is refreshed in the background.
const CONFIG_REFRESH_AGE: Duration = Duration::from_secs(24 * 3_600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Priority {
    Interactive,
    Background,
}

thread_local! {
    static IN_BACKGROUND: Cell<bool> = const { Cell::new(false) };
}

/// Marks the current thread as a background watcher while `f` runs: every TON
/// read made inside `f` (even with `Freshness::Action`) yields [`GATE`] to
/// waiting interactive actions of the player.
pub(crate) fn in_background<T>(f: impl FnOnce() -> T) -> T {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            IN_BACKGROUND.with(|flag| flag.set(self.0));
        }
    }
    let prev = IN_BACKGROUND.with(|flag| flag.replace(true));
    let _reset = Reset(prev);
    f()
}

pub(crate) fn is_background() -> bool {
    IN_BACKGROUND.with(Cell::get)
}

fn default_priority() -> Priority {
    if is_background() {
        Priority::Background
    } else {
        Priority::Interactive
    }
}

/// Priority gate in front of [`READS`]: background TON reads yield the queue to
/// a waiting interactive action of the player, keeping the single reader lock.
struct Gate {
    state: std::sync::Mutex<GateState>,
    wake: std::sync::Condvar,
}

/// How long background TON reads fast-fail after all liteservers are unreachable.
const OFFLINE_COOLDOWN: Duration = Duration::from_secs(20);

struct GateState {
    busy: bool,
    interactive_waiting: usize,
    offline_until: Option<Instant>,
}

impl Gate {
    const fn new() -> Self {
        Self {
            state: std::sync::Mutex::new(GateState {
                busy: false,
                interactive_waiting: 0,
                offline_until: None,
            }),
            wake: std::sync::Condvar::new(),
        }
    }

    fn is_offline_now(&self) -> bool {
        let s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        s.offline_until.is_some_and(|until| Instant::now() < until)
    }

    fn mark_offline(&self, duration: Duration) {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        s.offline_until = Some(Instant::now() + duration);
    }

    fn clear_offline(&self) {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        s.offline_until = None;
    }

    fn enter(&self, priority: Priority) -> GateGuard<'_> {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(priority, Priority::Interactive) {
            s.interactive_waiting += 1;
            while s.busy {
                s = self
                    .wake
                    .wait(s)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            s.interactive_waiting -= 1;
        } else {
            while s.busy || s.interactive_waiting > 0 {
                s = self
                    .wake
                    .wait(s)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }
        s.busy = true;
        GateGuard(self)
    }
}

struct GateGuard<'a>(&'a Gate);

impl Drop for GateGuard<'_> {
    fn drop(&mut self) {
        let mut s = self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        s.busy = false;
        self.0.wake.notify_all();
    }
}

fn reads() -> Result<&'static Mutex<Store<Adnl>>> {
    READS
        .get_or_init(|| open_reads().map_err(|e| format!("{e:#}")))
        .as_ref()
        .map_err(|e| anyhow!("чтение TON недоступно: {e}"))
}

fn open_reads() -> Result<Mutex<Store<Adnl>>> {
    family().ensure_production_ready()?;
    let state = dodged_core::Paths::state_dir()?;
    let name = NETWORK.name();
    let (priority, public) = servers(&state);
    let reader = TonReader::new(
        NETWORK,
        state.join(format!("ton-trust-{name}.json")),
        public,
        Adnl::default(),
    )
    .with_priority_servers(priority);
    let marks = state.join(format!("ton-reads-{name}.json"));
    Ok(Mutex::new(Store::new(reader, family(), marks)))
}

/// Optional user-supplied liteservers from `state/ton-liteservers.json`
/// (standard `global.config.json` format, validator root ignored, local/LAN
/// allowed, capped at 1 MiB / 64 entries). Absent or invalid file yields empty.
fn user_servers(state: &Path) -> Vec<LiteServer> {
    let path = state.join(USER_LITESERVERS_FILE);
    let Ok(file) = std::fs::File::open(&path) else {
        return Vec::new();
    };
    let mut json = String::new();
    if let Err(error) = file.take(1 << 20).read_to_string(&mut json) {
        eprintln!("state/{USER_LITESERVERS_FILE}: {error:#}");
        return Vec::new();
    }
    match liteservers(&json) {
        Ok(list) => list.into_iter().take(64).collect(),
        Err(error) => {
            eprintln!("state/{USER_LITESERVERS_FILE}: {error:#}");
            Vec::new()
        }
    }
}

/// User priority servers plus embedded snapshot merged with the last downloaded
/// official config. When the saved config is absent, damaged or older than 24 h,
/// a fresh copy is fetched in the background (ton.org, with
/// ton-blockchain.github.io strictly as fallback) and applied to the running
/// reader without restart. Downloaded configs give public-IP servers only; the
/// root of trust is always the build's (§5.4).
fn servers(state: &Path) -> (Vec<LiteServer>, Vec<LiteServer>) {
    let priority = user_servers(state);
    let file = state.join(format!("ton-{}.global.config.json", NETWORK.name()));
    let saved = std::fs::read_to_string(&file)
        .ok()
        .and_then(|json| public_liteservers(&json).ok())
        .unwrap_or_default();
    let needs_refresh = saved.is_empty()
        || std::fs::metadata(&file)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_none_or(|age| age >= CONFIG_REFRESH_AGE);
    if needs_refresh {
        let urls = config_urls(NETWORK);
        std::thread::spawn(move || {
            // If the machine starts offline, retry fetching the official
            // liteserver list with bounded backoff instead of giving up for the
            // rest of the session.
            let backoffs = [
                Duration::from_secs(60),
                Duration::from_secs(300),
                Duration::from_secs(1800),
            ];
            for attempt in 0..=backoffs.len() {
                match download_config(urls, &file) {
                    Ok(fresh) => {
                        let merged = merge_servers(embedded_liteservers(NETWORK), fresh);
                        // Local non-network swap: do not alter `OFFLINE_COOLDOWN`.
                        let _ = block_local(async move {
                            if let Some(Ok(store)) = READS.get() {
                                store.lock().await.reader.set_servers(merged);
                            }
                            Ok(())
                        });
                        return;
                    }
                    Err(error) => {
                        eprintln!("global.config.json: {error:#}");
                        if let Some(&delay) = backoffs.get(attempt) {
                            std::thread::sleep(delay);
                        }
                    }
                }
            }
        });
    }
    (priority, merge_servers(embedded_liteservers(NETWORK), saved))
}

fn config_urls(network: Network) -> [&'static str; 2] {
    match network {
        Network::Mainnet => [
            "https://ton.org/global.config.json",
            "https://ton-blockchain.github.io/global.config.json",
        ],
        Network::Testnet => [
            "https://ton.org/testnet-global.config.json",
            "https://ton-blockchain.github.io/testnet-global.config.json",
        ],
    }
}

fn download_config(urls: [&str; 2], file: &Path) -> Result<Vec<LiteServer>> {
    let mut last_err = anyhow!("список liteserver не загружен");
    for url in urls {
        match fetch_public_config(url) {
            Ok((json, list)) => {
                if let Err(error) = dodged_package::replace_file(file, json.as_bytes()) {
                    eprintln!("state/{}: {error:#}", file.display());
                }
                return Ok(list);
            }
            Err(error) => last_err = error,
        }
    }
    Err(last_err)
}

fn fetch_public_config(url: &str) -> Result<(String, Vec<LiteServer>)> {
    let mut json = String::new();
    crate::work::http()?
        .get(url)
        .timeout(Duration::from_secs(15))
        .send()?
        .error_for_status()?
        .take(1 << 20)
        .read_to_string(&mut json)?;
    let list = public_liteservers(&json)?;
    Ok((json, list))
}

/// True while TON recently proved unreachable across all liteservers.
pub(crate) fn is_offline() -> bool {
    GATE.is_offline_now()
}

/// Clears the offline fast-fail cooldown (e.g. when the user explicitly clicks Retry).
pub(crate) fn clear_offline() {
    GATE.clear_offline();
}

/// Whether `error` represents an unreachable TON network (vs. a contract/proof error).
pub(crate) fn is_offline_error(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| matches!(cause.downcast_ref::<ReadError>(), Some(ReadError::Offline)))
}

/// Runs a purely local runtime operation (e.g. `forget_head`, `set_servers`)
/// without touching `OFFLINE_COOLDOWN` or queuing behind background network reads.
fn block_local<T: Send + 'static>(
    work: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    let _guard = GATE.enter(Priority::Interactive);
    let (tx, rx) = std::sync::mpsc::channel();
    tauri::async_runtime::spawn(async move {
        let _ = tx.send(work.await);
    });
    rx.recv().map_err(|_| anyhow!("операция TON прервана"))?
}

/// Runs a read on the async runtime and waits for it behind [`GATE`]:
/// background reads yield to waiting interactive actions and fast-fail during
/// [`OFFLINE_COOLDOWN`] instead of queuing 30 s × N timeouts when offline.
fn block_with<T: Send + 'static>(
    priority: Priority,
    read: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    if matches!(priority, Priority::Background) && GATE.is_offline_now() {
        return Err(anyhow!(ReadError::Offline));
    }
    let _guard = GATE.enter(priority);
    if matches!(priority, Priority::Background) && GATE.is_offline_now() {
        return Err(anyhow!(ReadError::Offline));
    }
    let (tx, rx) = std::sync::mpsc::channel();
    tauri::async_runtime::spawn(async move {
        let _ = tx.send(read.await);
    });
    let result = rx.recv().map_err(|_| anyhow!("чтение TON прервано"))?;
    match &result {
        Ok(_) => GATE.clear_offline(),
        Err(error) if is_offline_error(error) => GATE.mark_offline(OFFLINE_COOLDOWN),
        Err(_) => {}
    }
    result
}

#[cfg(test)]
fn block<T: Send + 'static>(read: impl Future<Output = Result<T>> + Send + 'static) -> Result<T> {
    block_with(Priority::Interactive, read)
}

fn game_record(game: GameKey, need: Freshness) -> Result<providers::Verified<read::GameState>> {
    let sale = sale(game);
    block_with(default_priority(), async move {
        let mut store = reads()?.lock().await;
        Ok(store.game(&sale, need).await?)
    })
}

/// The configured record of `game`, proven at a head as fresh as `need`,
/// with the time of its block: the one read of «the record and what is set
/// in it». A record whose `Register` has not been followed by its
/// configuration yet is an error with one text.
pub(crate) fn configured(game: GameKey, need: Freshness) -> Result<crate::releases::Read> {
    let read = game_record(game, need)?;
    let game_id = read.value.game_id;
    let record = read.value.mutable;
    Ok(crate::releases::Read {
        game_id,
        record: record.ok_or_else(|| anyhow!("запись №{game_id} ещё не настроена в магазине"))?,
        at: read.gen_utime,
    })
}

/// A configured record on sale and its effective price at the block it was
/// read in (§3.7). Messages name the record by its `gameId`. The testnet
/// stands use it; a payment reads the record itself (`payment`).
#[cfg(test)]
pub(crate) fn listed(game: GameKey, need: Freshness) -> Result<(read::GameMutable, BigUint)> {
    let read = configured(game, need)?;
    anyhow::ensure!(
        read.record.listed,
        "запись №{} снята с продажи",
        read.game_id
    );
    let price = read.record.effective_price(read.at).clone();
    Ok((read.record, price))
}

/// Backend gate for both launching and per-game SDK tickets. `owner` is the
/// launcher's own account, given by the caller, never an address a game or
/// the WebView supplied. A license proven once opens the game without the
/// network from then on (`licenses`); everything else is read with proofs.
pub(crate) fn game_access(game: GameKey, owner: Option<&TonAddress>) -> Result<bool> {
    let state = dodged_core::Paths::state_dir()?;
    licenses::access(&state, &game_identity(game), owner, || {
        read_access(game, owner.cloned()).context(
            "Не удалось подтвердить право запуска в TON. Проверьте сеть и повторите попытку",
        )
    })
}

/// The access rule at a proven head (§3.10, `Store::access`): the effective
/// price of the record, then the license `Receipt(sale, owner, 0)` of a paid
/// game — never catalogue metadata.
fn read_access(game: GameKey, owner: Option<TonAddress>) -> Result<licenses::Access> {
    let sale = sale(game);
    block_with(Priority::Interactive, async move {
        let mut store = reads()?.lock().await;
        Ok(store.access(&sale, owner.as_ref()).await?)
    })
}

pub(crate) fn ensure_game_access(game: GameKey, owner: Option<&TonAddress>) -> Result<()> {
    let allowed = game_access(game, owner)?;
    anyhow::ensure!(allowed, "Для запуска платной игры нужна лицензия этого аккаунта. Купите игру и дождитесь подтверждения оплаты в TON.");
    Ok(())
}

/// Records or clears a library game's proven free-access window from a fresh
/// TON release read (`delivery::note_release`).
pub(crate) fn note_free_read(
    state: &Path,
    game: GameKey,
    record: &read::GameMutable,
    proven_at: u32,
) {
    licenses::note_free_read(
        state,
        &game_identity(game),
        record,
        proven_at,
        family().constants.terms_delay,
    );
}

// ---- DTOs returned to the frontend ----

/// What the testnet stands read of a record without its rules.
#[cfg(test)]
pub struct GameInfo {
    /// The record's number, for people.
    pub game_id: u64,
    /// `ConfigureGame` done: the record has its mutable part.
    pub configured: bool,
    pub listed: bool,
    pub frozen: bool,
    /// The effective price at the block of the read, nanoGRAM.
    pub price: String,
    /// `releaseId` of the current release.
    pub current: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BalanceSnapshot {
    /// nanoGRAM.
    pub balance: String,
    /// `gen_utime` of the block the balance was proven in.
    pub checked_at: u64,
    pub source: String,
}

// ---- blocking implementations ----

#[cfg(test)]
fn game_info_impl(game: GameKey) -> Result<GameInfo> {
    let record = game_record(game, Freshness::Display)?;
    let m = record.value.mutable.as_ref();
    Ok(GameInfo {
        game_id: record.value.game_id,
        configured: m.is_some(),
        listed: m.is_some_and(|m| m.listed),
        frozen: m.is_some_and(|m| m.frozen),
        price: m
            .map(|m| m.effective_price(record.gen_utime).to_string())
            .unwrap_or_default(),
        current: m.and_then(|m| m.current.as_ref()).map(|r| r.release_id),
    })
}

/// The record of a game with its current release, proven at a head of at
/// most 90 s: the source of `manifestHash` for the network download (§7.3)
/// and of the gate and alarm rules (`releases`). A record taken off sale
/// still delivers to the owners of its licenses (§3.8). Tests substitute
/// this function.
pub fn release_record(game: GameKey) -> Result<crate::releases::Read> {
    current_record(game, Freshness::Action)
}

/// [`release_record`] at a head for display (at most 600 s): the cards and
/// pages of the showcase. A purchase, a payment and an install read with
/// [`release_record`].
pub(crate) fn showcase_record(game: GameKey) -> Result<crate::releases::Read> {
    current_record(game, Freshness::Display)
}

fn current_record(game: GameKey, need: Freshness) -> Result<crate::releases::Read> {
    let read = configured(game, need)?;
    anyhow::ensure!(
        read.record.current.is_some(),
        "у записи №{} нет опубликованного релиза",
        read.game_id
    );
    Ok(read)
}

fn root_state() -> Result<read::RootState> {
    Ok(block_with(default_priority(), async {
        let mut store = reads()?.lock().await;
        Ok(store.root(Freshness::Display).await?)
    })?
    .value)
}

/// `gameCount` of the StoreRoot, the next `gameId`: «Отборочные» (`catalog`).
pub(crate) fn game_count() -> Result<u64> {
    Ok(root_state()?.game_count)
}

/// The next read proves a new head: the publisher wizard (`publish`) looks
/// for a message it has just sent.
pub(crate) fn forget_head() -> Result<()> {
    block_local(async {
        reads()?.lock().await.reader.forget_head();
        Ok(())
    })
}

/// Drops the cached head only when it is older than `age`, avoiding redundant
/// head proofs on rapid repeated UI opens/polls.
pub(crate) fn forget_head_older_than(age: Duration) -> Result<()> {
    block_local(async move {
        reads()?.lock().await.reader.forget_head_older_than(age);
        Ok(())
    })
}

/// Proven balance of the managed wallet (raw `0:hex` address) in the network
/// the payments go to. Refreshes the head when older than 20 s (aligned with
/// `Wallet.tsx` TTL) so deposits show up promptly even while showcase watches
/// run on a 10-min cadence.
pub fn balance(address: &str) -> Result<BalanceSnapshot> {
    let wallet = parse_addr(address)?;
    let w = block_with(Priority::Interactive, async move {
        let mut store = reads()?.lock().await;
        store.reader.forget_head_older_than(Duration::from_secs(20));
        Ok(providers::wallet(&mut store.reader, &wallet, Freshness::Display).await?)
    })?;
    Ok(BalanceSnapshot {
        balance: w.value.balance.to_string(),
        checked_at: u64::from(w.gen_utime),
        source: format!("TON, блок {}", w.seqno),
    })
}

/// The proven wallet right before signing — seqno (0: not deployed),
/// `wallet_id`, version — with the shard time it was proven at, the clock
/// the journal of sends compares the expiry of a pending message with.
pub fn wallet_proven(address: &str) -> Result<providers::Verified<WalletInfo>> {
    let wallet = parse_addr(address)?;
    block_with(Priority::Interactive, async move {
        let mut store = reads()?.lock().await;
        // A head cached after the previous send and before its block would
        // show the old seqno and refuse this send as still pending.
        store.reader.forget_head();
        Ok(providers::wallet(&mut store.reader, &wallet, Freshness::Action).await?)
    })
}

/// Sends a signed external message (§5.5): through liteservers first (two
/// waves), then sequentially over TON Center and TonAPI only when no
/// liteserver took it. Returns the message hash (hex); inclusion is read back
/// with proofs.
pub fn send(boc: &[u8]) -> Result<String> {
    let root = BagOfCells::parse(boc)
        .and_then(|b| b.single_root())
        .map_err(|e| anyhow!("external message BoC: {e}"))?;
    let bytes = boc.to_vec();
    let taken = block_local(async move {
        let mut store = reads()?.lock().await;
        Ok(store.reader.broadcast(&bytes).await)
    })?;
    if taken > 0 {
        GATE.clear_offline();
    } else {
        fallback_send_boc(boc).context("ни один liteserver не принял сообщение")?;
    }
    Ok(hex::encode(root.cell_hash().as_slice()))
}

/// Timeout for each sequential HTTP send fallback (fits inside the 60 s
/// `valid_until` budget alongside two 10 s liteserver waves).
const FALLBACK_SEND_TIMEOUT: Duration = Duration::from_secs(10);

/// Sequential HTTP fallback of [`send`] when no liteserver accepted the signed
/// BoC: TON Center first, then TonAPI strictly if TON Center fails. Neither
/// answer proves anything; inclusion is read back with proofs. Never used for
/// unsigned [`send_external`].
fn fallback_send_boc(boc: &[u8]) -> Result<()> {
    use base64::Engine;
    let encoded = base64::engine::general_purpose::STANDARD.encode(boc);
    fallback_send_with(&encoded, toncenter_send_boc, tonapi_send_boc)
}

fn fallback_send_with(
    boc_b64: &str,
    first: impl FnOnce(&str) -> Result<()>,
    second: impl FnOnce(&str) -> Result<()>,
) -> Result<()> {
    let tc_err = match first(boc_b64) {
        Ok(()) => return Ok(()),
        Err(err) => err,
    };
    second(boc_b64).map_err(|ta_err| anyhow!("TON Center: {tc_err:#}; TonAPI: {ta_err:#}"))
}

fn is_duplicate_message(text: &str) -> bool {
    text.to_ascii_lowercase().contains("duplicate message")
}

/// Cleans and truncates a third-party HTTP error body before showing it in the
/// UI or native confirmation dialog (raw responses stay in stderr only).
fn short_gateway_error(body: &str) -> String {
    let clean: String = body
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = String::new();
    for c in clean.chars().take(160) {
        out.push(c);
    }
    if clean.chars().count() > 160 {
        out.push('…');
    }
    out
}

fn toncenter_send_boc(boc_b64: &str) -> Result<()> {
    let resp = crate::work::http_no_redirect()?
        .post(match NETWORK {
            Network::Mainnet => "https://toncenter.com/api/v2/sendBocReturnHash",
            Network::Testnet => "https://testnet.toncenter.com/api/v2/sendBocReturnHash",
        })
        .timeout(FALLBACK_SEND_TIMEOUT)
        .header("Content-Type", "application/json")
        .body(serde_json::json!({ "boc": boc_b64 }).to_string())
        .send()?;
    let status = resp.status();
    let mut body = String::new();
    let _ = resp.take(1 << 20).read_to_string(&mut body);
    if is_duplicate_message(&body) {
        return Ok(());
    }
    if !status.is_success() {
        eprintln!("TON Center sendBoc ({status}): {body}");
        anyhow::bail!(
            "TON Center отклонил сообщение ({status}): {}",
            short_gateway_error(&body)
        );
    }
    let answer: serde_json::Value = serde_json::from_str(&body).context("ответ TON Center")?;
    if answer["ok"].as_bool() == Some(true) {
        return Ok(());
    }
    let detail = answer
        .get("error")
        .and_then(|v| v.as_str())
        .unwrap_or(&body);
    if is_duplicate_message(detail) {
        return Ok(());
    }
    eprintln!("TON Center sendBoc error: {body}");
    anyhow::bail!(
        "TON Center отклонил сообщение: {}",
        short_gateway_error(detail)
    );
}

fn tonapi_send_boc(boc_b64: &str) -> Result<()> {
    let resp = crate::work::http_no_redirect()?
        .post(match NETWORK {
            Network::Mainnet => "https://tonapi.io/v2/blockchain/message",
            Network::Testnet => "https://testnet.tonapi.io/v2/blockchain/message",
        })
        .timeout(FALLBACK_SEND_TIMEOUT)
        .header("Content-Type", "application/json")
        .body(serde_json::json!({ "boc": boc_b64 }).to_string())
        .send()?;
    let status = resp.status();
    if status.is_success() {
        return Ok(());
    }
    let mut body = String::new();
    let _ = resp.take(1 << 20).read_to_string(&mut body);
    if is_duplicate_message(&body) {
        return Ok(());
    }
    eprintln!("TonAPI message ({status}): {body}");
    anyhow::bail!(
        "TonAPI отклонил сообщение ({status}): {}",
        short_gateway_error(&body)
    );
}

// ---- payments: the proven reads of the payment window (`payment`) ----

/// Prices of the purchase budgets (§3.9) from the proven network config.
pub(crate) fn prices() -> Result<dodged_ton::fees::Prices> {
    Ok(block_with(default_priority(), async {
        let mut store = reads()?.lock().await;
        Ok(store.prices(Freshness::Action).await?)
    })?
    .value)
}

/// Proven balance of any account at a head of at most 90 s.
pub(crate) fn proven_balance(address: &TonAddress) -> Result<u128> {
    let address = address.clone();
    block_with(Priority::Interactive, async move {
        let mut store = reads()?.lock().await;
        Ok(store
            .reader
            .account(&address, Freshness::Action)
            .await?
            .balance)
    })
}

/// What the account `address` owes a message that lands within a day of
/// the read, at most (`fees::due_at`): its rent debt and its rent since it
/// was last paid, proven at a head of at most 90 s.
pub(crate) fn rent_due(
    address: &TonAddress,
    prices: &dodged_ton::fees::Prices,
) -> Result<BigUint> {
    let address = address.clone();
    let account = block_with(Priority::Interactive, async move {
        let mut store = reads()?.lock().await;
        Ok(store.reader.account(&address, Freshness::Action).await?)
    })?;
    Ok(dodged_ton::fees::due_at(prices, &account.storage, account.shard_gen_utime))
}

/// The standalone `VipPass` of `wallet` (`Absent` before its first
/// `BuyVip`, `Frozen` when storage debt froze it) proven at a head as
/// fresh as `need`, with the shard time of its block: `until` of its VIP is
/// compared with that time, not with the clock of this computer.
pub(crate) fn vip_pass_at(
    wallet: &TonAddress,
    need: Freshness,
) -> Result<(providers::VipPass, u32)> {
    let wallet = wallet.clone();
    block_with(default_priority(), async move {
        let mut store = reads()?.lock().await;
        let read = store.vip_pass(&wallet, need).await?;
        Ok((read.value, read.gen_utime))
    })
}

/// A standalone `VipPass` read directly by its contract address alongside its
/// proven TON balance and shard block time (used by keepers discovering passes
/// from Treasury `Fee` history).
pub(crate) fn vip_pass_by_address(
    address: &TonAddress,
    need: Freshness,
) -> Result<(providers::VipPass, BigUint, u32)> {
    let address = address.clone();
    block_with(default_priority(), async move {
        let mut store = reads()?.lock().await;
        let read = store.vip_pass_by_address(&address, need).await?;
        let (pass, balance) = read.value;
        Ok((pass, balance, read.gen_utime))
    })
}

/// Hands the external message with `body` to the account `dest` through the
/// liteservers ([`send`] without the fallback): a `Flush` of the UsdRate,
/// `SetNodes` of the Board, or `UpdatePlan` / `Distribute` of `VipPass`, which
/// no wallet signs. Uses `default_priority()` so keeper calls stay `Background`
/// while interactive `support::pay` closing-period `Distribute` runs at
/// `Interactive`.
pub(crate) fn send_external(dest: &TonAddress, body: &tonlib_core::cell::ArcCell) -> Result<()> {
    let boc = dodged_ton::external(dest, body)?;
    let taken = block_with(default_priority(), async move {
        let mut store = reads()?.lock().await;
        let taken = store.reader.broadcast(&boc).await;
        if taken == 0 {
            return Err(anyhow!(ReadError::Offline));
        }
        Ok(taken)
    })
    .map_err(|e| {
        if is_offline_error(&e) {
            anyhow!("ни один liteserver не принял сообщение")
        } else {
            e
        }
    })?;
    let _ = taken;
    Ok(())
}

/// A payout to `address` leaves the family: it is no contract of ours (§3.5).
/// Uses `Freshness::Action` so a recently deployed `VipPass`/`Receipt`/`GameSale`
/// is never mistaken for `Nonexist` on a stale display head.
pub(crate) fn payout_allowed(address: &TonAddress) -> Result<bool> {
    let address = address.clone();
    block_with(default_priority(), async move {
        let mut store = reads()?.lock().await;
        Ok(store.payout_allowed(&address, Freshness::Action).await?)
    })
}

/// A `Fee` transfer proven to have arrived at the Treasury: used by keepers to
/// discover active `VipPass` escrows (`game_id == until > 0`, `key == wallet`)
/// without any central server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IncomingFee {
    pub lt: u64,
    pub time: u32,
    pub amount: u128,
    pub game_id: u64,
    pub key: BigUint,
    pub from: TonAddress,
}

/// Proven `Fee` transfers arriving at `address` not yet covered by `cursor`
/// (up to `limit` transactions, paged 16 per `GATE` acquisition at background
/// priority). Returns `(next_cursor, shard_gen_utime, fees)`. When nothing new
/// arrived and `cursor.rest` is `None`, returns immediately with zero
/// `getTransactions` calls.
pub(crate) fn incoming_fees(
    address: &TonAddress,
    cursor: providers::Cursor,
    limit: usize,
) -> Result<(providers::Cursor, u32, Vec<IncomingFee>)> {
    let addr = address.clone();
    let account = block_with(Priority::Background, async move {
        let mut store = reads()?.lock().await;
        Ok(store.reader.account(&addr, Freshness::Display).await?)
    })?;
    let at = account.shard_gen_utime;
    let cursor = cursor.current(at);
    let after = cursor.after;
    let start = cursor
        .rest
        .map_or(account.last_tx, |rest| Some((rest.lt, rest.hash)));
    let mut next = start.filter(|(lt, _)| *lt > after);
    if next.is_none() {
        return Ok((cursor, at, Vec::new()));
    }
    let cold_cutoff = (after == 0).then(|| {
        let vip = &family().vip;
        at.saturating_sub(vip.term.saturating_add(vip.keeper_grace))
    });
    let mut txs = Vec::new();
    while let Some(from) = next.filter(|_| txs.len() < limit) {
        let count = (limit - txs.len()).min(16) as u32;
        let addr = account.address.clone();
        let page = match block_with(Priority::Background, async move {
            let mut store = reads()?.lock().await;
            Ok(store.reader.transactions(&addr, from, count).await?)
        }) {
            Ok(page) => page,
            Err(err) => {
                // Once we already fetched newer pages, keep partial progress and
                // park `rest` at the failed `from` rather than throwing away
                // everything and stalling cold-start discovery on pruned history.
                if !txs.is_empty()
                    && matches!(
                        err.downcast_ref::<ReadError>(),
                        Some(ReadError::Offline | ReadError::Stale)
                    )
                {
                    break;
                }
                return Err(err);
            }
        };
        let oldest_now = page.last().map(|tx| tx.now);
        next = page.last().map(|tx| tx.prev).filter(|prev| prev.0 > after);
        txs.extend(page.into_iter().filter(|tx| tx.lt > after));
        if let (Some(cutoff), Some(oldest)) = (cold_cutoff, oldest_now) {
            if oldest < cutoff {
                next = None;
                break;
            }
        }
    }
    let newest = (cursor.rest.map(|rest| rest.newest))
        .or(txs.first().map(|tx| tx.lt))
        .unwrap_or(after);
    let last_at = (txs.last().map(|tx| tx.now))
        .or(cursor.rest.map(|rest| rest.at))
        .unwrap_or(at);
    let rest = next.map(|(lt, hash)| providers::Rest {
        lt,
        hash,
        at: last_at,
        newest,
    });
    let new_after = if rest.is_some() { after } else { newest };
    let fees = txs
        .iter()
        .filter_map(|tx| {
            let message = tx.inbound().ok()??;
            let fee = read::parse_fee(&message.body).filter(|_| !message.bounced)?;
            Some(IncomingFee {
                lt: tx.lt,
                time: tx.now,
                amount: message.value,
                game_id: fee.game_id,
                key: fee.key,
                from: message.source,
            })
        })
        .collect();
    Ok((
        providers::Cursor {
            after: new_after,
            rest,
        },
        at,
        fees,
    ))
}

/// A `Share` transfer proven to have arrived at an account: the sum is real,
/// the game, key and role are what its sender wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IncomingShare {
    pub lt: u64,
    pub time: u32,
    /// nanoGRAM.
    pub amount: u128,
    pub game_id: u64,
    /// `Share.key`: receipt key for `Receipt` shares, payer wallet hash for `VipPass` shares.
    pub key: BigUint,
    pub role: u8,
    /// The account the transfer came from.
    pub from: TonAddress,
}

/// The `Share` transfers among the proven transactions of `address` newer than
/// `after` (at most `limit` transactions, paged 16 per `GATE` acquisition so
/// large background scans yield to interactive actions), newest first, together
/// with the newest logical time seen (`after` when none). A bounced message is
/// not income; the sender is not checked.
pub(crate) fn incoming_shares(
    address: &TonAddress,
    after: u64,
    limit: usize,
) -> Result<(u64, Vec<IncomingShare>)> {
    let addr = address.clone();
    let account = block_with(Priority::Background, async move {
        let mut store = reads()?.lock().await;
        Ok(store.reader.account(&addr, Freshness::Display).await?)
    })?;
    let mut txs = Vec::new();
    let mut next = account.last_tx.filter(|(lt, _)| *lt > after);
    while let Some(from) = next.filter(|_| txs.len() < limit) {
        let count = (limit - txs.len()).min(16) as u32;
        let addr = account.address.clone();
        let page = block_with(Priority::Background, async move {
            let mut store = reads()?.lock().await;
            Ok(store.reader.transactions(&addr, from, count).await?)
        })?;
        next = page.last().map(|tx| tx.prev).filter(|prev| prev.0 > after);
        txs.extend(page.into_iter().filter(|tx| tx.lt > after));
    }
    let newest = txs.first().map_or(after, |tx| tx.lt);
    let shares = txs.iter().filter_map(|tx| {
        // A message this parser does not read is not a `Share`.
        let message = tx.inbound().ok()??;
        let share = read::parse_share(&message.body).filter(|_| !message.bounced)?;
        Some(IncomingShare {
            lt: tx.lt,
            time: tx.now,
            amount: message.value,
            game_id: share.game_id,
            key: share.key,
            role: share.role,
            from: message.source,
        })
    });
    Ok((newest, shares.collect()))
}

/// `Receipt(game, owner, key)` is paid (`check_receipt`, §7.3). A receipt
/// read as paid once is remembered in `state` and answers without the
/// network from then on (`licenses`); otherwise `fresh()` decides the read:
/// `Some(true)` at a new head — so a payment just sent shows up —,
/// `Some(false)` at the cached one, `None` none: not paid. `fresh` is asked
/// only before a real read.
pub(crate) fn receipt_paid(
    state: &std::path::Path,
    game: GameKey,
    owner: &TonAddress,
    key: &BigUint,
    fresh: impl FnOnce() -> Option<bool>,
) -> Result<bool> {
    licenses::receipt(state, &game_identity(game), owner, key, || {
        let Some(fresh) = fresh() else {
            return Ok(None);
        };
        let (owner, key, sale) = (owner.clone(), key.clone(), sale(game));
        block_with(default_priority(), async move {
            let mut store = reads()?.lock().await;
            if fresh {
                store.reader.forget_head();
            }
            let receipt = store.receipt(&sale, &owner, &key, Freshness::Action);
            let receipt = receipt.await?;
            Ok(receipt
                .value
                .paid
                .then_some((receipt.seqno, receipt.gen_utime)))
        })
    })
}

/// The license `Receipt(game, owner, 0)` read at a head proven at most
/// [`HEAD_REFRESH`] ago: its address, whether it is paid and whether it
/// gave its one vote. Used directly by purchase and vote (`policy §4`).
pub(crate) fn license(game: GameKey, owner: &TonAddress) -> Result<providers::ReceiptInfo> {
    let (owner, sale) = (owner.clone(), sale(game));
    block_with(Priority::Interactive, async move {
        let mut store = reads()?.lock().await;
        store.reader.forget_head_older_than(HEAD_REFRESH);
        let receipt = store.receipt(&sale, &owner, &BigUint::ZERO, Freshness::Action);
        Ok(receipt.await?.value)
    })
}

/// Window after `game_vote` during which `license_view` proves `voted`
/// synchronously at a fresh head so returning to the game page picks up the
/// confirmed vote without waiting for a 10-min Display head.
const RECENT_VOTE_TTL: Duration = Duration::from_secs(180);
/// Minimum gap between background `voted` refreshes for the same paid game.
const BG_VOTE_REFRESH_EVERY: Duration = Duration::from_secs(60);

static RECENT_VOTES: OnceLock<std::sync::Mutex<HashMap<(GameKey, String), Instant>>> =
    OnceLock::new();
static BG_VOTE_CHECKED: OnceLock<std::sync::Mutex<HashMap<(GameKey, String), Instant>>> =
    OnceLock::new();
static ON_VOTE_CONFIRMED: OnceLock<std::sync::Arc<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Registers a callback invoked when a background vote check proves `voted == true`
/// (`main` dispatches `dodged-refresh` so the open game page updates without reload).
pub(crate) fn on_vote_confirmed(notify: impl Fn() + Send + Sync + 'static) {
    let _ = ON_VOTE_CONFIRMED.set(std::sync::Arc::new(notify));
}

/// Remembers that `owner` just submitted a vote for `game`, so the next
/// `license_view` checks TON freshly instead of returning cached `voted: false`.
pub(crate) fn note_vote_sent(game: GameKey, owner: &TonAddress) {
    let map = RECENT_VOTES.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let mut guard = map
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.retain(|_, at| at.elapsed() < RECENT_VOTE_TTL);
    guard.insert((game, owner.to_hex()), Instant::now());
}

fn has_recent_vote(game: GameKey, owner: &TonAddress) -> bool {
    let Some(map) = RECENT_VOTES.get() else {
        return false;
    };
    let mut guard = map
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.retain(|_, at| at.elapsed() < RECENT_VOTE_TTL);
    guard.contains_key(&(game, owner.to_hex()))
}

fn clear_recent_vote(game: GameKey, owner: &TonAddress) {
    if let Some(map) = RECENT_VOTES.get() {
        let mut guard = map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(&(game, owner.to_hex()));
    }
}

fn spawn_bg_vote_check(
    state: std::path::PathBuf,
    game: GameKey,
    identity: dodged_core::game::GameIdentity,
    sale_addr: TonAddress,
    owner: TonAddress,
) {
    let key = (game, owner.to_hex());
    let map = BG_VOTE_CHECKED.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    {
        let mut guard = map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|_, at| at.elapsed() < BG_VOTE_REFRESH_EVERY);
        if guard.contains_key(&key) {
            return;
        }
        guard.insert(key, Instant::now());
    }
    std::thread::spawn(move || {
        let owner_for_read = owner.clone();
        let read = block_with(Priority::Background, async move {
            let mut store = reads()?.lock().await;
            Ok(store
                .receipt(&sale_addr, &owner_for_read, &BigUint::ZERO, Freshness::Display)
                .await?)
        });
        if let Ok(receipt) = read {
            if receipt.value.paid && receipt.value.voted {
                licenses::remember_vote(&state, &identity, &owner, receipt.seqno, receipt.gen_utime);
                if let Some(notify) = ON_VOTE_CONFIRMED.get() {
                    notify();
                }
            }
        }
    });
}

/// UI license status for the game page (`game_license`): uses `state/licenses.json`
/// for remembered paid/voted status (offline-safe 0 ms Play button, zero reads
/// once `paid && voted`) while remembering any newly proven paid license.
/// Purchase and vote still call [`license`] directly (`policy §4`).
pub(crate) fn license_view(game: GameKey, owner: &TonAddress) -> Result<providers::ReceiptInfo> {
    let state = dodged_core::Paths::state_dir()?;
    let identity = game_identity(game);
    let sale_addr = sale(game);
    let address = family().receipt(&sale_addr, owner, &BigUint::ZERO)?;
    let check_vote_now = has_recent_vote(game, owner);
    let (paid, voted) = licenses::ui_license(
        &state,
        &identity,
        owner,
        check_vote_now,
        || {
            let (owner, sale) = (owner.clone(), sale_addr.clone());
            block_with(Priority::Interactive, async move {
                let mut store = reads()?.lock().await;
                store.reader.forget_head_older_than(HEAD_REFRESH);
                let receipt = store
                    .receipt(&sale, &owner, &BigUint::ZERO, Freshness::Action)
                    .await?;
                Ok((
                    receipt.seqno,
                    receipt.gen_utime,
                    receipt.value.paid,
                    receipt.value.voted,
                ))
            })
        },
        || {
            spawn_bg_vote_check(
                state.clone(),
                game,
                identity.clone(),
                sale_addr.clone(),
                owner.clone(),
            );
        },
    )?;
    if voted {
        clear_recent_vote(game, owner);
    }
    Ok(providers::ReceiptInfo {
        address,
        paid,
        voted,
    })
}

// ---- the UsdRate: prices in dollars (`dodged_ton::usd_rate`, §3.14) ----

/// The UsdRate of the family proven at a head as fresh as `need`: `lastRate`
/// for an estimate, the requests `Flush` may close. The contracts decide
/// nothing by `lastRate`; a payment carries the rate of its own moment.
pub(crate) fn usd_rate(
    need: Freshness,
) -> Result<providers::Verified<dodged_ton::usd_rate::UsdRateState>> {
    block_with(default_priority(), async move {
        let mut store = reads()?.lock().await;
        let family = store.family();
        Ok(dodged_ton::usd_rate::read(&mut store.reader, family, need).await?)
    })
}

/// How long [`shown_rate`] keeps a read, and a failed one.
const SHOWN_RATE_FOR: Duration = Duration::from_secs(600);
const SHOWN_RATE_FAILED_FOR: Duration = Duration::from_secs(60);

/// The kept rate and until when it is kept.
static SHOWN_RATE: std::sync::Mutex<Option<(BigUint, std::time::Instant)>> =
    std::sync::Mutex::new(None);

/// `lastRate` of the UsdRate for the figures «≈ GRAM» of prices in dollars,
/// read with proofs at most every ten minutes; 0 when it is not known (the
/// fallback prices in GRAM then), and a failed read is not tried again for a
/// minute. A payment reads it anew ([`usd_rate`]).
pub(crate) fn shown_rate() -> BigUint {
    let kept = SHOWN_RATE.lock().ok().and_then(|kept| kept.clone());
    let now = std::time::Instant::now();
    if let Some((rate, _)) = kept.filter(|(_, until)| now < *until) {
        return rate;
    }
    let (rate, keep) = match usd_rate(Freshness::Display) {
        Ok(read) => (read.value.last_rate, SHOWN_RATE_FOR),
        Err(error) => {
            eprintln!("the rate of the UsdRate is not read: {error:#}");
            (BigUint::ZERO, SHOWN_RATE_FAILED_FOR)
        }
    };
    if let Ok(mut kept) = SHOWN_RATE.lock() {
        *kept = Some((rate.clone(), now + keep));
    }
    rate
}

/// The price of `record` as the window shows it at `at`: nanoGRAM — of a
/// price in dollars the estimate at [`shown_rate`] — and the price in
/// micro-USD₮, none for a price in GRAM only.
pub(crate) fn shown_price(record: &read::GameMutable, at: u32) -> (String, Option<String>) {
    let usd = record.effective_price_usd(at);
    if *usd == BigUint::ZERO {
        return (record.effective_price(at).to_string(), None);
    }
    let gram = record.price_at(at, &shown_rate());
    (gram.to_string(), Some(usd.to_string()))
}

// ---- the Board: places of records and their nodes (`dodged_ton::board`) ----

/// The last proven read of the Board and its block time ([`last_board`]).
static LAST_BOARD: std::sync::Mutex<Option<(dodged_ton::board::BoardState, u32)>> =
    std::sync::Mutex::new(None);

/// Every place of the Board of the family, the run out ones too, proven at a
/// head for `need`. What stands on the Board is untrusted: the Board checks
/// nothing of it.
fn board_state(need: Freshness) -> Result<providers::Verified<dodged_ton::board::BoardState>> {
    let state = block_with(default_priority(), async move {
        let mut store = reads()?.lock().await;
        let family = store.family();
        Ok::<_, anyhow::Error>(dodged_ton::board::read(&mut store.reader, family, need).await?)
    })?;
    if let Ok(mut last) = LAST_BOARD.lock() {
        *last = Some((state.value.clone(), state.gen_utime));
    }
    Ok(state)
}

/// The last proven read of the Board in this run of the launcher and the
/// time of its block — of the showcase, the start or the keeper; none yet.
pub(crate) fn last_board() -> Option<(dodged_ton::board::BoardState, u32)> {
    LAST_BOARD.lock().ok()?.clone()
}

/// Forgets [`last_board`]: a place was just paid, and the next pass of the
/// keeper reads the Board anew.
pub(crate) fn forget_board() {
    if let Ok(mut last) = LAST_BOARD.lock() {
        *last = None;
    }
}

/// Every place of the Board, the run out ones too (their price is needed),
/// and the time of the proven block, for display. Nothing says what a
/// record is: the reader finds that out from the record itself.
pub(crate) fn board() -> Result<(dodged_ton::board::BoardState, u32)> {
    board_at(Freshness::Display)
}

/// [`board`] at a head proven for `need`.
pub(crate) fn board_at(need: Freshness) -> Result<(dodged_ton::board::BoardState, u32)> {
    let state = board_state(need)?;
    Ok((state.value, state.gen_utime))
}


/// What a place on the Board costs a record (§3.12, §3.14): the estimate at
/// `lastRate` and the ceiling its `Quote` carries. The Board charges the
/// price at the rate of the moment of payment, and the rest comes back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlacePrice {
    pub est: BigUint,
    pub cap: BigUint,
    /// The price without a rate (a `Quote` closed by `Flush` at rate 0):
    /// above `cap` such a payment fails.
    pub fallback: BigUint,
}

impl PlacePrice {
    /// The ceiling of `est` (`dodged_ton::usd_rate::ceiling_under`), never
    /// above what any rate could make of it — the price paid for a place, or
    /// twice the fallback floor `floor_gram` (the corridor of `usdToGram`).
    pub(crate) fn of(est: BigUint, fallback: BigUint, floor_gram: &BigUint) -> Self {
        let top = est.clone().max(floor_gram * 2u8);
        PlacePrice {
            cap: dodged_ton::usd_rate::ceiling_under(&est, &top),
            est,
            fallback,
        }
    }
}

/// What a place for record `game` costs at the proven block at `lastRate`,
/// without the gas (`Board::propose_price`), and when its own place runs out
/// if it is live; `Err` of a price: no place is free.
pub(crate) fn board_price(game: GameKey) -> Result<Result<PlacePrice, BoardBusy>> {
    let state = board_state(Freshness::Display)?;
    let board = &family().board;
    let rate = usd_rate(Freshness::Action)?.value.last_rate;
    let at = |rate: &BigUint| board.propose_price(&state.value, &game.0, state.gen_utime, rate);
    if let (Some(price), Some(fallback)) = (at(&rate), at(&BigUint::ZERO)) {
        return Ok(Ok(PlacePrice::of(price, fallback, &board.prices.floor_gram)));
    }
    let own = state.value.proposals.iter().find(|p| p.record == game.0);
    Ok(Err(match own {
        Some(own) => BoardBusy::Placed(own.expires_at),
        None => BoardBusy::Full(state.value.live(state.gen_utime).proposals.iter().map(|p| p.expires_at).min()),
    }))
}

/// Why a record takes no place on the Board now.
pub(crate) enum BoardBusy {
    /// Its own place is live until then (438).
    Placed(u32),
    /// Every place is live; the first runs out then (433).
    Full(Option<u32>),
}

/// `state/board-nodes.json`: the nodes of the last proven read of the Board,
/// for the next start of the role (policy §5).
const BOARD_NODES_FILE: &str = "board-nodes.json";

#[derive(Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedBoardNodes {
    /// The Board the nodes stood on: a file of another one is not used.
    board: String,
    /// When they were read, by the local clock.
    read_at: u64,
    nodes: Vec<SavedBoardNode>,
}

#[derive(Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedBoardNode {
    addr: std::net::SocketAddr,
    /// When the term of its place runs out.
    expires_at: u32,
}

/// Writes the nodes of the places of `board`, read at `read_at`, into
/// `state`: each address once, at most as many as the Board holds.
fn save_board_nodes(
    state: &Path,
    board: &dodged_ton::board::BoardState,
    read_at: u64,
) -> Result<()> {
    let mut nodes: Vec<SavedBoardNode> = Vec::new();
    for place in &board.proposals {
        for addr in &place.nodes {
            if nodes.len() < dodged_ipc::MAX_BOARD_NODES && nodes.iter().all(|n| n.addr != *addr) {
                nodes.push(SavedBoardNode {
                    addr: *addr,
                    expires_at: place.expires_at,
                });
            }
        }
    }
    let saved = SavedBoardNodes {
        board: family().board.address.to_hex(),
        read_at,
        nodes,
    };
    dodged_core::atomic_json(&state.join(BOARD_NODES_FILE), &saved)
}

/// The saved nodes of the Board whose place has not run out at `now`.
fn saved_board_nodes_at(state: &Path, now: u64) -> Vec<std::net::SocketAddr> {
    let board = &family().board;
    let saved = std::fs::read(state.join(BOARD_NODES_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<SavedBoardNodes>(&bytes).ok())
        .filter(|saved| saved.board == board.address.to_hex());
    let nodes = saved.map(|saved| saved.nodes).unwrap_or_default();
    let live = nodes.iter().filter(|node| u64::from(node.expires_at) > now);
    live.map(|node| node.addr)
        .take(dodged_ipc::MAX_BOARD_NODES)
        .collect()
}

/// The nodes of the Board for `Start` of the role: what the last proven read
/// saved in `state`, without the places whose term has run out since. A file
/// read only: the start of the role never waits for TON. The addresses are
/// untrusted; the role keeps the usable ones and bounds their number.
pub(crate) fn saved_board_nodes(state: &Path) -> Vec<std::net::SocketAddr> {
    saved_board_nodes_at(state, unix_now())
}

/// Persists live Board nodes from an already-proven `BoardState` (e.g. from the
/// showcase refresh) into `state/board-nodes.json`; returns how many live nodes
/// were written (0 on error or empty).
#[cfg(not(test))]
pub(crate) fn persist_board_nodes(board: &dodged_ton::board::BoardState, gen_utime: u32) -> usize {
    let live = board.clone().live(gen_utime);
    let count = live.nodes().len();
    if let Ok(state_dir) = dodged_core::Paths::state_dir() {
        let _ = save_board_nodes(&state_dir, &live, unix_now());
    }
    count
}

/// Reads the Board with proofs and saves the nodes of its live places for
/// the next start of the role; returns how many. `main` runs it in the
/// background at start.
pub(crate) fn refresh_board_nodes() -> Result<usize> {
    let state = board_state(Freshness::Display)?;
    let live = state.value.live(state.gen_utime);
    save_board_nodes(&dodged_core::Paths::state_dir()?, &live, unix_now())?;
    Ok(live.nodes().len())
}

#[cfg(test)]
pub(crate) mod tests;

/// The mainnet path of the product, which the other tests (on testnet) do
/// not take. Only this file names the network, so the tests are here.
#[cfg(test)]
mod mainnet {
    use super::*;

    /// The embedded mainnet description reads and gives the mainnet
    /// StoreRoot; the product starts on it as soon as its Treasury owner
    /// is no longer provisional, and not before.
    #[test]
    fn the_mainnet_family_is_ready_once_its_treasury_is_not_provisional() -> Result<()> {
        let embedded = Family::embedded(Network::Mainnet);
        assert_eq!(embedded.network, Network::Mainnet);
        assert_eq!(embedded.network_id, -239);
        assert_eq!(
            embedded.ensure_production_ready().is_ok(),
            !embedded.treasury_owner_provisional
        );
        let json = include_str!("../../../spec/families/dodged-open-1/mainnet.json");
        let mut file: serde_json::Value = serde_json::from_str(json)?;
        file["treasuryOwnerProvisional"] = true.into();
        let provisional = Family::from_json(Network::Mainnet, &file.to_string())?;
        assert!(provisional.ensure_production_ready().is_err());
        file["treasuryOwnerProvisional"] = false.into();
        let ready = Family::from_json(Network::Mainnet, &file.to_string())?;
        ready.ensure_production_ready()?;
        assert_eq!(ready.store_root, embedded.store_root);
        assert_eq!(ready.treasury, embedded.treasury);
        assert_ne!(embedded.store_root, Family::embedded(Network::Testnet).store_root);
        Ok(())
    }

    /// Mainnet addresses as the launcher writes them carry no testnet flag:
    /// `EQ…` for a contract, `UQ…` for a wallet, also in a `ton://` link.
    #[test]
    fn mainnet_addresses_and_links_carry_no_testnet_flag() -> Result<()> {
        let family = Family::embedded(Network::Mainnet);
        let root = &family.store_root;
        let contract = root.to_base64_url_flags(false, false);
        let wallet = root.to_base64_url_flags(true, false);
        assert!(contract.starts_with("EQ"), "{contract}");
        assert!(wallet.starts_with("UQ"), "{wallet}");
        let body = std::sync::Arc::new(tonlib_core::cell::CellBuilder::new().build()?);
        let link = crate::releases::transfer_link_to(root, 1, &body, false)?;
        assert!(link.starts_with(&format!("ton://transfer/{contract}?amount=1&bin=")), "{link}");
        let test = crate::releases::transfer_link_to(root, 1, &body, true)?;
        assert_ne!(link, test);
        assert!(!test.starts_with("ton://transfer/EQ"), "{test}");
        Ok(())
    }

    #[test]
    fn ton_reads_config_urls_use_official_mirror_as_fallback() {
        let main = config_urls(Network::Mainnet);
        assert_eq!(main[0], "https://ton.org/global.config.json");
        assert_eq!(main[1], "https://ton-blockchain.github.io/global.config.json");
        let test = config_urls(Network::Testnet);
        assert_eq!(test[0], "https://ton.org/testnet-global.config.json");
        assert_eq!(
            test[1],
            "https://ton-blockchain.github.io/testnet-global.config.json"
        );
    }
}
