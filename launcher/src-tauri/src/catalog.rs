//! The showcase of the reference launcher (policy §6): curator subscriptions
//! (link, QR text, file), their records and lists read with proofs, the
//! mark «flagged», «Отборочные» and copies. The
//! rules are in [`rules`]; here are the state, the reads and the commands.
//!
//! What the showcase reads does not grow with the number of records: the
//! StoreRoot, the records of the subscribed curators (≤ 20) and their lists,
//! the Board and the records standing on it (≤ 10, «Доска кураторов»),
//! and for each card its own GameSale and root — the picks of the lists and
//! at most the last 200 numbers (`rules::FRESH_WINDOW`), loaded by scrolling
//! in pages. Objects come from the
//! net role like release roots (policy §2). A restart shows the lists the
//! subscriptions showed last before any read; while the launcher runs, their
//! records are read again every ten minutes ([`Showcase::watch`]).
//!
//! The showcase stands on delivery: it fetches, cancels and removes its
//! objects there and gives it the display hints of library games. What it
//! downloaded leaves the role's cache by the one rule of [`cache`]. What delivery asks
//! back — the hints of one game ([`Showcase::metadata`]) — and the notices of
//! the role are wired by `main`: the showcase names no module above it.

mod cache;
mod commands;
mod linked;
mod picture;
mod reads;
mod rules;
mod snapshot;
#[cfg(test)]
mod tests;
mod text;
mod view;

pub(crate) use picture::{data_url, Picture};
pub use commands::{
    catalog_count_seeders, catalog_image, catalog_more, catalog_open_page, catalog_refresh,
};
pub use commands::{catalog_status, catalog_subscribe, catalog_unsubscribe};
pub use linked::catalog_linked;
pub(crate) use reads::PAGE_SCREENSHOTS;
pub use reads::{cancelled, on_event};
pub use rules::{check_curator, curator_terms, game_address};
#[cfg(test)]
pub(crate) use tests::{awaiting_lists, window};
pub(crate) use text::{
    fails, nameless, record_tag, refused, requirements_refused, text_shown,
};
pub use view::BoardOffer;

use crate::delivery::Delivery;
use crate::releases;
use anyhow::Result;
use dodged_package::{CuratorList, Hash, Manifest, ObjectRef};
use dodged_sdk_proto::ids::GameKey;
use dodged_ton::board::BoardState;
use rules::{verdict, Subscribed, Verdict};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use text::PageText;

/// The showcase as the application holds it (a Tauri state): its own state
/// and the delivery its objects come through.
#[derive(Clone)]
pub struct Showcase {
    catalog: Arc<Mutex<Catalog>>,
    delivery: Delivery,
    /// Serializes `state/showcase-snapshot.json` writes outside `catalog` lock.
    snapshot_writer: Arc<Mutex<()>>,
}

/// While the launcher runs, the records of the subscribed curators are read
/// again this often ([`Showcase::watch`]), aligned with `releases::WATCH` and
/// `Freshness::Display` (10 min).
const WATCH: Duration = Duration::from_secs(600);

impl Showcase {
    pub fn new(delivery: Delivery) -> Self {
        Self {
            catalog: Arc::new(Mutex::new(Catalog::default())),
            delivery,
            snapshot_writer: Arc::new(Mutex::new(())),
        }
    }

    /// Flushes any pending debounced showcase snapshot and cache journal on exit.
    pub fn flush_snapshot(&self) {
        snapshot::flush(self);
        self.locked().cache.save(true);
    }

    /// All sealed-object stores managed by delivery (default store first, then
    /// additional libraries).
    pub(crate) fn pack_stores(&self) -> Vec<PathBuf> {
        self.delivery.pack_stores()
    }

    /// Reads the records of the subscribed curators every [`WATCH`] while the
    /// launcher runs (policy §2), expiring timed-out fetches on each pass and
    /// refreshing Board / «Отборочные» / stale cards every second tick (~20 min).
    /// Sleeps first so startup does not duplicate the initial `catalog_refresh`
    /// triggered when the window opens; `main` starts it once after `on_updated`
    /// is wired.
    pub fn watch(&self) {
        let state = self.clone();
        std::thread::spawn(move || {
            let mut tick: u64 = 0;
            loop {
                std::thread::sleep(WATCH + crate::work::jitter(30));
                reads::expire(&state);
                if !state.locked().refreshing {
                    if tick % 2 == 1 {
                        commands::spawn_refresh(&state);
                    } else {
                        crate::ton_reads::in_background(|| {
                            reads::read_curators(&state);
                            reads::share_lists(&state);
                        });
                        state.notify_updated();
                    }
                }
                tick = tick.wrapping_add(1);
            }
        });
    }

