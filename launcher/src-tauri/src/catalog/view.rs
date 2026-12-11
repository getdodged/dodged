//! What the window shows of the showcase: games with their labels, curators,
//! and «Отборочные», built from the state by the rules of `rules`. Text a
//! publisher wrote is shown only through `text` (policy §6).

use super::rules::{
    copies, fresh_numbers, most_common, showcase, Facts, Mark, Subscribed, FRESH_WINDOW,
    UNACCEPTABLE,
};
use super::text::{fails, nameless, requirements_shown, text_shown, PageText, HIDDEN};
use super::{Catalog, Showcase};
use dodged_sdk_proto::ids::GameKey;
use dodged_sdk_proto::text::squeeze;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectView {
    blake3: String,
    size: u64,
}

impl From<dodged_package::ObjectRef> for ObjectView {
    fn from(object: dodged_package::ObjectRef) -> Self {
        Self {
            blake3: hex::encode(object.blake3),
            size: object.size,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameView {
    pub(super) game_key: GameKey,
    /// `dodged://<network>/<GameKey>`: the address of the game.
    link: String,
    pub(super) game_id: Option<u64>,
    /// The title of its page, or «Игра №N» when the page text is hidden.
    pub(super) title: String,
    /// The categories of its page (`page.genres`), each passed the filter.
    genres: Vec<String>,
    /// The game it is a build of (policy §6): the originals its release
    /// requires, by Steam AppID (`group_key`), named as its builds credit
    /// them most (`name_groups`). Builds of one key stand under one card.
    group: Option<String>,
    group_key: Option<String>,
    summary: String,
    /// The page text failed the text filter: the title is «Игра №N», genre
    /// and description are empty, and this one line stands in their place.
    pub(super) hidden_text: Option<&'static str>,
    /// The effective price, nanoGRAM; unknown until the record is read. Of
    /// a price in dollars the estimate at `lastRate`.
    price: Option<String>,
    /// The price in dollars, micro-USD₮; none for a price in GRAM only.
    #[serde(skip_serializing_if = "Option::is_none")]
    price_usd: Option<String>,
    /// Library Capsule (2:3): of the verified page, else of the pick.
    cover: Option<ObjectView>,
    /// Header Capsule and Library Hero of the verified page (formats of
    /// Steam): the header is asked for when the window shows it
    /// (`catalog_image`) and when the page opens, the hero when the page opens.
    header: Option<ObjectView>,
    hero: Option<ObjectView>,
    /// The subscribed curators that picked it.
    pub(super) curators: Vec<String>,
    /// The subscribed curators that marked it «flagged»: it
    /// stands at the end, with the mark.
    pub(super) marks: Vec<Mark>,
    /// «копия игры №M» (policy §6).
    copy_of: Option<u64>,
    listed: bool,
    frozen: bool,
    /// Votes of license owners, one per bought license; they order nothing.
    likes: u32,
    dislikes: u32,
    /// Its page came from a seeder and matched its record.
    pub(super) verified: bool,
    /// Its shown release names its sources (`payload.source`): «Open source».
    open_source: bool,
    /// Its shown release requires active seeding or VIP (`payload.requireSeeding`).
    require_seeding: bool,
    /// Its shown release is a `deps/1` data-only file package (no executable).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    data_only: bool,
    /// Seeders the network named for its shown release, once counted
    /// (`Showcase::count_seeders`).
    seeders: Option<u32>,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CuratorView {
    game_key: GameKey,
    link: String,
    pub(super) game_id: Option<u64>,
    /// «№N · first 8 hex of the GameKey»: two curators may share a name.
    tag: String,
    /// The title of its list's page, or «Куратор №N» when that text is hidden.
    pub(super) title: String,
    /// The text of the list's page failed the text filter: the line to show.
    pub(super) hidden_text: Option<&'static str>,
    /// "ready" | "loading" | "error".
    pub(super) state: &'static str,
    pub(super) error: Option<String>,
    pub(super) frozen: bool,
    picks: usize,
    labels: usize,
    /// True when this curator record's payout address is the launcher's own wallet
    /// (hides «Поблагодарить» per policy §4).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    own: bool,
}

/// A record standing on the Board that is a curator list (policy §6,
/// «Доска кураторов»), read without a subscription: its line, the games
/// its list picks, so that the player sees the list before subscribing,
/// and the facts the launcher counts itself. A place is paid for, so a fake
/// curator costs its price; nothing here says that a curator is good.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardView {
    #[serde(flatten)]
    pub(super) curator: CuratorView,
    /// The titles of its picks, each as it may be shown: through the text
    /// filter, or «Игра №N».
    pub(super) games: Vec<String>,
    /// Unix time its place on the Board runs out.
    pub(super) until: u32,
    /// The records its list picks: the window counts those of the library.
    pub(super) picked: Vec<GameKey>,
    /// Preview covers (up to `BOARD_COVERS`) from `list.json` so Board cards
    /// display cover art even before the player subscribes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) covers: Vec<Option<ObjectView>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogView {
    /// "loading" | "ready" | "empty" | "error".
    state: &'static str,
    /// True while a background refresh is running (even when cached data is already shown).
    refreshing: bool,
    error: Option<String>,
    /// The curators' picks, by the number of curators that picked them;
    /// the marked ones last.
    pub(super) games: Vec<GameView>,
    /// «Отборочные»: new records nobody checked, with a verified page of a
    /// release still in its term (`rules::qualifying`), no copies and not
    /// picked by a curator of the player — those stand in `games`; the
    /// marked ones last.
    pub(super) fresh: Vec<GameView>,
    /// More numbers below the window can be loaded.
    pub(super) fresh_more: bool,
    pub(super) curators: Vec<CuratorView>,
    /// «Доска кураторов»: the curator lists standing on the Board, the
    /// subscribed ones too, in the order of the Board.
    pub(super) board: Vec<BoardView>,
    /// A record of the Board is still being read.
    pub(super) board_loading: bool,
    /// What a place on the Board costs now, how many are free and when the
    /// next one frees; none before the Board was read.
    board_offer: Option<BoardOffer>,
}

/// «Доска кураторов» in numbers at one moment (policy §6), counted from the
/// last proven read of the Board: no number of a place and nothing another
/// record paid — that would read as a rating.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardOffer {
    /// What a record without a place pays for one now, nanoGRAM; none while
    /// every place is live.
    pub price: Option<String>,
    /// How many places a record can take now, of `total`.
    pub free: u32,
    pub total: u32,
    /// When the first live place runs out.
    pub next_free: Option<u32>,
    /// Of the record asked: its live place runs out then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own_until: Option<u32>,
    /// Of the record asked: what its run out place costs it now (it can
    /// take no other, `Board::propose_price`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own_price: Option<String>,
    /// What that place will cost a step later; none once it is at the floor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own_tomorrow: Option<String>,
}

/// [`BoardOffer`] of `state` at `at` by the prices of `board` at `rate`
/// (`lastRate`; 0 — the fallback prices in GRAM), with the place of `record`.
pub(super) fn offer(
    board: &dodged_ton::board::Board,
    state: &dodged_ton::board::BoardState,
    record: Option<GameKey>,
    at: u32,
    rate: &num_bigint::BigUint,
) -> BoardOffer {
    let places = &state.proposals;
    let live = places.iter().filter(|place| place.expires_at > at);
    let empty = board.max_proposals.saturating_sub(places.len());
    let own = places.iter().find(|place| record.is_some_and(|r| r.0 == place.record));
    let own_live = own.filter(|place| place.expires_at > at);
    // A run out own place: its price now and a step later (`place_price`).
    let floor = board.prices.floor(rate);
    let own_price = |at: u32| {
        own.filter(|_| own_live.is_none())
            .map(|place| board.place_price(place, at, &floor))
    };
    let today = own_price(at);
    let tomorrow =
        own_price(at.saturating_add(board.place_step)).filter(|next| Some(next) != today.as_ref());
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    BoardOffer {
        price: board.entry_price(state, at, rate).map(|price| price.to_string()),
        free: count(empty + places.len() - live.clone().count()),
        total: count(board.max_proposals),
        next_free: live.map(|place| place.expires_at).min(),
        own_until: own_live.map(|place| place.expires_at),
        own_price: today.map(|price| price.to_string()),
        own_tomorrow: tomorrow.map(|price| price.to_string()),
    }
}

/// «Отборочные» show at most this many characters of a title.
const FRESH_TITLE_CHARS: usize = 40;

/// `title` within [`FRESH_TITLE_CHARS`], the cut marked with «…».
fn fresh_title(title: String) -> String {
    if title.chars().count() <= FRESH_TITLE_CHARS {
        return title;
    }
    let kept = title.chars().take(FRESH_TITLE_CHARS - 1);
    kept.chain(['…']).collect()
}

/// Precomputed per-game picks and «flagged» labels across subscribed curators,
/// avoiding O(curators * list_len) scans for every card built in [`Catalog::view`].
#[derive(Default)]
struct VerdictIndex<'a> {
    picked_by: HashMap<dodged_package::Hash, Vec<(usize, &'a str)>>,
    labels: HashMap<dodged_package::Hash, Vec<(usize, Option<dodged_package::Hash>, &'a str, &'a str)>>,
}

impl<'a> VerdictIndex<'a> {
    fn new(lists: &'a [Subscribed<'a>]) -> Self {
        let mut index = Self::default();
        for (ci, curator) in lists.iter().enumerate() {
            for pick in &curator.list.picks {
                let entry = index.picked_by.entry(pick.game).or_default();
                if entry.last().is_none_or(|(prev, _)| *prev != ci) {
                    entry.push((ci, curator.name));
                }
            }
            for label in &curator.list.labels {
                if label.val == UNACCEPTABLE {
                    index
                        .labels
                        .entry(label.target)
                        .or_default()
                        .push((ci, label.rel, curator.name, curator.tag));
                }
            }
        }
        index
    }

    fn picked_by(&self, game: &dodged_package::Hash) -> Vec<String> {
        self.picked_by
            .get(game)
            .map(|list| list.iter().map(|(_, name)| (*name).to_owned()).collect())
            .unwrap_or_default()
    }

    fn marks(&self, game: &dodged_package::Hash, release: Option<&dodged_package::Hash>) -> Vec<Mark> {
        let Some(entries) = self.labels.get(game) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut last_curator: Option<usize> = None;
        for &(ci, ref rel, name, tag) in entries {
            if last_curator == Some(ci) {
                continue;
            }
            if rel.as_ref().is_none_or(|r| Some(r) == release) {
                last_curator = Some(ci);
                out.push(Mark {
                    curator: name.to_owned(),
                    tag: tag.to_owned(),
                });
            }
        }
        out
    }
}

impl Catalog {
    /// Whether a proven read of `key` leaves no list to fetch (no published
    /// release, or a frozen record with no prior list remembered).
    fn has_no_list_to_wait_for(&self, key: GameKey) -> bool {
        let Some(c) = self.curators.get(&key) else {
            return false;
        };
        let Some(read) = c.read.as_ref() else {
            return false;
        };
        read.current().is_none() || (read.record.frozen && self.saved.shown(&key).is_none())
    }