    /// Registers a callback fired whenever background catalog reads or
    /// downloads update the showcase state (`main` dispatches `dodged-catalog`).
    pub fn on_updated(&self, notify: impl Fn() + Send + Sync + 'static) {
        self.locked().on_updated = Some(Arc::new(notify));
    }

    /// Registers a callback fired when `tidy` removes outdated favorites/marks
    /// from `preferences.json` (`main` dispatches `dodged-preferences`).
    pub fn on_preferences_changed(&self, notify: impl Fn() + Send + Sync + 'static) {
        self.locked().on_preferences_changed = Some(Arc::new(notify));
    }

    /// Supplies the launcher's current wallet hex (from `main`) so `CuratorView`
    /// can mark the user's own curator records without violating layer rules.
    pub fn own_wallet(&self, wallet: impl Fn() -> Option<String> + Send + Sync + 'static) {
        self.locked().own_wallet = Some(Arc::new(wallet));
    }

    pub(crate) fn notify_updated(&self) {
        let notify = self.locked().on_updated.clone();
        if let Some(notify) = notify {
            notify();
        }
    }

    fn notify_preferences_changed(&self) {
        let notify = self.locked().on_preferences_changed.clone();
        if let Some(notify) = notify {
            notify();
        }
    }

    /// Counts the seeders of the shown releases of `games` (policy §6: the
    /// page of one game orders its builds by them), all at once, each
    /// [`SEEDERS_FRESH`] at most; a count that failed stays unknown.
    pub fn count_seeders(&self, games: &[GameKey]) {
        let roots: BTreeSet<Hash> = {
            let c = self.locked();
            let stale = |root: &Hash| c.seeders.get(root).is_none_or(|(_, at)| at.elapsed() > SEEDERS_FRESH);
            (games.iter())
                .filter_map(|game| c.cards.get(game)?.root)
                .filter(stale)
                .collect()
        };
        let counted: Vec<(Hash, u32)> = std::thread::scope(|scope| {
            let counts: Vec<_> = (roots.into_iter())
                .map(|root| scope.spawn(move || Some((root, self.delivery.count_seeders(root).ok()?))))
                .collect();
            counts.into_iter().filter_map(|count| count.join().ok().flatten()).collect()
        });
        let mut c = self.locked();
        for (root, seeders) in counted {
            c.seeders.insert(root, (seeders, Instant::now()));
        }
    }

    /// The state. A panic of another thread under the lock leaves the state
    /// as that thread left it: it is read on, not refused for good.
    fn locked(&self) -> MutexGuard<'_, Catalog> {
        self.catalog.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Loads the saved choices from `state/curators.json`, once: `main`
    /// calls it after the library of `delivery` is open. The lists the
    /// curators showed last are read from the role's cache at once.
    pub fn open(&self, paths: &dodged_core::Paths) -> Result<(), String> {
        let mut catalog = self.locked();
        if catalog.path.is_some() {
            return Ok(());
        }
        let state = paths.ensure_state().map_err(|e| format!("{e:#}"))?;
        let path = state.join("curators.json");
        let network = crate::ton_reads::family().network_id;
        catalog.saved = match dodged_core::load_json::<Saved>(&path) {
            Some(saved) if saved.network_id == Some(network) => saved,
            // The choices of another network (a testnet build before, or a
            // file without the network) start empty.
            _ => Saved::default(),
        };
        catalog.saved.network_id = Some(network);
        catalog.path = Some(path);
        catalog.cache = cache::Journal::open(state.join("showcase-cache.json"));
        let snapshot_path = state.join("showcase-snapshot.json");
        drop(catalog);
        snapshot::load(self, snapshot_path);
        reads::share_lists(self);
        Ok(())
    }

    /// For delivery: the display hints a library game keeps.
    pub fn metadata(&self, game: GameKey) -> Option<dodged_core::GameMetadata> {
        self.locked().metadata(game)
    }

    /// The card of `game` in a list this launcher publishes (policy §8):
    /// `Some((title, cover))` once a verified manifest of `game` is loaded
    /// (`title` is empty when its page text failed the filter — callers must
    /// not fall back to an unfiltered source), or `None` while no verified page
    /// has arrived in the showcase yet.
    pub(crate) fn pick_card(&self, game: GameKey) -> Option<(String, Option<ObjectRef>)> {
        let catalog = self.locked();
        let card = catalog.cards.get(&game)?;
        let manifest = card.manifest.as_ref()?;
        let title = catalog.page_text(game).flatten().map(|text| text.title);
        Some((title.unwrap_or_default(), manifest.page.cover))
    }

    /// The subscribed curators whose shown list picks `game`, each with its
    /// one name (policy §6): who the curator's part of a payment for `game`
    /// may go to.
    pub(crate) fn curators_of(&self, game: GameKey) -> Vec<(GameKey, String, usize)> {
        let catalog = self.live();
        let now = crate::freshness::unix_now();
        let picks = |key: &GameKey| {
            let list = catalog.curators.get(key).and_then(|c| c.list.as_ref());
            let picked = |(_, l): &(Hash, CuratorList)| l.picks.iter().any(|p| p.game == game.0);
            list.is_some_and(picked)
        };
        (catalog.subscribed().iter())
            .filter(|key| picks(key))
            .map(|key| (*key, catalog.curator_shown(*key).0, catalog.shown_count(*key, now)))
            .collect()
    }

    /// The catalog with what delivery says now of the installed games and
    /// of the network (`rules::alive`).
    fn live(&self) -> MutexGuard<'_, Catalog> {
        let installed = self.delivery.installed_games();
        let offline = self.delivery.dht_unreachable();
        let mut catalog = self.locked();
        catalog.installed = installed;
        catalog.offline = offline;
        catalog
    }

    /// Takes off this computer the favorites and the marks «flagged» of
    /// games that left the showcase (policy §6): a delisted record, a
    /// record whose page is not a game's, or one whose seeders are gone
    /// ([`rules::unseeded`]: 30 days for a favorite, 90 for a mark). An
    /// installed game keeps its favorite. Only what the showcase has read
    /// counts; a game it knows nothing of keeps both. Answers the
    /// preferences as they are now.
    pub(crate) fn tidy(
        &self,
        preferences: &dodged_core::PreferencesService,
    ) -> Result<dodged_core::Preferences> {
        let saved = preferences.status()?;
        let now = crate::freshness::unix_now();
        let (favorites, marks) = self.live().outdated_of(&saved, now);
        match favorites.is_empty() && marks.is_empty() {
            true => Ok(saved),
            false => {
                let updated = preferences.forget(&favorites, &marks)?;
                self.notify_preferences_changed();
                Ok(updated)
            }
        }
    }

    /// «Доска кураторов» at `now` by its last proven read (policy §6), and
    /// the place of `record`; none before the Board was read. No TON.
    pub(crate) fn board_offer(&self, record: Option<GameKey>, now: u32) -> Option<BoardOffer> {
        self.locked().board_offer(record, now)
    }

    /// How many direct curator subscriptions the player holds (`saved.curators`).
    #[cfg(test)]
    pub(crate) fn subscription_count(&self) -> usize {
        self.locked().saved.curators.len()
    }

    /// The release of record `game` its page shows: the verified root and
    /// its manifest — of a game, from its card; of a launcher record, as the
    /// updater proved it last ([`Self::launcher_release`]); none while
    /// neither is here.
    pub(crate) fn shown_release(&self, game: GameKey) -> Option<(Hash, Manifest)> {
        let catalog = self.locked();
        let card = catalog.cards.get(&game);
        let card = card.and_then(|card| Some((card.root?, card.manifest.clone()?)));
        card.or_else(|| catalog.launchers.get(&game).cloned())
    }

    /// The updater: the current release of launcher record `game` by its
    /// last proven read, its root checked by BLAKE3 — the release whose
    /// sources «Исходники» of the page «Лаунчер» (the own record) and the
    /// step «Сборка» (any record of the versions) save.
    pub(crate) fn launcher_release(&self, game: GameKey, root: Hash, manifest: Manifest) {
        self.locked().launchers.insert(game, (root, manifest));
    }

    /// Subscribes this launcher to its own newly published curator collection
    /// (when not already subscribed and within `MAX_CURATORS`) and refreshes
    /// the showcase so the developer immediately sees and shares their list.
    pub(crate) fn subscribe_own(&self, key: GameKey) {
        let added = {
            let mut c = self.locked();
            if c.saved.curators.contains(&key) || c.saved.curators.len() >= rules::MAX_CURATORS {
                false
            } else if commands::subscribe(&mut c, key).is_ok() {
                if let Err(error) = c.save() {
                    eprintln!("showcase: {error:#}");
                }
                true
            } else {
                false
            }
        };
        if added {
            commands::spawn_refresh(self);
        }
    }

    /// Refreshes the showcase if the launcher is subscribed to curator `key`
    /// (e.g. right after a new release of the user's own collection lands in TON),
    /// or re-reads it in the background if it is currently shown as a Board or
    /// linked curator without a subscription.
    pub(crate) fn refresh_if_subscribed(&self, key: GameKey) {
        let (subscribed, known_curator) = {
            let mut c = self.locked();
            if let Some(card) = c.cards.get_mut(&key) {
                card.read_at = None;
            }
            let known = if let Some(curator) = c.curators.get_mut(&key) {
                curator.record.read_at = None;
                true
            } else {
                false
            };
            (c.saved.curators.contains(&key), known)
        };
        if subscribed {
            commands::spawn_refresh(self);
        } else if known_curator {
            let state = self.clone();
            std::thread::spawn(move || {
                crate::ton_reads::in_background(|| reads::read_board(&state, &[key]));
                state.notify_updated();
            });
        }
    }

    /// Applies an already-proven `GameSale` read from another module (e.g.
    /// `Delivery::note_release` or publisher record read) directly to a known
    /// showcase card with zero extra TON requests.
    pub(crate) fn apply_read(&self, key: GameKey, read: &releases::Read) {
        reads::apply_read(self, key, read);
    }

    /// Clears the read cooldown of `key` so the next refresh or delayed check
    /// re-reads its TON numbers (e.g. right after submitting a vote).
    pub(crate) fn invalidate_card(&self, key: GameKey) {
        if let Some(card) = self.locked().cards.get_mut(&key) {
            card.read_at = None;
        }
    }

    /// Re-reads one showcase card in the background after `delay` (e.g. after
    /// `game_vote` settles in TON) and notifies the UI when done.
    pub(crate) fn refresh_card_later(&self, key: GameKey, delay: Duration) {
        #[cfg(test)]
        {
            let _ = (key, delay);
            return;
        }
        #[cfg(not(test))]
        {
            let state = self.clone();
            std::thread::spawn(move || {
                std::thread::sleep(delay);
                state.invalidate_card(key);
                crate::ton_reads::in_background(|| {
                    let _ = crate::ton_reads::forget_head();
                    reads::refresh_one_card(&state, key);
                });
                state.notify_updated();
            });
        }
    }

    /// Re-reads the Board in the background after a `Propose` payment lands so
    /// the newly bought slot appears on «Доска кураторов» without restarting.
    pub(crate) fn refresh_board_later(&self) {
        #[cfg(test)]
        return;
        #[cfg(not(test))]
        {
            let state = self.clone();
            std::thread::spawn(move || {
                for wait in [Duration::from_secs(25), Duration::from_secs(50)] {
                    std::thread::sleep(wait);
                    let changed = crate::ton_reads::in_background(|| {
                        crate::ton_reads::forget_board();
                        let _ = crate::ton_reads::forget_head();
                        reads::refresh_board_now(&state)
                    });
                    if changed {
                        state.notify_updated();
                        return;
                    }
                }
                state.notify_updated();
            });
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    /// The network the choices were made in (`Family::network_id`): those
    /// of another one are not read ([`Showcase::open`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    network_id: Option<i32>,
    #[serde(default)]
    curators: Vec<GameKey>,
    /// The list root each curator showed last: a frozen record keeps it
    /// (protocol §3.7).
    #[serde(default)]
    enabled: BTreeMap<GameKey, String>,
    /// The `gen_utime` of the first block each curator record was read in.
    #[serde(default)]
    seen: BTreeMap<GameKey, u32>,
    /// Unix seconds a page of each game last came from the network: its
    /// pick is shown while this is recent (`rules::alive`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    fetched: BTreeMap<GameKey, u64>,
    /// Unix seconds the network first did not give the page of a game of
    /// `fetched` when asked, since its page last came (`rules::unseeded`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    first_missed: BTreeMap<GameKey, u64>,
}

impl Saved {
    /// The list root `key` showed last.
    fn shown(&self, key: &GameKey) -> Option<Hash> {
        hex::decode(self.enabled.get(key)?).ok()?.try_into().ok()
    }
}

/// A record as the showcase knows it.
#[derive(Default)]
struct Record {
    game_id: Option<u64>,
    /// The effective price at the block of the read, nanoGRAM; of a price
    /// in dollars the estimate at `lastRate` (`ton_reads::shown_price`).
    price: Option<String>,
    /// The price in dollars, micro-USD₮; none for a price in GRAM only.
    price_usd: Option<String>,
    listed: bool,
    frozen: bool,
    /// Current release qualified for «Отборочные» (`rules::qualifying`) at its proven read.
    qualifying: bool,
    /// Votes of license owners: numbers for display only.
    likes: u32,
    dislikes: u32,
    seller: String,
    /// The current release: its `releaseId` and `activationAt`.
    release: Option<(u32, u32)>,
    /// The verified root that is shown, and its manifest.
    root: Option<Hash>,
    manifest: Option<Manifest>,
    /// The verified root of this record is not of `Kind::Game`.
    not_game: bool,
    /// Proven read when the record satisfies curator terms (`price == 0`,
    /// `invoiceKey == 0`, not frozen), kept so a discovered `Kind::CuratorList`
    /// manifest promotes directly without an extra TON read.
    curator_read: Option<releases::Read>,
    /// Root already proven NOT to be a `Kind::CuratorList` (game or launcher),
    /// so non-qualifying (>14d) records are never re-probed.
    non_curator_root: Option<Hash>,
    /// The originals its shown release requires (`original-assets.json`,
    /// BYOA): the game it is a build of (policy §6). Read for picks only.
    originals: Option<Originals>,
    error: Option<String>,
    /// A card is read once per [`READ_AGAIN`], whichever path asks.
    read_at: Option<Instant>,
    /// Cooldown timestamp for transient `open_page` TON errors without
    /// poisoning `read_at` for `refresh_once` when `manifest` is still absent.
    open_page_error_at: Option<Instant>,
}

/// A count of seeders this recent is not counted again.
const SEEDERS_FRESH: Duration = Duration::from_secs(600);

/// The game a build is of (policy §6): the originals it requires — a fact,
/// the build does not start without them — by their Steam AppIDs, and their
/// names as its page credits them.
#[derive(Clone, Debug)]
struct Originals {
    key: String,
    name: String,
}

impl Originals {
    fn of(manifest: &Manifest, assets: &dodged_package::OriginalAssets) -> Result<Self> {
        let notice = manifest.credits(assets)?;
        let mut sources: Vec<_> = (notice.sources.iter())
            .map(|source| (source.product.app_id(), source.title.as_str()))
            .collect();
        sources.sort_by_key(|(app, _)| *app);
        sources.dedup_by_key(|(app, _)| *app);
        let key = sources.iter().map(|(app, _)| format!("steam:{app}")).collect::<Vec<_>>();
        let name = sources.iter().map(|(_, title)| *title).collect::<Vec<_>>();
        Ok(Self {
            key: key.join("+"),
            name: name.join(" + "),
        })
    }
}

/// A card read this recently is not read again unless invalidated.
const READ_AGAIN: Duration = Duration::from_secs(180);

#[derive(Default)]
struct Curator {
    record: Record,
    /// Verified root and manifest waiting for its `list.json` to arrive before
    /// replacing the shown list and title.
    pending: Option<(Hash, Manifest)>,
    /// The shown list and the root it came with; it stays until the list of
    /// a newer root has arrived.
    list: Option<(Hash, CuratorList)>,
    /// The last proven read of the curator record.
    read: Option<releases::Read>,
}

/// What an object was asked for: it is taken as that and as nothing else.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Purpose {
    /// The root of the list a curator record may show: only
    /// `reads::read_curator` asks for it, after the freeze gate.
    Curator(GameKey),
    /// The root of a game page: a card.
    Card(GameKey),
    /// The `list.json` of a curator.
    List(GameKey),
    /// The `original-assets.json` of a pick's page: the game it is of.
    Originals(GameKey),
    Image,
}