    /// The line of curator `key`, subscribed to or only standing on the
    /// Board.
    fn curator_view(&self, key: GameKey, own_wallet: Option<&str>) -> CuratorView {
        let curator = self.curators.get(&key);
        let error = curator.and_then(|c| c.record.error.clone());
        let list = curator.and_then(|c| c.list.as_ref()).map(|(_, list)| list);
        let settled_empty = error.is_none() && self.has_no_list_to_wait_for(key);
        let (title, hidden) = self.curator_shown(key);
        let own = curator.is_some_and(|c| {
            !c.record.seller.is_empty() && own_wallet == Some(c.record.seller.as_str())
        });
        CuratorView {
            game_key: key,
            link: dodged_sdk_proto::ids::link(crate::ton_reads::family().network_id, &key),
            game_id: curator.and_then(|c| c.record.game_id),
            tag: self.curator_tag(key),
            title,
            hidden_text: hidden.then_some(HIDDEN),
            state: if list.is_some() || settled_empty {
                "ready"
            } else if error.is_some() {
                "error"
            } else {
                "loading"
            },
            error,
            frozen: curator.is_some_and(|c| c.record.frozen),
            picks: list.map_or(0, |l| l.picks.len()),
            labels: list.map_or(0, |l| l.labels.len()),
            own,
        }
    }