struct Fetch {
    purposes: Vec<Purpose>,
    hash: Hash,
    since: Instant,
}

/// Follow-up showcase refresh queued while another pass is already running;
/// `Full` always supersedes `More`.
#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) enum PendingRefresh {
    #[default]
    None,
    More,
    Full,
}

impl PendingRefresh {
    pub(super) fn merge(&mut self, next: Self) {
        if matches!(next, Self::Full) || matches!(*self, Self::None) {
            *self = next;
        }
    }
}

/// Maximum cover previews shown & prefetched on an unsubscribed Board curator card
/// (matches `COVERS = 4` in `CuratorBoard.tsx`).
pub(super) const BOARD_COVERS: usize = 4;

/// The showcase state: saved choices on disk, reads and objects in memory.
#[derive(Default)]
struct Catalog {
    path: Option<PathBuf>,
    snapshot_path: Option<PathBuf>,
    snapshot_saved_at: Option<Instant>,
    snapshot_pending: bool,
    saved: Saved,
    curators: BTreeMap<GameKey, Curator>,
    /// Valid `Kind::CuratorList` records discovered from recent `StoreRoot`
    /// records so newcomers can browse and subscribe to all live curators
    /// without requiring a paid Board slot.
    discovered_curators: BTreeSet<GameKey>,
    cards: BTreeMap<GameKey, Record>,
    game_count: Option<u64>,
    /// How many of the last numbers «Отборочные» read.
    shown_fresh: u64,
    /// «Доска кураторов» (policy §6) at its last proven read: every place,
    /// the run out ones too, and the time of the block. The records are
    /// untrusted: the Board checks nothing of a record. Each live one is
    /// read as a curator without a subscription; one that is no curator
    /// list is not shown.
    board: Option<(BoardState, u32)>,
    /// `lastRate` of the UsdRate read with the Board: its prices in dollars
    /// as GRAM; 0 — the fallback prices.
    rate: num_bigint::BigUint,
    /// Games whose detail page was opened in this session (`open_page`), so
    /// transiently failed `hero`, `cover`, or screenshots can retry on demand
    /// without fetching them for unopened cards (policy §9).
    opened_pages: BTreeSet<GameKey>,
    /// Pages whose TON facts are currently being fetched by `open_page` (dedups concurrent events).
    reading_pages: BTreeSet<GameKey>,
    fetches: BTreeMap<u64, Fetch>,
    /// What the showcase downloaded and when it used it last.
    cache: cache::Journal,
    /// What an upper layer keeps from the sweep ([`Showcase::hold`]).
    held: Option<Arc<dyn Fn() -> BTreeSet<Hash> + Send + Sync>>,
    /// The current release of each launcher record a pass read
    /// ([`Showcase::launcher_release`]).
    launchers: BTreeMap<GameKey, (Hash, Manifest)>,
    /// What delivery said last of the games installed and of the network:
    /// an installed game is always live, and without the DHT nothing ages.
    installed: BTreeSet<GameKey>,
    offline: bool,
    /// Picks whose page the network did not give when asked in this run:
    /// only these leave the showcase once their time is out (`rules::alive`),
    /// so a launcher started after a long pause shows its picks until the
    /// network has had its say.
    missed: BTreeSet<GameKey>,
    /// Seeders the network named for a release root, and when (policy §6:
    /// the order of the builds of one game); counted again after
    /// [`SEEDERS_FRESH`].
    seeders: BTreeMap<Hash, (u32, Instant)>,
    refreshing: bool,
    /// Another refresh was requested while a refresh was already running;
    /// coalesced into one immediate follow-up pass (`More` or `Full`).
    pending_refresh: PendingRefresh,
    /// User-initiated refresh/retry asked to clear `ton_reads` offline cooldown
    /// at the start of the next pass (not before an older pass finishes).
    clear_offline_on_refresh: bool,
    /// Listener wired by `main` to notify the WebView (`dodged-catalog`).
    on_updated: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Listener wired by `main` to notify the WebView (`dodged-preferences`) when `tidy` cleans up.
    on_preferences_changed: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Current launcher wallet hex (supplied by `main`) to identify own curator records.
    own_wallet: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    error: Option<String>,
    /// Tests: records, `gameCount` and the role's objects without TON or a role.
    #[cfg(test)]
    test: Option<TestSource>,
}