    /// «Доска кураторов» и все найденные в сети кураторы: сначала живые места
    /// доски, затем остальные найденные записи `curator-list` с загруженным из
    /// iroh `list.json` (`until = 0`).
    fn board(&self, own_wallet: Option<&str>) -> (Vec<BoardView>, bool) {
        let places = self.board_places();
        let mut loading = self.board.is_none() && self.refreshing;
        let mut shown = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for (key, until) in &places {
            seen.insert(*key);
            match self.board_view_with(*key, *until, own_wallet) {
                Some(line) => shown.push(line),
                None => {
                    let curator = self.curators.get(key);
                    loading |= curator.is_none_or(|c| {
                        c.record.error.is_none() && !self.has_no_list_to_wait_for(*key)
                    });
                }
            }
        }
        for &key in &self.discovered_curators {
            if seen.contains(&key) {
                continue;
            }
            if let Some(line) = self.board_view_with(key, 0, own_wallet) {
                shown.push(line);
            }
        }
        (shown, loading)
    }

    /// The line of curator `key` whose list has arrived, as the Board shows
    /// it, its place running out at `until`; none without a list.
    pub(super) fn board_view(&self, key: GameKey, until: u32) -> Option<BoardView> {
        let own_wallet = self.own_wallet.as_ref().and_then(|f| f());
        self.board_view_with(key, until, own_wallet.as_deref())
    }

    fn board_view_with(
        &self,
        key: GameKey,
        until: u32,
        own_wallet: Option<&str>,
    ) -> Option<BoardView> {
        let (_, list) = self.curators.get(&key)?.list.as_ref()?;
        let title = |pick: &dodged_package::Pick| {
            let key = GameKey(pick.game);
            let number = self.cards.get(&key).and_then(|card| card.game_id);
            let written = Some(&pick.title).filter(|title| !title.is_empty());
            written
                .and_then(|title| text_shown(title, "", &[]))
                .map_or_else(|| nameless("Игра", number, key), |text| text.title)
        };
        let raw_covers: Vec<Option<ObjectView>> = list
            .picks
            .iter()
            .take(super::BOARD_COVERS)
            .map(|pick| pick.cover.map(ObjectView::from))
            .collect();
        let covers = if raw_covers.iter().any(Option::is_some) {
            raw_covers
        } else {
            Vec::new()
        };
        Some(BoardView {
            curator: self.curator_view(key, own_wallet),
            games: list.picks.iter().map(title).collect(),
            until,
            picked: list.picks.iter().map(|pick| GameKey(pick.game)).collect(),
            covers,
        })
    }

    /// The card of `key` among the precomputed verdicts of the subscribed
    /// curators. Its text is the page, or the card title of a curator's list
    /// until the page is here; a text that fails the filter is not shown: the
    /// card goes by «Игра №N» with the line [`HIDDEN`].
    fn game_view(
        &self,
        key: GameKey,
        pick: Option<(&dodged_package::Pick, &[String])>,
        copies: &BTreeMap<GameKey, u64>,
        verdicts: &VerdictIndex<'_>,
    ) -> GameView {
        let card = self.cards.get(&key);
        let manifest = card.and_then(|c| c.manifest.as_ref());
        let root = card.and_then(|c| c.root.as_ref());
        let page = manifest.map(|m| &m.page);
        let game_id = card.and_then(|c| c.game_id);
        // A card may come without a title (a launcher writes none when the
        // page has none it would show): then nothing is written yet.
        let titled = pick.filter(|(p, _)| !p.title.is_empty());
        let written = self
            .page_text(key)
            .or_else(|| titled.map(|(p, _)| text_shown(&p.title, "", &[])));
        let hidden = matches!(written, Some(None));
        let text = written.flatten().unwrap_or_else(|| PageText {
            title: nameless("Игра", game_id, key),
            summary: String::new(),
            genres: Vec::new(),
        });
        // A credit that fails the text filter names the game by its key.
        // Without BYOA originals, games that share `payload.uses` (`deps/1`)
        // group under the same card by their sorted base GameKeys.
        let originals = card.and_then(|c| c.originals.as_ref());
        let (group, group_key) = match originals {
            Some(o) => {
                let name = match fails(&o.name) {
                    None => squeeze(&o.name),
                    Some(_) => o.key.clone(),
                };
                (Some(name), Some(o.key.clone()))
            }
            None => match manifest.map(|m| m.uses()).filter(|u| !u.is_empty()) {
                Some(uses) => {
                    let mut sorted = uses.to_vec();
                    sorted.sort();
                    let gkey = format!(
                        "dep:{}",
                        sorted.iter().map(hex::encode).collect::<Vec<_>>().join("+")
                    );
                    let first = GameKey(sorted[0]);
                    let first_id = self.cards.get(&first).and_then(|c| c.game_id);
                    let gname = self
                        .page_text(first)
                        .flatten()
                        .map(|t| t.title)
                        .unwrap_or_else(|| nameless("Игра", first_id, first));
                    (Some(gname), Some(gkey))
                }
                None => (None, None),
            },
        };
        GameView {
            game_key: key,
            link: dodged_sdk_proto::ids::link(crate::ton_reads::family().network_id, &key),
            game_id,
            title: text.title,
            genres: text.genres,
            group,
            group_key,
            summary: text.summary,
            hidden_text: hidden.then_some(HIDDEN),
            price: card.and_then(|c| c.price.clone()),
            price_usd: card.and_then(|c| c.price_usd.clone()),
            cover: page
                .and_then(|p| p.cover)
                .or_else(|| pick.and_then(|(p, _)| p.cover))
                .map(ObjectView::from),
            header: page.and_then(|p| p.header).map(ObjectView::from),
            hero: page.and_then(|p| p.hero).map(ObjectView::from),
            curators: pick
                .map(|(_, by)| by.to_vec())
                .unwrap_or_else(|| verdicts.picked_by(&key.0)),
            marks: verdicts.marks(&key.0, root),
            copy_of: copies.get(&key).copied(),
            listed: card.is_some_and(|c| c.listed),
            frozen: card.is_some_and(|c| c.frozen),
            likes: card.map_or(0, |c| c.likes),
            dislikes: card.map_or(0, |c| c.dislikes),
            verified: manifest.is_some(),
            open_source: manifest.is_some_and(|m| m.source().is_some()),
            require_seeding: manifest.is_some_and(|m| m.require_seeding()),
            data_only: manifest.is_some_and(|m| m.is_data_only()),
            seeders: root
                .and_then(|root| self.seeders.get(root))
                .map(|(seeders, _)| *seeders),
            error: card.and_then(|c| c.error.clone()),
        }
    }