#[cfg(test)]
#[derive(Clone)]
struct TestSource {
    reads: std::sync::Arc<dyn Fn(GameKey) -> Result<releases::Read> + Send + Sync>,
    count: u64,
    /// The places of the Board, read at the block of time 0.
    board: Vec<(GameKey, u32)>,
    objects: PathBuf,
    offline: bool,
}

impl Catalog {
    /// The records standing on the Board at its last read, each with the
    /// time its place runs out.
    fn board_places(&self) -> Vec<(GameKey, u32)> {
        let Some((state, at)) = &self.board else {
            return Vec::new();
        };
        let live = state.proposals.iter().filter(|place| place.expires_at > *at);
        live.map(|place| (GameKey(place.record), place.expires_at)).collect()
    }

    /// [`Showcase::board_offer`].
    fn board_offer(&self, record: Option<GameKey>, now: u32) -> Option<BoardOffer> {
        let (state, at) = self.board.as_ref()?;
        let board = &crate::ton_reads::family().board;
        Some(view::offer(board, state, record, now.max(*at), &self.rate))
    }

    /// When a page of `game` last came from the network.
    fn fetched(&self, game: GameKey) -> Option<u64> {
        self.saved.fetched.get(&game).copied()
    }

    /// A page of `game` came from the network `now`: it counts for a game
    /// some loaded list picks (a card of «Отборочные» alone is not written).
    fn fetched_now(&mut self, game: GameKey, now: u64) {
        self.missed.remove(&game);
        let cleared = self.saved.first_missed.remove(&game).is_some();
        let picked = (self.curators.values())
            .filter_map(|c| c.list.as_ref())
            .any(|(_, list)| list.picks.iter().any(|pick| pick.game == game.0));
        if picked {
            self.saved.fetched.insert(game, now);
        }
        if picked || cleared {
            self.save_fetched();
        }
    }