    fn view(&self) -> CatalogView {
        let facts: BTreeMap<GameKey, Facts> = self
            .cards
            .iter()
            .filter_map(|(key, card)| {
                Some((
                    *key,
                    Facts {
                        game_id: card.game_id?,
                        content: card
                            .manifest
                            .as_ref()
                            .and_then(|m| m.game())
                            .map(|g| g.content.blake3),
                        seller: card.seller.clone(),
                    },
                ))
            })
            .collect();
        let copies = copies(&facts);
        let names = self.names();
        let lists: Vec<_> = names
            .iter()
            .map(|(name, tag, list)| Subscribed { name, tag, list })
            .collect();
        let verdicts = VerdictIndex::new(&lists);
        let now = crate::freshness::unix_now();
        let mut games: Vec<GameView> = showcase(&lists)
            .into_iter()
            // Policy §2, §6: a delisted record, a record whose manifest is not
            // a game and a game nobody seeds do not stand among games.
            .filter(|(pick, _)| self.shown_pick(GameKey(pick.game), now))
            .map(|(pick, by)| {
                self.game_view(GameKey(pick.game), Some((pick, &by)), &copies, &verdicts)
            })
            .collect();
        name_groups(&mut games);
        // A stable sort: the marked ones go to the end, the order stays.
        games.sort_by_key(|game| !game.marks.is_empty());
        let count = self.game_count.unwrap_or(0);
        let window = fresh_numbers(count, self.shown_fresh);
        let mut fresh = Vec::new();
        for id in &window {
            let Ok(key) = crate::ton_reads::game_key_by_id(*id) else {
                continue;
            };
            let mut view = self.game_view(key, None, &copies, &verdicts);
            // A page is kept only while the record qualifies or is picked
            // (`reads::read_card`), or is installed in the library; only
            // qualifying non-picked records stand in «Отборочные».
            let qualifies = self.cards.get(&key).is_some_and(|c| c.qualifying);
            let waits = view.verified && view.curators.is_empty() && qualifies;
            // A page whose text fails the filter is not in «Отборочные».
            let shows = view.listed && view.copy_of.is_none() && view.hidden_text.is_none();
            if waits && shows {
                view.title = fresh_title(view.title);
                fresh.push(view);
            }
        }
        fresh.sort_by_key(|game| !game.marks.is_empty());
        let own_wallet = self.own_wallet.as_ref().and_then(|f| f());
        let subscribed = self.subscribed();
        let curators = subscribed
            .iter()
            .map(|key| self.curator_view(*key, own_wallet.as_deref()))
            .collect();
        let loading = self.refreshing || !self.fetches.is_empty();
        let empty = games.is_empty() && fresh.is_empty();
        let (board, board_loading) = self.board(own_wallet.as_deref());
        let has_cached = !empty || !board.is_empty();
        CatalogView {
            state: if !has_cached && loading {
                "loading"
            } else if self.error.is_some() && !has_cached {
                "error"
            } else if empty
                && !loading
                && self.error.is_none()
                && (board.is_empty() || !subscribed.is_empty())
            {
                "empty"
            } else {
                "ready"
            },
            refreshing: loading,
            error: self.error.clone(),
            games,
            fresh,
            fresh_more: self.shown_fresh < FRESH_WINDOW
                && count.saturating_sub(self.shown_fresh) > 1,
            curators,
            board,
            board_loading,
            board_offer: self.board_offer(None, u32::try_from(now).unwrap_or(u32::MAX)),
        }
    }
}

/// Every build of one game shows one name of it: the one its builds
/// credit most (a tie — the first in the order of the showcase).
fn name_groups(games: &mut [GameView]) {
    let mut groups: std::collections::HashMap<String, Vec<usize>> = std::collections::HashMap::new();
    for (index, game) in games.iter().enumerate() {
        if let Some(key) = &game.group_key {
            groups.entry(key.clone()).or_default().push(index);
        }
    }
    for indices in groups.into_values() {
        let names: Vec<String> = indices
            .iter()
            .filter_map(|&i| games[i].group.clone())
            .collect();
        let Some(name) = most_common(names) else {
            continue;
        };
        for i in indices {
            games[i].group = Some(name.clone());
        }
    }
}

pub(super) fn view(state: &Showcase) -> CatalogView {
    state.live().view()
}

/// What the page of a game shows beyond its card.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageView {
    /// `dodged://<network>/<GameKey>`: the address of the game, also of one
    /// the showcase has no card of (a library game, a record opened by a
    /// link).
    link: String,
    /// Proven TON record numbers, available even without a showcase card.
    game_id: Option<u64>,
    price: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    price_usd: Option<String>,
    listed: Option<bool>,
    frozen: bool,
    likes: Option<u32>,
    dislikes: Option<u32>,
    /// Marks «flagged» of subscribed curators on this record or release.
    marks: Vec<Mark>,
    /// The current release of the record: its number and `activationAt`.
    release_id: Option<u32>,
    activation_at: Option<u32>,
    /// The page text failed the text filter: the line to show.
    hidden_text: Option<&'static str>,
    /// Verified title of the page (passed through text filter; available offline
    /// for library games and full-length for «Отборочные» cards).
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    /// Verified genres of the page (passed through text filter).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    genres: Vec<String>,
    /// Verified summary text of the page (available offline for library games
    /// even when the showcase has no card for them).
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
    /// Verified artwork references of the page, available even when opened by
    /// direct link (`dodged://`) or from the library without a showcase card.
    #[serde(skip_serializing_if = "Option::is_none")]
    cover: Option<ObjectView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    header: Option<ObjectView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hero: Option<ObjectView>,
    /// The screenshots of the verified page, the first
    /// [`super::PAGE_SCREENSHOTS`]: each is shown once it has arrived.
    screenshots: Vec<ObjectView>,
    /// The shown release names its sources (`payload.source`): the page
    /// offers them; nothing of them is fetched until asked.
    sources: bool,
    /// The shown release requires active seeding or VIP (`payload.requireSeeding`).
    require_seeding: bool,
    /// The shown release is a `deps/1` data-only file package.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    data_only: bool,
    /// Records declared in `payload.uses` (`deps/1`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    uses: Vec<GameKey>,
    /// System requirements of the verified page, passed through the text filter.
    #[serde(skip_serializing_if = "Option::is_none")]
    requirements: Option<dodged_package::SystemRequirements>,
}

pub(super) fn page(state: &Showcase, key: GameKey) -> PageView {
    let catalog = state.locked();
    let card = catalog.cards.get(&key);
    let read_card = card.filter(|c| c.game_id.is_some() && c.price.is_some());
    let release = card.and_then(|c| c.release);
    let page = card.and_then(|c| c.manifest.as_ref()).map(|m| &m.page);
    let shots = page.map(|p| p.screenshots.as_slice()).unwrap_or_default();
    let verdict = catalog.verdict_of(key, card.and_then(|c| c.root.as_ref()));
    let hidden_text = catalog
        .game_view(key, None, &BTreeMap::new(), &VerdictIndex::default())
        .hidden_text;
    let shown_text = if hidden_text.is_some() {
        None
    } else {
        catalog.page_text(key).flatten()
    };
    let title = shown_text
        .as_ref()
        .map(|text| text.title.clone())
        .filter(|text| !text.is_empty());
    let genres = shown_text
        .as_ref()
        .map(|text| text.genres.clone())
        .unwrap_or_default();
    let summary = shown_text
        .map(|text| text.summary)
        .filter(|text| !text.is_empty());
    let requirements = if hidden_text.is_some() {
        None
    } else {
        page.and_then(|p| p.requirements.as_ref())
            .and_then(requirements_shown)
    };
    PageView {
        link: dodged_sdk_proto::ids::link(crate::ton_reads::family().network_id, &key),
        game_id: card.and_then(|c| c.game_id),
        price: read_card.and_then(|c| c.price.clone()),
        price_usd: read_card.and_then(|c| c.price_usd.clone()),
        listed: read_card.map(|c| c.listed),
        frozen: card.is_some_and(|c| c.frozen),
        likes: read_card.map(|c| c.likes),
        dislikes: read_card.map(|c| c.dislikes),
        marks: verdict.marks,
        release_id: release.map(|(id, _)| id),
        activation_at: release.map(|(_, at)| at),
        hidden_text,
        title,
        genres,
        summary,
        cover: page.and_then(|p| p.cover).map(ObjectView::from),
        header: page.and_then(|p| p.header).map(ObjectView::from),
        hero: page.and_then(|p| p.hero).map(ObjectView::from),
        screenshots: shots
            .iter()
            .take(super::PAGE_SCREENSHOTS)
            .copied()
            .map(ObjectView::from)
            .collect(),
        sources: card
            .and_then(|c| c.manifest.as_ref())
            .is_some_and(|m| m.source().is_some()),
        require_seeding: card
            .and_then(|c| c.manifest.as_ref())
            .is_some_and(|m| m.require_seeding()),
        data_only: card
            .and_then(|c| c.manifest.as_ref())
            .is_some_and(|m| m.is_data_only()),
        uses: card
            .and_then(|c| c.manifest.as_ref())
            .map(|m| m.uses().iter().copied().map(GameKey).collect())
            .unwrap_or_default(),
        requirements,
    }
}