    /// The network was asked for the page of `game` and did not give it,
    /// `now`: the first such miss of a game with a known time is kept.
    fn missed_now(&mut self, game: GameKey, now: u64) {
        self.missed.insert(game);
        let known = self.saved.fetched.contains_key(&game);
        if known && !self.saved.first_missed.contains_key(&game) {
            self.saved.first_missed.insert(game, now);
            if let Err(error) = self.save() {
                eprintln!("showcase: {error:#}");
            }
        }
    }

    /// The picks `games` are on a list that arrived: one never seen before
    /// counts from `now`, as if its page had come then.
    fn first_seen(&mut self, games: &[GameKey], now: u64) {
        let new: Vec<GameKey> = (games.iter().copied())
            .filter(|game| !self.saved.fetched.contains_key(game))
            .collect();
        if !new.is_empty() {
            self.saved.fetched.extend(new.into_iter().map(|game| (game, now)));
            self.save_fetched();
        }
    }

    /// Writes the times; once the list of every subscription is loaded,
    /// without the games no list picks any more.
    fn save_fetched(&mut self) {
        let keys = self.subscribed();
        let lists = keys.iter().map(|key| self.curators.get(key).and_then(|c| c.list.as_ref()));
        let lists: Option<Vec<_>> = lists.collect();
        if let Some(lists) = lists {
            let picked: BTreeSet<[u8; 32]> = (lists.into_iter())
                .flat_map(|(_, list)| list.picks.iter().map(|pick| pick.game))
                .collect();
            self.saved.fetched.retain(|game, _| picked.contains(&game.0));
        }
        let fetched = &self.saved.fetched;
        self.saved.first_missed.retain(|game, _| fetched.contains_key(game));
        if let Err(error) = self.save() {
            eprintln!("showcase: {error:#}");
        }
    }

    /// Whether the page of `game` is due to be asked from the seeders again.
    fn recheck_due(&self, game: GameKey, now: u64) -> bool {
        !self.offline && self.fetched(game).is_none_or(|at| now.saturating_sub(at) >= rules::RECHECK)
    }

    /// Whether a pick of `game` stands on the showcase (policy §6): a game
    /// record whose card is not delisted, whose page is live (`rules::alive`).
    fn shown_pick(&self, game: GameKey, now: u64) -> bool {
        let card = self.cards.get(&game);
        let sold = card.is_none_or(|card| !card.not_game && (card.price.is_none() || card.listed));
        let installed = self.installed.contains(&game);
        let missed = self.missed.contains(&game);
        sold && rules::alive(self.fetched(game), now, installed, self.offline, missed)
    }

    /// The favorites and the marks of `saved` that go ([`Showcase::tidy`]).
    fn outdated_of(
        &self,
        saved: &dodged_core::Preferences,
        now: u64,
    ) -> (Vec<String>, Vec<String>) {
        let gone = |ids: &BTreeSet<String>, kept: u64, installed_stays: bool| {
            let gone = |id: &&String| {
                let game = (id.len() == 64).then(|| GameKey::from_hex(id)).flatten();
                game.is_some_and(|game| {
                    let installed = installed_stays && self.installed.contains(&game);
                    !installed && self.outdated(game, now, kept)
                })
            };
            ids.iter().filter(gone).cloned().collect()
        };
        let favorites = gone(&saved.favorites, rules::FAVORITE_KEPT, true);
        (favorites, gone(&saved.unacceptable, rules::MARK_KEPT, false))
    }

    /// Whether a favorite or a mark of `game` goes: its card read is
    /// delisted or not a game's, or its page came last more than `kept`
    /// before `now` and has not come for a while ([`rules::unseeded`]).
    fn outdated(&self, game: GameKey, now: u64, kept: u64) -> bool {
        let card = self.cards.get(&game);
        let gone = card.is_some_and(|card| card.not_game || (card.price.is_some() && !card.listed));
        let missed = self.missed.contains(&game);
        let missed = missed.then(|| self.saved.first_missed.get(&game).copied()).flatten();
        gone || rules::unseeded(self.fetched(game), now, kept, self.offline, missed)
    }

    /// How many picks of curator `key` stand on the showcase.
    fn shown_count(&self, key: GameKey, now: u64) -> usize {
        let list = self.curators.get(&key).and_then(|c| c.list.as_ref());
        list.map_or(0, |(_, list)| {
            let picks = list.picks.iter();
            picks.filter(|pick| self.shown_pick(GameKey(pick.game), now)).count()
        })
    }

    fn save(&self) -> Result<()> {
        match &self.path {
            Some(path) => dodged_core::atomic_json(path, &self.saved),
            None => Ok(()),
        }
    }

    /// The subscriptions in effect.
    fn subscribed(&self) -> Vec<GameKey> {
        self.saved.curators.clone()
    }

    /// The one name of a curator, wherever it is shown — the showcase, the
    /// marks, the page «Лаунчер», the native question of an install — and
    /// whether its text is hidden: the title of its list's page while the
    /// text of that page passes the filter (policy §6), otherwise «Куратор
    /// №N».
    fn curator_shown(&self, key: GameKey) -> (String, bool) {
        let record = self.curators.get(&key).map(|c| &c.record);
        let page = record.and_then(|r| r.manifest.as_ref()).map(|m| &m.page);
        let text = page.map(|p| text_shown(&p.title, &p.summary, &p.genres));
        match text {
            Some(Some(text)) => (text.title, false),
            hidden => {
                let number = record.and_then(|r| r.game_id);
                (nameless("Куратор", number, key), hidden.is_some())
            }
        }
    }

    /// [`record_tag`] of curator `key`.
    fn curator_tag(&self, key: GameKey) -> String {
        record_tag(self.curators.get(&key).and_then(|c| c.record.game_id), key)
    }

    /// The lists of the subscribed curators under the names that are shown.
    fn names(&self) -> Vec<(String, String, &CuratorList)> {
        self.subscribed()
            .iter()
            .filter_map(|key| {
                let (_, list) = self.curators.get(key)?.list.as_ref()?;
                Some((self.curator_shown(*key).0, self.curator_tag(*key), list))
            })
            .collect()
    }

    /// What the subscribed curators say of `game` and its release.
    fn verdict_of(&self, game: GameKey, release: Option<&Hash>) -> Verdict {
        let names = self.names();
        let lists: Vec<_> = names
            .iter()
            .map(|(name, tag, list)| Subscribed { name, tag, list })
            .collect();
        verdict(&game.0, release, &lists)
    }

    /// The text of the verified page of game `key` as it is shown; `None`
    /// inside — the text failed the filter and is hidden (policy §6).
    fn page_text(&self, key: GameKey) -> Option<Option<PageText>> {
        let page = &self.cards.get(&key)?.manifest.as_ref()?.page;
        if page
            .requirements
            .as_ref()
            .is_some_and(|req| requirements_refused(req).is_some())
        {
            return Some(None);
        }
        Some(text_shown(&page.title, &page.summary, &page.genres))
    }

    /// Display hints a library game keeps (`GameMetadata`): the text the
    /// showcase shows of its page, or «Игра №N» and no genre when that text
    /// is hidden. The library, the downloads and the removal dialog show them.
    pub fn metadata(&self, game: GameKey) -> Option<dodged_core::GameMetadata> {
        let card = self.cards.get(&game)?;
        let text = self.page_text(game)?;
        let genre = text.as_ref().map(|text| text.genres.join(" · "));
        Some(dodged_core::GameMetadata {
            title: text.map_or_else(|| nameless("Игра", card.game_id, game), |text| text.title),
            genre: genre.unwrap_or_default(),
            price: card.price.clone()?,
            price_usd: card.price_usd.clone(),
            asset_notice: None,
            open_source: card.manifest.as_ref().is_some_and(|m| m.source().is_some()),
            cover: card.manifest.as_ref().and_then(|m| m.page.cover),
        })
    }

    /// The object is on its way already: one request per object, delivered to
    /// every caller that asked for it.
    fn awaited(&mut self, hash: &Hash, purpose: Purpose) -> bool {
        let Some(fetch) = self.fetches.values_mut().find(|f| &f.hash == hash) else {
            return false;
        };
        if !fetch.purposes.contains(&purpose) {
            fetch.purposes.push(purpose);
        }
        true
    }
}
