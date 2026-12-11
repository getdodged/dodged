//! Tests of the showcase state: bounded reads, frozen curators, «Отборочные»,
//! subscriptions, the mark of a curator (with a testnet stand) and the sweep
//! of the cache.

use super::cache::tests::{track, tracked, used_at};
use super::reads::*;
use super::rules::{check_curator, FRESH_PAGE};
use super::view::*;
use super::*;
use crate::delivery::Delivery;
use crate::releases;
use crate::releases::tests::record as mutable;
use anyhow::Result;
use dodged_package::Hash;
use dodged_sdk_proto::ids::GameKey;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tonlib_core::TonAddress;

/// An object as the role leaves it: sealed in its PackStore by hash.
fn seal(dir: &Path, bytes: &[u8]) -> Hash {
    let hash = *blake3::hash(bytes).as_bytes();
    let id = dodged_net::ObjectId::from_bytes(hash);
    let store = dodged_net::PackStore::open(dir)
        .unwrap()
        .with_free_space_reserve(0);
    store.create(id, bytes.len() as u64).unwrap();
    store.write_range(id, 0, bytes).unwrap();
    hash
}

fn reference(bytes: &[u8]) -> Value {
    json!({"blake3": hex::encode(blake3::hash(bytes).as_bytes()), "size": bytes.len()})
}

/// A curator record's root and its `list.json`, in the store.
fn curator_list(dir: &Path, curator: GameKey, title: &str, list: Value) -> Hash {
    let list = serde_json::to_vec(&list).unwrap();
    seal(dir, &list);
    let manifest = json!({"format": 3, "kind": "curator-list", "gameKey": curator.to_hex(),
        "version": "1", "requires": [], "permissions": {}, "page": {"title": title},
        "payload": {"list": reference(&list), "objects": []}});
    seal(dir, &serde_json::to_vec(&manifest).unwrap())
}

/// The bytes of a game root naming `game`, with the `content` object `content`.
fn game_manifest(game: GameKey, title: &str, content: &[u8]) -> Vec<u8> {
    let manifest = json!({"format": 3, "kind": "game", "gameKey": game.to_hex(),
        "version": "1", "requires": ["native-windows-x64/1"], "permissions": {},
        "page": {"title": title},
        "payload": {"entrypoint": "Game.exe", "content": reference(content)}});
    serde_json::to_vec(&manifest).unwrap()
}

/// [`game_manifest`], in the store.
fn game_root(dir: &Path, game: GameKey, title: &str, content: &[u8]) -> Hash {
    seal(dir, &game_manifest(game, title, content))
}

fn read(game_id: u64, root: Hash, seller: u8) -> releases::Read {
    let mut record = mutable(root, 1, 0);
    record.keys.seller_payout = TonAddress::new(0, tonlib_core::TonHash::from([seller; 32]));
    releases::Read {
        game_id,
        record,
        at: 100,
    }
}

/// The Board of the family holding `places` (a record and the time its
/// place runs out), each paid at twice the fallback floor price.
pub(super) fn board_of(places: &[(GameKey, u32)]) -> BoardState {
    let family = crate::ton_reads::family();
    let place = |(key, expires_at): &(GameKey, u32)| dodged_ton::board::Proposal {
        record: key.0,
        expires_at: *expires_at,
        paid: &family.board.prices.floor_gram * 2u8,
        node_key: [0; 32],
        nodes_seq: 0,
        nodes_at: 0,
        nodes: Vec::new(),
    };
    BoardState {
        treasury: family.treasury.clone(),
        prices: family.board.prices.clone(),
        proposals: places.iter().map(place).collect(),
    }
}

type Reads = Arc<dyn Fn(GameKey) -> Result<releases::Read> + Send + Sync>;

/// A showcase on its own delivery, wired as `main` wires them.
fn state(objects: &Path, count: u64, curators: &[GameKey], reads: Reads) -> Showcase {
    let state = showcase_on(Delivery::default(), objects, count, curators, reads);
    let hints = state.clone();
    state
        .delivery
        .set_showcase_hints(move |game| hints.metadata(game));
    state
}

/// A showcase on `delivery` that reads `reads` and the store `objects`.
fn showcase_on(
    delivery: Delivery,
    objects: &Path,
    count: u64,
    curators: &[GameKey],
    reads: Reads,
) -> Showcase {
    let state = Showcase::new(delivery);
    let mut catalog = state.catalog.lock().unwrap();
    catalog.test = Some(TestSource {
        reads,
        count,
        board: Vec::new(),
        objects: objects.to_path_buf(),
        offline: false,
    });
    catalog.saved.curators = curators.to_vec();
    drop(catalog);
    state
}

const CURATOR: GameKey = GameKey([0xc0; 32]);
const PICK: GameKey = GameKey([0xa1; 32]);
const BAD: GameKey = GameKey([0xa2; 32]);

/// For the test of the wiring in `main`: a showcase on `delivery`, not wired,
/// that reads the store `dir`. Two curators are subscribed; their lists are
/// sealed in the store but have not arrived: the root of «Куратор А» is
/// asked for as request 1, the root of «Куратор Б» as request 2. The list
/// of «Куратор А» picks `pick`, whose page «Выбранная» is sealed too, and
/// marks [`BAD`]. Returns the root of that page.
pub(crate) fn awaiting_lists(delivery: Delivery, dir: &Path, pick: GameKey) -> (Showcase, Hash) {
    const OTHER: GameKey = GameKey([0xc1; 32]);
    let page = game_root(dir, pick, "Выбранная", b"content");
    let list = json!({"picks": [{"game": pick.to_hex(), "card": {"title": "Выбранная"}}],
        "labels": [{"target": BAD.to_hex(), "val": "unacceptable"}]});
    let lists = [
        (CURATOR, curator_list(dir, CURATOR, "Куратор А", list)),
        (
            OTHER,
            curator_list(dir, OTHER, "Куратор Б", json!({"picks": [], "labels": []})),
        ),
    ];
    let reads: Reads = Arc::new(move |key| {
        let list = lists.iter().find(|(curator, _)| *curator == key);
        Ok(read(7, list.map_or(page, |(_, root)| *root), 3))
    });
    let state = showcase_on(delivery, dir, 3, &[CURATOR, OTHER], reads);
    let mut catalog = state.catalog.lock().unwrap();
    for (request_id, (curator, root)) in (1..).zip(lists) {
        catalog.curators.entry(curator).or_default().read = Some(read(7, root, 3));
        let (purpose, since) = (Purpose::Curator(curator), std::time::Instant::now());
        let fetch = Fetch {
            purposes: vec![purpose],
            hash: root,
            since,
        };
        catalog.fetches.insert(request_id, fetch);
    }
    drop(catalog);
    (state, page)
}

/// What the window shows of the showcase, as the interface gets it.
pub(crate) fn window(state: &Showcase) -> Value {
    serde_json::to_value(view(state)).unwrap()
}

/// After a restart the list a curator showed last is read from the role's
/// cache when the showcase opens, before any read of TON. A curator whose
/// list is not in the cache shows nothing until the first refresh brings it.
#[test]
fn a_restart_shows_the_cached_list_before_any_read() {
    const OTHER: GameKey = GameKey([0xc1; 32]);
    let dir = tempfile::tempdir().unwrap();
    let objects = dir.path().join("objects");
    let list = json!({"picks": [{"game": BAD.to_hex(), "card": {"title": "Плохая"}}],
        "labels": [{"target": BAD.to_hex(), "val": "unacceptable"}]});
    let root = curator_list(&objects, CURATOR, "Куратор А", list);
    let reads: Reads = Arc::new(|_| panic!("TON is not read when the showcase opens"));
    let state = state(&objects, 1, &[], reads);
    // What the last session saved: two subscriptions and the lists they
    // showed (the objects of the second one have left the cache).
    let paths = dodged_core::Paths::for_test(dir.path());
    let saved = json!({"networkId": crate::ton_reads::family().network_id,
        "curators": [CURATOR.to_hex(), OTHER.to_hex()],
        "enabled": {CURATOR.to_hex(): hex::encode(root), OTHER.to_hex(): "dd".repeat(32)}});
    let file = paths.ensure_state().unwrap().join("curators.json");
    std::fs::write(file, serde_json::to_vec(&saved).unwrap()).unwrap();

    state.open(&paths).unwrap();
    let shown = view(&state);
    assert_eq!(
        (shown.curators[0].state, shown.curators[1].state),
        ("ready", "loading")
    );
    assert_eq!(shown.games[0].title, "Плохая");
    assert_eq!(shown.games[0].marks[0].curator, "Куратор А");
    // The curator of a payment for a game: a subscribed one whose shown list
    // picks it, under its one name, with the number of its games on the
    // showcase; a list that has not arrived picks nothing.
    assert_eq!(state.curators_of(BAD), [(CURATOR, "Куратор А".to_owned(), shown.games.len())]);
    assert!(state.curators_of(PICK).is_empty());
}

/// K1 is done when what the showcase reads does not grow with the number
/// of records: the curator, its picks and one page of «Отборочные»; the next
/// page only when the player scrolls. A marked game is hidden from nobody:
/// it stands at the end with the mark.
#[test]
fn showcase_reads_do_not_grow_with_the_number_of_records() {
    let dir = tempfile::tempdir().unwrap();
    let list = json!({"picks": [
            {"game": BAD.to_hex(), "card": {"title": "Плохая"}},
            {"game": PICK.to_hex(), "card": {"title": "Выбранная"}}],
        "labels": [{"target": BAD.to_hex(), "val": "unacceptable"}]});
    let root = curator_list(dir.path(), CURATOR, "Куратор А", list);
    let mut used = Vec::new();
    for count in [100, 100_000] {
        let reads = Arc::new(AtomicUsize::new(0));
        let counter = reads.clone();
        let source: Reads = Arc::new(move |key| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(if key == CURATOR {
                read(7, root, 3)
            } else {
                read(8, [0xee; 32], 3)
            })
        });
        let state = state(dir.path(), count, &[CURATOR], source);
        refresh(&state);
        used.push(reads.load(Ordering::SeqCst));
        let view = view(&state);
        assert_eq!(view.curators[0].title, "Куратор А");
        assert_eq!(view.curators[0].state, "ready");
        let titles: Vec<_> = view.games.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, vec!["Выбранная", "Плохая"], "the marked one last");
        assert_eq!(view.games[0].curators, vec!["Куратор А"]);
        assert!(view.games[0].marks.is_empty());
        assert_eq!(view.games[1].marks[0].curator, "Куратор А");
        // Without a verified page nothing of «Отборочные» is shown.
        assert!(view.fresh.is_empty());
        assert!(view.fresh_more);
        if count == 100_000 {
            // «Показать ещё»: the curator again and ten new numbers.
            state.catalog.lock().unwrap().shown_fresh += FRESH_PAGE;
            refresh(&state);
            assert_eq!(
                reads.load(Ordering::SeqCst),
                used[1] + 1 + FRESH_PAGE as usize
            );
        }
    }
    assert_eq!(used, vec![1 + 2 + FRESH_PAGE as usize; 2]);
}

/// Protocol §3.7: a frozen curator record enables no new list; after
/// the unfreeze the new list shows at once (curator lists have no hold).
#[test]
fn a_frozen_curator_keeps_the_list_it_showed() {
    let dir = tempfile::tempdir().unwrap();
    let first = curator_list(
        dir.path(),
        CURATOR,
        "Куратор",
        json!({"picks": [{"game": PICK.to_hex(), "card": {"title": "Первая"}}], "labels": []}),
    );
    let second = curator_list(
        dir.path(),
        CURATOR,
        "Куратор",
        json!({"picks": [{"game": BAD.to_hex(), "card": {"title": "Вторая"}}], "labels": []}),
    );
    let current = Arc::new(Mutex::new((first, false)));
    let shared = current.clone();
    let source: Reads = Arc::new(move |key| {
        let (root, frozen) = *shared.lock().unwrap();
        let mut read = read(7, if key == CURATOR { root } else { [0xee; 32] }, 3);
        read.record.frozen = frozen && key == CURATOR;
        Ok(read)
    });
    let state = state(dir.path(), 1, &[CURATOR], source);
    let titles = |state: &Showcase| {
        let view = view(state);
        view.games
            .iter()
            .map(|g| g.title.clone())
            .collect::<Vec<_>>()
    };
    refresh(&state);
    assert_eq!(titles(&state), vec!["Первая"]);
    *current.lock().unwrap() = (second, true);
    refresh(&state);
    assert_eq!(titles(&state), vec!["Первая"]);
    assert!(view(&state).curators[0].frozen);
    *current.lock().unwrap() = (second, false);
    refresh(&state);
    assert_eq!(titles(&state), vec!["Вторая"]);
    // A record that sells something is no curator.
    let priced: Reads = Arc::new(|_| {
        let mut read = read(7, [0xee; 32], 3);
        read.record.price = num_bigint::BigUint::from(1u8);
        Ok(read)
    });
    let state = self::state(dir.path(), 1, &[CURATOR], priced);
    refresh(&state);
    let view = view(&state);
    assert_eq!(view.curators[0].state, "error");
    assert!(view.curators[0].error.as_ref().unwrap().contains("цена"));
}

/// A frozen curator record keeps the list it showed also when the showcase
/// reads the same record as a card: its number is among «Отборочные» here.
#[test]
fn a_frozen_curator_among_new_arrivals_keeps_the_list_it_showed() {
    let dir = tempfile::tempdir().unwrap();
    let curator = crate::ton_reads::game_key_by_id(1).unwrap();
    let list = |pick: GameKey, title: &str| json!({"picks": [{"game": pick.to_hex(), "card": {"title": title}}], "labels": []});
    let first = curator_list(dir.path(), curator, "Куратор", list(PICK, "Первая"));
    let second = curator_list(dir.path(), curator, "Куратор", list(BAD, "Вторая"));
    let current = Arc::new(Mutex::new((first, false)));
    let shared = current.clone();
    let source: Reads = Arc::new(move |key| {
        let (root, frozen) = *shared.lock().unwrap();
        let mut read = read(1, if key == curator { root } else { [0xee; 32] }, 3);
        read.record.frozen = frozen && key == curator;
        Ok(read)
    });
    // Two records: №1, the curator, is in the window of «Отборочные».
    let state = state(dir.path(), 2, &[curator], source);
    let titles = |state: &Showcase| {
        let view = view(state);
        let games = view.games.iter().map(|g| g.title.clone());
        games.collect::<Vec<_>>()
    };
    refresh(&state);
    assert_eq!(titles(&state), vec!["Первая"]);
    // A thief published a list; the guardian froze the record. Later the
    // cards are read again.
    *current.lock().unwrap() = (second, true);
    for card in state.catalog.lock().unwrap().cards.values_mut() {
        card.read_at = None;
    }
    refresh(&state);
    assert_eq!(titles(&state), vec!["Первая"]);
    assert!(view(&state).curators[0].frozen);
    // A free game record is no curator: its root is not a list.
    let game = game_root(dir.path(), PICK, "Игра", b"content");
    let free: Reads = Arc::new(move |_| Ok(read(7, game, 3)));
    let state = self::state(dir.path(), 1, &[PICK], free);
    refresh(&state);
    let curator = &view(&state).curators[0];
    assert_eq!(curator.state, "error");
    assert!(curator.error.as_ref().unwrap().contains("не список"));
}

/// «Отборочные»: a verified page shows; a record with the same `content`
/// as a lower number and another seller is a folded copy.
#[test]
fn new_arrivals_fold_copies_of_lower_records() {
    let dir = tempfile::tempdir().unwrap();
    let (one, two) = (
        crate::ton_reads::game_key_by_id(1).unwrap(),
        crate::ton_reads::game_key_by_id(2).unwrap(),
    );
    let roots = [
        game_root(dir.path(), one, "Оригинал", b"same bytes"),
        game_root(dir.path(), two, "Копия", b"same bytes"),
    ];
    let source: Reads = Arc::new(move |key| {
        Ok(if key == one {
            read(1, roots[0], 3)
        } else {
            read(2, roots[1], 4)
        })
    });
    let state = state(dir.path(), 3, &[], source);
    refresh(&state);
    let view = view(&state);
    assert_eq!(
        view.fresh
            .iter()
            .map(|g| g.title.as_str())
            .collect::<Vec<_>>(),
        vec!["Оригинал"]
    );
    assert_eq!(view.fresh.len(), 1);
    assert!(view.fresh[0].verified);
    let catalog = state.catalog.lock().unwrap();
    assert_eq!(catalog.metadata(one).unwrap().title, "Оригинал");
}

const DAY: u32 = 86_400;

/// A proven read of record `game_id`: its release `root` was published `age`
/// seconds before the proof block.
fn aged(game_id: u64, root: Hash, age: u32) -> releases::Read {
    let at = 100 * DAY;
    releases::Read {
        game_id,
        record: mutable(root, 1, at - age),
        at,
    }
}

/// Lets every card be read again by the next refresh.
fn read_cards_again(state: &Showcase) {
    for card in state.catalog.lock().unwrap().cards.values_mut() {
        card.read_at = None;
    }
}

/// «Отборочные» (policy §6): a record is there while its release was
/// published at most 14 days ago. An older one is shown no more and nothing
/// of it is kept: no root, no page. A record a curator of the player picked
/// stands among the picks whatever its age, and not in «Отборочные».
#[test]
fn qualifying_lists_a_release_for_14_days_and_keeps_nothing_of_an_older_one() {
    let dir = tempfile::tempdir().unwrap();
    let [young, old, picked] = [1, 2, 3].map(|id| crate::ton_reads::game_key_by_id(id).unwrap());
    let pages = [
        game_root(dir.path(), young, "Молодая", b"one"),
        game_root(dir.path(), old, "Старая", b"two"),
        game_root(dir.path(), picked, "Выбранная давно", b"three"),
    ];
    let list = json!({"picks": [{"game": picked.to_hex(), "card": {"title": "Из списка"}}],
        "labels": []});
    let list = curator_list(dir.path(), CURATOR, "Куратор", list);
    let age = Arc::new(Mutex::new(14 * DAY));
    let shared = age.clone();
    let source: Reads = Arc::new(move |key| {
        Ok(match key {
            key if key == young => aged(1, pages[0], DAY),
            key if key == old => aged(2, pages[1], *shared.lock().unwrap()),
            key if key == picked => aged(3, pages[2], 30 * DAY),
            _ => read(7, list, 3),
        })
    });
    let state = state(dir.path(), 4, &[CURATOR], source);
    let shown = |state: &Showcase| {
        let view = view(state);
        let titles = |games: &[GameView]| games.iter().map(|g| g.title.clone()).collect::<Vec<_>>();
        (titles(&view.games), titles(&view.fresh))
    };
    let both = ["Старая".to_owned(), "Молодая".to_owned()];
    refresh(&state);
    // The page of the pick is read by the thread its list started.
    let started = std::time::Instant::now();
    while shown(&state).0 != ["Выбранная давно"] {
        assert!(started.elapsed() < Duration::from_secs(20), "no page");
        std::thread::sleep(Duration::from_millis(10));
    }
    // 14 days to the second: still there. The pick is 30 days old.
    assert_eq!(shown(&state).1, both);

    *age.lock().unwrap() += 1;
    read_cards_again(&state);
    refresh(&state);
    let (picks, fresh) = shown(&state);
    assert_eq!(picks, ["Выбранная давно"]);
    assert_eq!(fresh, both[1..].to_vec());
    let catalog = state.catalog.lock().unwrap();
    let card = &catalog.cards[&old];
    assert!(card.root.is_none() && card.manifest.is_none());
    assert_eq!(card.game_id, Some(2), "the record itself is still read");
    assert_eq!(catalog.cards[&picked].root, Some(pages[2]));
}

/// A record that left «Отборочные» leaves the cache: once its release is
/// older than 14 days its page and its cover are no longer what the showcase
/// shows, and the sweep of a cache over the cap removes them — not those of
/// a record still there, used as long ago.
#[test]
fn the_page_and_cover_of_a_record_that_left_qualifying_leave_the_cache() {
    use dodged_ipc::Request;
    let dir = tempfile::tempdir().unwrap();
    let objects = dir.path().join("objects");
    let delivery = Delivery::default();
    delivery
        .open_library(&dodged_core::Paths::for_test(dir.path()))
        .unwrap();
    delivery.with_sink_role();
    let [young, old] = [1, 2].map(|id| crate::ton_reads::game_key_by_id(id).unwrap());
    // A page with a cover, both in the store: its root and the cover.
    let page = |game: GameKey, cover: &[u8]| {
        let manifest = json!({"format": 3, "kind": "game", "gameKey": game.to_hex(),
            "version": "1", "requires": ["native-windows-x64/1"], "permissions": {},
            "page": {"title": "Игра", "cover": reference(cover)},
            "payload": {"entrypoint": "Game.exe", "content": reference(cover)}});
        let root = seal(&objects, &serde_json::to_vec(&manifest).unwrap());
        [root, seal(&objects, cover)]
    };
    let (kept, left) = (page(young, b"young cover"), page(old, b"old cover"));
    let age = Arc::new(Mutex::new(14 * DAY));
    let shared = age.clone();
    let reads: Reads = Arc::new(move |key| {
        Ok(if key == young {
            aged(1, kept[0], DAY)
        } else {
            aged(2, left[0], *shared.lock().unwrap())
        })
    });
    let state = showcase_on(delivery.clone(), &objects, 3, &[], reads);
    {
        // 400 MiB of 256, all used at the same second long ago.
        let mut catalog = state.catalog.lock().unwrap();
        for hash in kept.into_iter().chain(left) {
            track(&mut catalog, hash, 100, 1);
        }
    }
    let removals = || {
        let sent = delivery.sent_requests().into_iter();
        let mut removed: Vec<Hash> = sent
            .filter_map(|request| match request {
                Request::RemoveObject { hash } => Some(hash),
                _ => None,
            })
            .collect();
        removed.sort();
        removed
    };
    // Both records are in «Отборочные»: everything is shown, nothing goes.
    refresh(&state);
    assert_eq!(view(&state).fresh.len(), 2);
    assert!(removals().is_empty());

    *age.lock().unwrap() += 1;
    read_cards_again(&state);
    refresh(&state);
    assert_eq!(view(&state).fresh.len(), 1);
    let mut gone = left.to_vec();
    gone.sort();
    assert_eq!(removals(), gone);
    let mut stay = kept.to_vec();
    stay.sort();
    assert_eq!(tracked(&state.catalog.lock().unwrap()), stay);
    let _ = delivery.stop_role();
}

/// «Отборочные» read the last 200 numbers at most, however far the player
/// scrolls: a record below them is never read.
#[test]
fn records_below_the_last_200_numbers_are_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let read = Arc::new(Mutex::new(Vec::new()));
    let seen = read.clone();
    let source: Reads = Arc::new(move |key| {
        seen.lock().unwrap().push(key);
        anyhow::bail!("no such record")
    });
    let state = state(dir.path(), 1000, &[], source);
    state.catalog.lock().unwrap().shown_fresh = 1000;
    refresh(&state);
    let last: Vec<GameKey> = (800..1000)
        .rev()
        .map(|id| crate::ton_reads::game_key_by_id(id).unwrap())
        .collect();
    assert_eq!(*read.lock().unwrap(), last);
    let view = view(&state);
    assert!(view.fresh.is_empty() && !view.fresh_more);
}

/// The curator fixture of K1 in testnet (`defaultCurator` of
/// `config/support-testnet.json`, `catalog/testnet/`):
/// price 0 and `invoiceKey` 0, its current release is this manifest; the
/// showcase reads it with proofs and shows its picks — the records A and
/// B of C3a — with its label on B. The objects lie in a local store, as
/// a seeder would hand them over.
/// `cargo test -p dodged testnet_curator -- --ignored --nocapture`
#[test]
#[ignore = "real testnet: reads the curator fixture record and the records it picks"]
fn testnet_curator_fixture_is_read_with_proofs() {
    let manifest = include_bytes!("testnet/manifest.json");
    let list = include_bytes!("testnet/list.json");
    let parsed: serde_json::Value = serde_json::from_slice(manifest).unwrap();
    let curator = GameKey::from_hex(parsed["gameKey"].as_str().unwrap()).unwrap();
    let read = crate::ton_reads::release_record(curator).unwrap();
    check_curator(&read).unwrap();
    let (root, activation) = read.current().unwrap();
    println!(
        "curator #{} root {} activationAt {activation}, block {}",
        read.game_id,
        hex::encode(root),
        read.at
    );
    assert_eq!(&root, blake3::hash(manifest).as_bytes());
    let dir = tempfile::tempdir().unwrap();
    seal(dir.path(), manifest);
    seal(dir.path(), list);
    let count = crate::ton_reads::game_count().unwrap();
    let source: Reads = Arc::new(crate::ton_reads::release_record);
    let state = state(dir.path(), count, &[curator], source);
    refresh(&state);
    let view = view(&state);
    assert_eq!(view.curators[0].title, "DODGED · тестовый куратор");
    assert_eq!(view.curators[0].game_id, Some(read.game_id));
    // The picks by their keys in the list: record numbers stay in
    // testnet-state only.
    let listed: serde_json::Value = serde_json::from_slice(list).unwrap();
    let key = |n: usize| listed["picks"][n]["game"].as_str().unwrap().to_owned();
    assert!(view.games.iter().all(|g| g.game_id.is_some()));
    let picks: Vec<_> = view
        .games
        .iter()
        .map(|g| (g.game_key.to_hex(), g.title.clone(), g.marks.len()))
        .collect();
    println!("picks {picks:?}, Отборочные {}", view.fresh.len());
    assert_eq!(
        picks,
        vec![
            (key(0), "DODGED Test Paid".to_owned(), 0),
            (key(1), "DODGED Test B".to_owned(), 0)
        ]
    );
    // The test records have no seeded page: «Отборочные» stay empty.
    assert!(view.fresh.is_empty());
}

/// Unsubscribing drops the curator from the saved subscriptions, its enabled
/// list and its shown picks, and persists the change across restarts.
#[test]
fn unsubscribing_removes_curator_and_persists() {
    let dir = tempfile::tempdir().unwrap();
    let paths = dodged_core::Paths::for_test(dir.path());
    let list = json!({"picks": [{"game": PICK.to_hex(), "card": {"title": "Игра"}}],
        "labels": []});
    let root = curator_list(dir.path(), CURATOR, "Куратор", list);
    let source: Reads =
        Arc::new(move |key| Ok(read(7, if key == CURATOR { root } else { [0xee; 32] }, 3)));
    let state = state(dir.path(), 1, &[CURATOR], source.clone());
    state.open(&paths).unwrap();
    super::commands::subscribe(&mut state.locked(), CURATOR).unwrap();
    refresh(&state);
    assert_eq!(view(&state).curators.len(), 1);
    assert_eq!(view(&state).games.len(), 1);
    super::commands::unsubscribe(&state, CURATOR).unwrap();
    assert!(view(&state).curators.is_empty());
    assert!(view(&state).games.is_empty());
    assert!(state.locked().saved.curators.is_empty());
    assert!(!state.locked().saved.enabled.contains_key(&CURATOR));
    let again = state_with_nothing_unopened(dir.path());
    again.open(&paths).unwrap();
    assert!(again.locked().saved.curators.is_empty());
}

/// A mark carries «№gameId · первые 8 hex GameKey» next to the name.
#[test]
fn a_mark_names_its_curator_with_number_and_key() {
    let dir = tempfile::tempdir().unwrap();
    let list = json!({"picks": [{"game": PICK.to_hex(), "card": {"title": "Игра"}}],
        "labels": [{"target": PICK.to_hex(), "val": "unacceptable"}]});
    let root = curator_list(dir.path(), CURATOR, "Иван", list);
    let source: Reads =
        Arc::new(move |key| Ok(read(7, if key == CURATOR { root } else { [0xee; 32] }, 3)));
    let state = state(dir.path(), 1, &[CURATOR], source);
    refresh(&state);
    let view = view(&state);
    let mark = &view.games[0].marks[0];
    assert_eq!(mark.curator, "Иван");
    assert_eq!(mark.tag, "№7 · c0c0c0c0");
}

/// B18, the sweep end to end. An earlier session left the cache over the
/// cap. After a refresh the role is asked to remove exactly the least
/// recently used objects until the rest fits: not what the showcase shows
/// (the curator's root, its list, the cover of its pick), not an object of a
/// library game, of the publish journal or of a running download, however
/// old. A page that arrives from the network is tracked from then on. While
/// the showcase still awaits an object nothing is removed: the refresh after
/// it settled sweeps.
#[test]
fn a_refresh_over_the_cap_removes_the_least_recently_used() {
    use dodged_ipc::{Event, Request};
    let dir = tempfile::tempdir().unwrap();
    let objects = dir.path().join("objects");
    let paths = dodged_core::Paths::for_test(dir.path());
    let delivery = Delivery::default();
    delivery.open_library(&paths).unwrap();
    delivery.with_sink_role();

    // The showcase: one curator, its pick with a cover; the page of the pick
    // is not in the cache yet.
    let cover = b"cover".as_slice();
    let list = json!({"picks": [{"game": PICK.to_hex(),
        "card": {"title": "Выбранная", "cover": reference(cover)}}], "labels": []});
    let list = serde_json::to_vec(&list).unwrap();
    let manifest = json!({"format": 3, "kind": "curator-list", "gameKey": CURATOR.to_hex(),
        "version": "1", "requires": [], "permissions": {}, "page": {"title": "Куратор"},
        "payload": {"list": reference(&list), "objects": [reference(cover)]}});
    let shown = [
        seal(&objects, &serde_json::to_vec(&manifest).unwrap()),
        seal(&objects, &list),
        seal(&objects, cover),
    ];
    let page = game_manifest(PICK, "Страница", b"content");
    let page_hash = *blake3::hash(&page).as_bytes();
    let root = shown[0];
    let reads: Reads = Arc::new(move |key| {
        if key == CURATOR {
            Ok(read(7, root, 3))
        } else if key == PICK {
            Ok(read(8, page_hash, 3))
        } else {
            anyhow::bail!("no such record")
        }
    });

    // What delivery holds: a library game (its root and a pack), a root of
    // the publish journal, a download of a game and one of the showcase.
    let game = crate::ton_reads::game_key_by_id(5).unwrap();
    let held: [Hash; 5] = [[0x11; 32], [0x12; 32], [0x13; 32], [0x14; 32], [0x15; 32]];
    let installed = delivery.library_mut(|library| {
        library.start_release(game, held[0], 1)?;
        std::fs::write(library.pack_path(&held[1]), b"pack")?;
        crate::delivery::mark_installed(library, game, vec![(held[1], 4)])
    });
    installed.unwrap();
    delivery.journal_publish(game, held[2]).unwrap();
    delivery.downloading(Some(game), held[3]);
    delivery.downloading(None, held[4]);

    let state = showcase_on(delivery.clone(), &objects, 1, &[CURATOR], reads);
    let journal = paths.ensure_state().unwrap().join("showcase-cache.json");
    let (older, old, recent, small): (Hash, Hash, Hash, Hash) =
        ([0x21; 32], [0x22; 32], [0x23; 32], [0x24; 32]);
    {
        let mut catalog = state.catalog.lock().unwrap();
        catalog.cache = super::cache::Journal::open(journal.clone());
        // 390 MiB of 256: the oldest are what is shown and what is held.
        for hash in shown.into_iter().chain(held) {
            track(&mut catalog, hash, 20, 1);
        }
        track(&mut catalog, older, 60, 2);
        track(&mut catalog, old, 60, 3);
        track(&mut catalog, recent, 100, 4);
        track(&mut catalog, small, 10, 5);
    }
    let removals = |delivery: &Delivery| {
        let sent = delivery.sent_requests().into_iter();
        let removed = sent.filter_map(|request| match request {
            Request::RemoveObject { hash } => Some(hash),
            _ => None,
        });
        removed.collect::<Vec<Hash>>()
    };

    // An object is awaited (a cover, say): the showcase has not settled, and
    // the refresh removes nothing, over the cap as the cache is.
    let awaited = Fetch {
        purposes: vec![Purpose::Image],
        hash: [0x77; 32],
        since: std::time::Instant::now(),
    };
    let waits = |fetch| match fetch {
        Some(fetch) => state
            .catalog
            .lock()
            .unwrap()
            .fetches
            .insert(u64::MAX, fetch),
        None => state.catalog.lock().unwrap().fetches.remove(&u64::MAX),
    };
    waits(Some(awaited));
    refresh(&state);
    assert!(removals(&delivery).is_empty());
    assert_eq!(tracked(&state.catalog.lock().unwrap()).len(), 12);

    // The page of the pick comes from the network: it is tracked with the
    // size the role reports, on disk at once.
    let asked = || {
        let catalog = state.catalog.lock().unwrap();
        let mut fetches = catalog.fetches.iter();
        fetches.find_map(|(id, fetch)| (fetch.hash == page_hash).then_some(*id))
    };
    let started = std::time::Instant::now();
    let request_id = loop {
        match asked() {
            Some(request_id) => break request_id,
            None if started.elapsed() > Duration::from_secs(20) => panic!("page not asked for"),
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    seal(&objects, &page);
    on_event(
        &state,
        &Event::DownloadComplete {
            request_id,
            hash: page_hash,
            total_bytes: page.len() as u64,
            downloaded_bytes: page.len() as u64,
            providers_used: 1,
        },
    );
    assert_eq!(view(&state).games[0].title, "Страница");
    assert!(tracked(&state.catalog.lock().unwrap()).contains(&page_hash));
    let saved = || -> std::collections::BTreeMap<String, Value> {
        serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap()
    };
    assert_eq!(saved()[&hex::encode(page_hash)]["size"], page.len());

    // Nothing is awaited any more: the refresh sweeps. What `main` holds
    // (the bases of working folders) stays, oldest as it is.
    state.hold(move || std::collections::BTreeSet::from([older]));
    waits(None);
    refresh(&state);
    // 390 → 330 is still over; the second brings the rest under.
    assert_eq!(removals(&delivery), vec![old, recent]);
    let kept = shown.into_iter().chain(held).chain([older, small, page_hash]);
    let mut left: Vec<Hash> = kept.collect();
    left.sort();
    assert_eq!(tracked(&state.catalog.lock().unwrap()), left);
    // The journal is on disk when the refresh ends.
    let saved = saved();
    assert_eq!(saved.len(), left.len());
    let used = |hash: &Hash| saved[&hex::encode(hash)]["used"].as_u64().unwrap();
    assert!(
        shown.iter().all(|hash| used(hash) > 5),
        "read at the refresh"
    );
    assert!(held.iter().all(|hash| used(hash) == 1), "never read here");

    // Under the cap now: the next refresh removes nothing more.
    refresh(&state);
    assert_eq!(removals(&delivery).len(), 2);
    let _ = delivery.stop_role();
}

/// A showcase object that did not come leaves nothing in the role's cache:
/// when its download fails, is cancelled or expires, the role is asked to
/// remove the object — after the cancel, when there is one. An object
/// delivery holds stays, and so does one that lies in the cache sealed.
#[test]
fn an_object_that_did_not_come_leaves_the_cache() {
    use crate::delivery::Notice;
    use dodged_ipc::{Event, ObjectSize, Request};
    let dir = tempfile::tempdir().unwrap();
    let objects = dir.path().join("objects");
    let delivery = Delivery::default();
    let paths = dodged_core::Paths::for_test(dir.path());
    delivery.open_library(&paths).unwrap();
    delivery.with_sink_role();
    let reads: Reads = Arc::new(|_| anyhow::bail!("no such record"));
    let state = showcase_on(delivery.clone(), &objects, 0, &[], reads);
    // As `main` wires it: the showcase hears the role and a cancelled
    // download.
    let hears = state.clone();
    delivery.listen(move |notice| match notice {
        Notice::Role(event) => on_event(&hears, event),
        Notice::Cancelled(request_id) => cancelled(&hears, *request_id),
        _ => {}
    });
    // An awaited object, asked `age` ago.
    let ask = |hash: Hash, age: Duration| {
        let size = ObjectSize::Exact(1);
        let request_id = delivery.fetch_object(hash, size, hash).unwrap();
        let fetch = Fetch {
            purposes: vec![Purpose::Image],
            hash,
            since: std::time::Instant::now().checked_sub(age).unwrap(),
        };
        let mut catalog = state.catalog.lock().unwrap();
        catalog.fetches.insert(request_id, fetch);
        request_id
    };
    let fail = |hash: Hash| {
        let request_id = ask(hash, Duration::ZERO);
        let reason = "no providers".to_owned();
        // The role says so: delivery applies the event, then the showcase
        // hears it.
        delivery.hear(Event::DownloadFailed {
            request_id,
            hash,
            reason,
        });
    };
    let [failed, stopped, late, held]: [Hash; 4] = [0x41, 0x42, 0x43, 0x44].map(|n| [n; 32]);

    fail(failed);
    let stopped_id = ask(stopped, Duration::ZERO);
    delivery.cancel_object(stopped_id);
    // Exactly the timeout ago: an hour back would not exist on a PC up for
    // less than an hour (`Instant` counts from the start of Windows).
    let late_id = ask(late, FETCH_TIMEOUT);
    expire(&state);
    // The same object a game asked for; an object another download sealed.
    delivery.downloading(Some(crate::ton_reads::game_key_by_id(5).unwrap()), held);
    fail(held);
    fail(seal(&objects, b"sealed by another download"));

    let sent = delivery.sent_requests().into_iter();
    let ends = |request: &Request| {
        let cancel = matches!(request, Request::CancelDownload { .. });
        cancel || matches!(request, Request::RemoveObject { .. })
    };
    let cancel = |request_id| Request::CancelDownload { request_id };
    let remove = |hash| Request::RemoveObject { hash };
    assert_eq!(
        sent.filter(ends).collect::<Vec<_>>(),
        vec![
            remove(failed),
            cancel(stopped_id),
            remove(stopped),
            cancel(late_id),
            remove(late),
        ]
    );
    assert!(state.catalog.lock().unwrap().fetches.is_empty());
    let _ = delivery.stop_role();
}

/// Policy §6, the text filter where text is shown — a changed client
/// publishes anything. A page whose title, description or genre carries a
/// link, a contact or a listed word is not in «Отборочные»; picked by a
/// curator of the player it goes by «Игра №N» with no publisher text and the
/// one line about the hidden text, and so does the card title of a list
/// before the page is here. A curator whose page text fails goes by «Куратор
/// №N», in its marks too. Clean text is shown squeezed, a title of
/// «Отборочные» within 40 characters.
#[test]
fn page_text_that_fails_the_filter_is_not_shown() {
    use super::text::HIDDEN;
    let dir = tempfile::tempdir().unwrap();
    let [clean, long, linked, worded, picked] =
        [1, 2, 3, 4, 5].map(|id| crate::ton_reads::game_key_by_id(id).unwrap());
    let page = |game: GameKey, title: &str, summary: &str, genres: &[&str]| {
        let content = reference(title.as_bytes());
        let manifest = json!({"format": 3, "kind": "game", "gameKey": game.to_hex(),
            "version": "1", "requires": ["native-windows-x64/1"], "permissions": {},
            "page": {"title": title, "summary": summary, "genres": genres},
            "payload": {"entrypoint": "Game.exe", "content": content}});
        seal(dir.path(), &serde_json::to_vec(&manifest).unwrap())
    };
    let long_title = "Очень длинное название игры, которое не помещается на карточке";
    let clean_summary = "Easy to learn.\nFun to master. Урааааааа!";
    let pages = [
        page(
            clean,
            "Counter-Strike 1.6",
            clean_summary,
            &["Shooter", "Co-op"],
        ),
        page(long, long_title, "", &[]),
        page(linked, "Хорошая игра", "Качай тут: example точка com", &[]),
        page(worded, "Игра", "Описание", &["Шутер", "giveaway"]),
        page(picked, "Заходи в t.me/promo", "Описание", &["Шутер"]),
    ];
    let list = json!({"picks": [
            {"game": picked.to_hex(), "card": {"title": "Из списка"}},
            {"game": BAD.to_hex(), "card": {"title": "bit.ly/abc"}}],
        "labels": [{"target": picked.to_hex(), "val": "unacceptable"}]});
    let list = curator_list(dir.path(), CURATOR, "Подпишись: @spam_channel", list);
    let source: Reads = Arc::new(move |key| {
        let numbered = [clean, long, linked, worded, picked];
        match numbered.iter().position(|game| *game == key) {
            Some(at) => Ok(aged(at as u64 + 1, pages[at], DAY)),
            None if key == CURATOR => Ok(read(7, list, 3)),
            None => anyhow::bail!("no such record"),
        }
    });
    let state = state(dir.path(), 6, &[CURATOR], source);
    refresh(&state);
    // The marked pick stands last; its page is read by the thread its list
    // started.
    let started = std::time::Instant::now();
    while window(&state)["games"][1]["verified"] != true {
        assert!(started.elapsed() < Duration::from_secs(20), "no page");
        std::thread::sleep(Duration::from_millis(10));
    }
    let shown = window(&state);
    let hidden = json!({"title": "Игра №5", "genres": [], "summary": "", "hiddenText": HIDDEN});
    for (field, value) in hidden.as_object().unwrap() {
        assert_eq!(&shown["games"][1][field], value, "{field}");
    }
    // A hidden text hides nothing else: the card stays a card of record №5.
    assert_eq!(shown["games"][1]["gameId"], 5);
    assert_eq!(shown["games"][1]["curators"], json!(["Куратор №7"]));
    assert_eq!(shown["games"][1]["marks"][0]["curator"], "Куратор №7");
    // No page yet: the card title of the list is publisher text as well.
    let short = &BAD.to_hex()[..8];
    assert_eq!(shown["games"][0]["title"], format!("Игра {short}…"));
    assert_eq!(shown["games"][0]["hiddenText"], HIDDEN);
    assert_eq!(shown["curators"][0]["title"], "Куратор №7");
    assert_eq!(shown["curators"][0]["hiddenText"], HIDDEN);

    let fresh = shown["fresh"].as_array().unwrap();
    let titles: Vec<_> = fresh.iter().map(|game| game["title"].clone()).collect();
    let cut = "Очень длинное название игры, которое не…";
    assert_eq!(cut.chars().count(), 40);
    assert_eq!(titles, [json!(cut), json!("Counter-Strike 1.6")]);
    assert_eq!(fresh[1]["summary"], "Easy to learn.\nFun to master. Урааа!");
    assert_eq!(fresh[1]["genres"], json!(["Shooter", "Co-op"]));
    assert_eq!(fresh[1]["hiddenText"], Value::Null);

    // The library, the downloads and the removal dialog get what the
    // showcase shows: a hidden text does not come back after the install.
    let kept = |game| {
        let hints = state.metadata(game).unwrap();
        (hints.title, hints.genre)
    };
    assert_eq!(kept(picked), ("Игра №5".to_owned(), String::new()));
    assert_eq!(kept(worded), ("Игра №4".to_owned(), String::new()));
    let shooter = (
        "Counter-Strike 1.6".to_owned(),
        "Shooter · Co-op".to_owned(),
    );
    assert_eq!(kept(clean), shooter);
    // A card of the player's own list takes the same title, or empty when
    // hidden (Some so callers never fall back to an unfiltered local draft);
    // None only when no verified page has loaded yet.
    assert_eq!(
        state.pick_card(clean),
        Some(("Counter-Strike 1.6".to_owned(), None))
    );
    assert_eq!(state.pick_card(picked), Some((String::new(), None)), "hidden");
    assert_eq!(state.pick_card(BAD), None, "no page");
    // A curator has one fallback name when its own text is hidden.
    assert_eq!(view(&state).curators[0].title, "Куратор №7");
}

/// The helper of publisher text: the whole page passes or nothing of it is
/// shown; a line break is a space for the filter, so a sentence that ends a
/// line makes no link with the next line.
/// Policy §6: builds that require the same originals (`original-assets.json`,
/// by Steam AppID) are builds of one game, whatever their titles; the game
/// is named as its builds credit it most. A build without originals stands
/// alone, and no field or curator moves a build to another game.
#[test]
fn builds_of_one_original_are_one_game() {
    let dir = tempfile::tempdir().unwrap();
    let [remaster, deluxe, classic, stories, own] =
        [1, 2, 3, 4, 5].map(|id| crate::ton_reads::game_key_by_id(id).unwrap());
    let curator = crate::ton_reads::game_key_by_id(8).unwrap();
    let page = |game: GameKey, title: &str, original: Option<(u32, &str)>| {
        let mut manifest = json!({"format": 3, "kind": "game", "gameKey": game.to_hex(),
            "version": "1", "requires": ["native-windows-x64/1"], "permissions": {},
            "page": {"title": title},
            "payload": {"entrypoint": "Game.exe", "content": reference(&game.0)}});
        if let Some((app, credit)) = original {
            let assets = serde_json::to_vec(&json!({"schema": 1, "profile": "fixture-v1",
                "sources": [{"id": "base", "product": {"provider": "steam", "appId": app},
                "variants": [{"id": "v", "files": [{"path": "data.bin", "size": 1,
                "blake3": hex::encode(blake3::hash(b"x").as_bytes())}]}]}]})).unwrap();
            seal(dir.path(), &assets);
            manifest["requires"] = json!(["native-windows-x64/1", "byoa/1"]);
            manifest["payload"]["originalAssets"] = reference(&assets);
            if !credit.is_empty() {
                manifest["page"]["attribution"] = json!({"independentProject": true,
                    "sources": [{"source": "base", "title": credit}]});
            }
        }
        seal(dir.path(), &serde_json::to_vec(&manifest).unwrap())
    };
    let pages = [
        page(remaster, "VC Remastered", Some((12110, "GTA Vice City"))),
        page(deluxe, "GTA Vice City Deluxe", Some((12110, "GTA Vice City"))),
        page(classic, "VC Classic", Some((12110, "Grand Theft Auto: Vice City"))),
        page(stories, "VCS Port", Some((12120, ""))),
        page(own, "GTA Vice City", None),
    ];
    let picks: Vec<Value> = [remaster, deluxe, classic, stories, own]
        .iter()
        .map(|game| json!({"game": game.to_hex(), "card": {"title": "Сборка"}}))
        .collect();
    let root = curator_list(dir.path(), curator, "Куратор", json!({"picks": picks, "labels": []}));
    let source: Reads = Arc::new(move |key| {
        let games = [remaster, deluxe, classic, stories, own];
        match games.iter().position(|game| *game == key) {
            Some(at) => Ok(aged(at as u64 + 1, pages[at], DAY)),
            None if key == curator => Ok(read(8, root, 3)),
            None => anyhow::bail!("no such record"),
        }
    });
    let state = state(dir.path(), 5, &[curator], source);
    refresh(&state);
    let started = std::time::Instant::now();
    let shown = loop {
        let shown = window(&state);
        let games = shown["games"].as_array().cloned().unwrap_or_default();
        let grouped = games.iter().filter(|game| !game["groupKey"].is_null()).count();
        if games.len() == 5 && grouped == 4 {
            break games;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "no originals");
        std::thread::sleep(Duration::from_millis(10));
    };
    let of = |key: GameKey| shown.iter().find(|game| game["gameKey"] == key.to_hex()).unwrap();
    let group = |key: GameKey| (of(key)["group"].clone(), of(key)["groupKey"].clone());
    let vice = (json!("GTA Vice City"), json!("steam:12110"));
    // The title «Deluxe» and another spelling of the credit change nothing.
    assert_eq!(group(remaster), vice);
    assert_eq!(group(deluxe), vice);
    assert_eq!(group(classic), vice);
    // Another original is another game; without a credit — by its number.
    assert_eq!(group(stories), (json!("Steam · AppID 12120"), json!("steam:12120")));
    // A title is no fact: a build without originals stands alone.
    assert_eq!(group(own), (Value::Null, Value::Null));
}

#[test]
fn publisher_text_is_shown_whole_or_not_at_all() {
    use super::text::{fails, nameless, refused, text_shown as shown};
    use dodged_sdk_proto::text::Spam;
    let genres = ["Шутер".to_owned()];
    let text = shown("Игра!!!!!!", "Great fun.\nPro tip", &genres).unwrap();
    assert_eq!(text.title, "Игра!!!");
    assert_eq!(text.summary, "Great fun.\nPro tip");
    assert_eq!(text.genres, genres);
    assert_eq!(fails("Great fun.Pro tip"), Some(Spam::Link));
    assert_eq!(fails("example\n. com"), Some(Spam::Link));
    for (title, summary, genre, place) in [
        ("Agar.io", "", "", "названии"),
        ("Игра", "+7 (999) 123-45-67", "", "описании"),
        ("Игра", "", "казино", "жанре"),
    ] {
        let genres = [genre.to_owned()];
        let found = refused(title, summary, &genres);
        assert_eq!(found.map(|(place, _)| place), Some(place));
        assert!(shown(title, summary, &genres).is_none());
    }
    assert_eq!(nameless("Игра", Some(12), PICK), "Игра №12");
    assert_eq!(nameless("Куратор", None, PICK), "Куратор a1a1a1a1…");
}

/// Policy §6: the screenshots of a page are asked from the seeders of its
/// release only when the page of the game is opened — the showcase asks for
/// the page alone («Отборочные» show no cover). The page says the release of the record, and at
/// most eight screenshots; a card without a page has none.
#[test]
fn screenshots_are_asked_for_when_the_page_of_the_game_is_opened() {
    let dir = tempfile::tempdir().unwrap();
    let objects = dir.path().join("objects");
    let delivery = Delivery::default();
    delivery
        .open_library(&dodged_core::Paths::for_test(dir.path()))
        .unwrap();
    delivery.with_sink_role();
    let [game, bare] = [1, 2].map(|id| crate::ton_reads::game_key_by_id(id).unwrap());
    let shots: Vec<Vec<u8>> = (0..10u8).map(|n| vec![n; 20]).collect();
    let cover = b"own cover".as_slice();
    let manifest = json!({"format": 3, "kind": "game", "gameKey": game.to_hex(),
        "version": "1", "requires": ["native-windows-x64/1"], "permissions": {},
        "page": {"title": "Игра", "cover": reference(cover),
            "screenshots": shots.iter().map(|shot| reference(shot)).collect::<Vec<_>>()},
        "payload": {"entrypoint": "Game.exe", "content": reference(b"content")}});
    let root = seal(&objects, &serde_json::to_vec(&manifest).unwrap());
    // The first screenshot is in the cache already; the others are not.
    seal(&objects, &shots[0]);
    let reads: Reads = Arc::new(move |key| match key {
        key if key == game => {
            let mut read = aged(1, root, DAY);
            read.record.current.as_mut().unwrap().release_id = 4;
            Ok(read)
        }
        _ => anyhow::bail!("no such record"),
    });
    let state = showcase_on(delivery.clone(), &objects, 3, &[], reads);
    let awaited = |state: &Showcase| {
        let catalog = state.catalog.lock().unwrap();
        let mut hashes: Vec<Hash> = catalog.fetches.values().map(|f| f.hash).collect();
        hashes.sort();
        hashes
    };
    let hash = |bytes: &[u8]| *blake3::hash(bytes).as_bytes();

    refresh(&state);
    let none: [Hash; 0] = [];
    assert_eq!(awaited(&state), none, "«Отборочные» ask for no cover");
    let page = |key| serde_json::to_value(super::view::page(&state, key)).unwrap();
    open_page(&state, bare);
    assert_eq!(awaited(&state), none);
    assert_eq!(page(bare)["screenshots"], json!([]));
    assert_eq!(page(bare)["releaseId"], Value::Null);

    open_page(&state, game);
    let mut wanted: Vec<Hash> = shots[1..8].iter().map(|shot| hash(shot)).collect();
    wanted.sort();
    assert_eq!(awaited(&state), wanted);
    // Opening the page again asks for nothing twice.
    open_page(&state, game);
    assert_eq!(awaited(&state).len(), 7);
    let shown = page(game);
    assert_eq!(shown["screenshots"].as_array().unwrap().len(), 8);
    assert_eq!(shown["screenshots"][0], reference(&shots[0]));
    assert_eq!(shown["releaseId"], 4);
    assert_eq!(
        shown["activationAt"],
        aged(1, root, DAY).record.current.unwrap().activation_at
    );
    assert_eq!(shown["hiddenText"], Value::Null);
    let _ = delivery.stop_role();
}

/// The header and the hero of a page (formats of Steam) are in the card. The
/// showcase asks for neither: the header is asked for when the window shows
/// it (the banner, `catalog_image`) and the hero when the page opens. A
/// picture no verified page names as its header is not asked for by
/// `catalog_image`.
#[test]
fn the_header_comes_when_shown_and_the_hero_when_the_page_opens() {
    use super::commands::image;
    let dir = tempfile::tempdir().unwrap();
    let objects = dir.path().join("objects");
    let delivery = Delivery::default();
    delivery
        .open_library(&dodged_core::Paths::for_test(dir.path()))
        .unwrap();
    delivery.with_sink_role();
    let game = crate::ton_reads::game_key_by_id(1).unwrap();
    let [cover, header, hero] = [b"own cover".as_slice(), b"own header", b"own hero"];
    let manifest = json!({"format": 3, "kind": "game", "gameKey": game.to_hex(),
        "version": "1", "requires": ["native-windows-x64/1"], "permissions": {},
        "page": {"title": "Игра", "cover": reference(cover), "header": reference(header),
            "hero": reference(hero)},
        "payload": {"entrypoint": "Game.exe", "content": reference(b"content")}});
    let root = seal(&objects, &serde_json::to_vec(&manifest).unwrap());
    let reads: Reads = Arc::new(move |key| match key {
        key if key == game => Ok(aged(1, root, DAY)),
        _ => anyhow::bail!("no such record"),
    });
    let state = showcase_on(delivery.clone(), &objects, 3, &[], reads);
    let awaited = |state: &Showcase| {
        let catalog = state.catalog.lock().unwrap();
        let mut hashes: Vec<Hash> = catalog.fetches.values().map(|f| f.hash).collect();
        hashes.sort();
        hashes
    };
    let hash = |bytes: &[u8]| *blake3::hash(bytes).as_bytes();
    let hex = |bytes: &[u8]| hex::encode(hash(bytes));

    refresh(&state);
    let none: [Hash; 0] = [];
    assert_eq!(awaited(&state), none, "«Отборочные» ask for no cover");
    let shown = serde_json::to_value(view(&state)).unwrap();
    let mut cards = shown["fresh"].as_array().unwrap().iter();
    let card = cards.find(|card| card["gameKey"] == json!(game)).unwrap();
    assert_eq!(card["cover"], reference(cover));
    assert_eq!(card["header"], reference(header));
    assert_eq!(card["hero"], reference(hero));

    // Neither the hero nor a stray picture is asked for by being shown.
    assert_eq!(image(&state, &hex(hero), hero.len() as u64), None);
    assert_eq!(image(&state, &hex(b"stray"), 5), None);
    assert_eq!(awaited(&state), none);
    // The banner shows the header: it is asked for, once.
    for _ in 0..2 {
        assert_eq!(image(&state, &hex(header), header.len() as u64), None);
    }
    let mut wanted = vec![hash(header)];
    assert_eq!(awaited(&state), wanted);

    open_page(&state, game);
    wanted.push(hash(hero));
    wanted.sort();
    assert_eq!(awaited(&state), wanted);
    let _ = delivery.stop_role();
}

/// The testnet fixture as somebody else's list: it holds a `note` and a
/// label `broken` this launcher never writes. The showcase reads it without
/// an error and shows its picks by their card titles; the note is shown
/// nowhere. A card without a title — a launcher writes none when the page
/// has no title it would show — goes by the name of its record, and nothing
/// is said to be hidden.
#[test]
fn a_foreign_list_is_read_whole_and_its_note_is_not_shown() {
    let manifest = include_bytes!("testnet/manifest.json");
    let list = include_bytes!("testnet/list.json");
    let text = String::from_utf8_lossy(list);
    assert!(text.contains(r#""note":"#) && text.contains(r#""val":"broken""#));
    let dir = tempfile::tempdir().unwrap();
    let root = seal(dir.path(), manifest);
    seal(dir.path(), list);
    let foreign = GameKey(dodged_package::Manifest::decode(manifest).unwrap().game_key);
    let untitled = GameKey([0xa3; 32]);
    let own = json!({"picks": [{"game": untitled.to_hex(), "card": {"title": ""}}], "labels": []});
    let own = curator_list(dir.path(), CURATOR, "Своя подборка", own);
    let source: Reads = Arc::new(move |key| match key {
        key if key == foreign => Ok(read(3, root, 3)),
        CURATOR => Ok(read(7, own, 3)),
        _ => anyhow::bail!("no such record"),
    });
    let state = state(dir.path(), 1, &[foreign, CURATOR], source);
    refresh(&state);
    let shown = window(&state);
    let curator = &shown["curators"][0];
    assert_eq!(curator["title"], "DODGED · тестовый куратор");
    assert_eq!(curator["state"], "ready");
    assert_eq!(
        (&curator["picks"], &curator["labels"]),
        (&json!(2), &json!(2))
    );
    let games = shown["games"].as_array().unwrap();
    let titles: Vec<_> = games.iter().map(|game| game["title"].clone()).collect();
    let nameless = format!("Игра {}…", &untitled.to_hex()[..8]);
    for title in ["DODGED Test Paid", "DODGED Test B", nameless.as_str()] {
        assert!(titles.contains(&json!(title)), "{title}: {titles:?}");
    }
    assert!(games.iter().all(|game| game["hiddenText"].is_null()));
    let all = shown.to_string();
    assert!(!all.contains("Тестовая платная запись") && !all.contains("note"));
}

/// Policy §6: a record of the Board is read without a subscription — its
/// name through the text filter and the games of its list as titles.
/// Nothing is subscribed or saved, the cards of its picks are not read, and
/// the showcase does not change. A subscription reads it anew.
#[test]
fn a_curator_of_the_board_is_read_without_a_subscription() {
    const LISTED: GameKey = GameKey([0xc5; 32]);
    const SPAM: GameKey = GameKey([0xc6; 32]);
    let dir = tempfile::tempdir().unwrap();
    let list = json!({"picks": [
            {"game": PICK.to_hex(), "card": {"title": "Выбранная"}},
            {"game": BAD.to_hex(), "card": {"title": "Все на example.com"}}],
        "labels": []});
    let listed_root = curator_list(dir.path(), LISTED, "С доски", list);
    let empty = || json!({"picks": [], "labels": []});
    let spam_root = curator_list(dir.path(), SPAM, "Пишите @curator_dev", empty());
    let own = curator_list(dir.path(), CURATOR, "Куратор А", empty());
    let reads = Arc::new(Mutex::new(Vec::new()));
    let seen = reads.clone();
    let source: Reads = Arc::new(move |key| {
        seen.lock().unwrap().push(key);
        match key {
            LISTED => Ok(read(9, listed_root, 0x33)),
            SPAM => Ok(read(10, spam_root, 0x34)),
            CURATOR => Ok(read(7, own, 3)),
            _ => anyhow::bail!("the cards of a curator of the board are not read"),
        }
    });
    let state = state(dir.path(), 0, &[CURATOR], source);
    let keys = [LISTED, SPAM, CURATOR];
    let board = board_of(&keys.map(|key| (key, 9_000)));
    state.catalog.lock().unwrap().board = Some((board, 0));
    read_board(&state, &keys);
    // A second look reads nothing again: the lists are here.
    read_board(&state, &keys);
    assert_eq!(*reads.lock().unwrap(), [LISTED, SPAM]);
    // The subscribed curator's list comes with the showcase, not the Board.
    read_curators(&state);

    let shown = window(&state);
    let shown = shown["board"].as_array().unwrap();
    assert_eq!(shown.len(), 3, "the subscribed curator stays on the list");
    assert_eq!(shown[2]["title"], "Куратор А");
    assert_eq!(shown[0]["title"], "С доски");
    assert_eq!(shown[0]["state"], "ready");
    assert_eq!(shown[0]["gameId"], 9);
    let nameless = format!("Игра {}…", &BAD.to_hex()[..8]);
    assert_eq!(shown[0]["games"], json!(["Выбранная", nameless]));
    assert_eq!(shown[0]["tag"], format!("№9 · {}", &LISTED.to_hex()[..8]));
    assert!(shown[0].get("payout").is_none() && shown[0].get("inviter").is_none());
    // A name that fails the filter is not shown.
    assert_eq!(shown[1]["title"], "Куратор №10");
    assert!(shown[1]["hiddenText"].is_string());

    let catalog = state.catalog.lock().unwrap();
    assert_eq!(catalog.saved.curators, [CURATOR]);
    // Only the subscribed curator's list is taken; none of the Board's.
    let enabled: Vec<_> = catalog.saved.enabled.keys().copied().collect();
    assert_eq!(enabled, [CURATOR]);
    assert!(catalog.cards.is_empty());
    drop(catalog);
    let window = window(&state);
    assert_eq!(window["curators"].as_array().unwrap().len(), 1);
    assert!(window["games"].as_array().unwrap().is_empty());

    // «Подписаться»: the curator is read anew, as any subscription; till
    // then the Board waits for it.
    let mut catalog = state.catalog.lock().unwrap();
    super::commands::subscribe(&mut catalog, LISTED).unwrap();
    assert!(!catalog.curators.contains_key(&LISTED));
    drop(catalog);
    let window = self::window(&state);
    assert!(window["board"].as_array().unwrap().len() == 2);
    assert_eq!(window["boardLoading"], true);
}

/// Policy §6, «Доска кураторов»: the records standing on the Board are read
/// as curators without a subscription. A curator list is shown with the
/// facts the launcher counts itself — its picks and the time its place
/// runs out, no count of verdicts on launcher versions; a record that is no curator
/// list (a launcher proposal, a game) is not; a curator the player is
/// subscribed to stays. Nothing is subscribed.
#[test]
fn the_curator_lists_of_the_board_are_shown_without_a_subscription() {
    const LISTED: GameKey = GameKey([0xd1; 32]);
    const GAME: GameKey = GameKey([0xd2; 32]);
    let dir = tempfile::tempdir().unwrap();
    let version = "ab".repeat(32);
    let list = json!({"picks": [{"game": PICK.to_hex(), "card": {"title": "Выбранная"}}],
        "labels": [
            {"target": BAD.to_hex(), "val": "unacceptable"},
            {"target": GAME.to_hex(), "rel": version, "release": 2, "val": "approve"}]});
    let listed = curator_list(dir.path(), LISTED, "С доски", list);
    let own = curator_list(
        dir.path(),
        CURATOR,
        "Куратор А",
        json!({"picks": [], "labels": []}),
    );
    let game = game_root(dir.path(), GAME, "Игра на доске", b"content");
    let source: Reads = Arc::new(move |key| match key {
        LISTED => Ok(read(21, listed, 0x41)),
        GAME => Ok(read(22, game, 0x42)),
        CURATOR => Ok(read(7, own, 3)),
        _ => anyhow::bail!("the cards of a curator of the board are not read"),
    });
    let state = state(dir.path(), 0, &[CURATOR], source);
    state.catalog.lock().unwrap().test.as_mut().unwrap().board =
        vec![(LISTED, 5_000), (GAME, 6_000), (CURATOR, 7_000)];
    refresh(&state);

    let window = window(&state);
    let board = window["board"].as_array().unwrap();
    assert_eq!(board.len(), 2, "the curator lists, the subscribed one too");
    assert_eq!(board[1]["gameKey"], CURATOR.to_hex());
    let line = &board[0];
    assert_eq!(line["title"], "С доски");
    assert_eq!(line["gameKey"], LISTED.to_hex());
    assert_eq!(line["tag"], format!("№21 · {}", &LISTED.to_hex()[..8]));
    assert_eq!(line["until"], 5_000);
    assert_eq!((&line["picks"], &line["labels"]), (&json!(1), &json!(2)));
    assert!(line.get("verdicts").is_none(), "no count of verdicts");
    assert_eq!(line["picked"], json!([PICK.to_hex()]));
    assert_eq!(line["games"], json!(["Выбранная"]));
    // The game of the Board got no list and never will: nothing waits.
    assert_eq!(window["boardLoading"], false);

    // Nothing is subscribed, and the showcase is the subscribed curator's.
    let catalog = state.catalog.lock().unwrap();
    assert_eq!(catalog.saved.curators, [CURATOR]);
    assert!(!catalog.saved.enabled.contains_key(&LISTED));
    drop(catalog);
    assert_eq!(window["curators"].as_array().unwrap().len(), 1);

    // «Подписаться»: the curator is read anew; the window keeps its card.
    super::commands::subscribe(&mut state.catalog.lock().unwrap(), LISTED).unwrap();
    assert_eq!(self::window(&state)["boardLoading"], true);
}

/// `Saved` as an older launcher had it: what an older version reads after
/// «Вернуть прежнюю версию», and what this version still loads from an older
/// `curators.json` without failing on legacy reviewer fields.
#[derive(Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct OldSaved {
    #[serde(default)]
    curators: Vec<GameKey>,
    #[serde(default)]
    enabled: std::collections::BTreeMap<GameKey, String>,
    #[serde(default)]
    reviewers: std::collections::BTreeMap<GameKey, u32>,
    #[serde(default)]
    seen: std::collections::BTreeMap<GameKey, u32>,
}

/// The file this launcher writes reads in the older `Saved` and an older file
/// carrying legacy `reviewers` loads cleanly into `Saved`.
#[test]
fn old_saved_reads_the_new_file() {
    let mut saved = Saved {
        curators: vec![CURATOR, PICK],
        ..Default::default()
    };
    saved.enabled.insert(CURATOR, "ab".repeat(32));
    saved.seen.insert(CURATOR, 1500);
    let file = serde_json::to_vec(&saved).unwrap();
    let old: OldSaved = serde_json::from_slice(&file).unwrap();
    assert_eq!(old.curators, [CURATOR, PICK]);
    assert_eq!(old.enabled.len(), 1);
    assert_eq!(old.seen.get(&CURATOR), Some(&1500));
    // An older file with `reviewers` still loads into the current `Saved`.
    let key = CURATOR.to_hex();
    let legacy = format!(r#"{{"curators": ["{key}"], "reviewers": {{"{key}": 1700}}}}"#);
    let loaded: Saved = serde_json::from_str(&legacy).unwrap();
    assert_eq!(loaded.curators, [CURATOR]);
}

/// `curators.json` of another network (an earlier testnet build in the same
/// data folder), or without one, is not read: subscriptions start empty, and
/// the file saved names this network.
#[test]
fn the_choices_of_another_network_start_empty() {
    let network = crate::ton_reads::family().network_id;
    let key = CURATOR.to_hex();
    for (other, kept) in [(Some(network), true), (Some(-239), false), (None, false)] {
        let dir = tempfile::tempdir().unwrap();
        let state = state_with_nothing_unopened(dir.path());
        let paths = dodged_core::Paths::for_test(dir.path());
        let file = paths.ensure_state().unwrap().join("curators.json");
        let mut saved = json!({"curators": [&key], "reviewers": {key.as_str(): 1700}});
        if let Some(other) = other {
            saved["networkId"] = other.into();
        }
        std::fs::write(&file, serde_json::to_vec(&saved).unwrap()).unwrap();
        state.open(&paths).unwrap();
        assert_eq!(state.subscription_count(), usize::from(kept), "{other:?}");
        state.locked().save().unwrap();
        let again: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(again["networkId"], network, "{other:?}");
    }
}

fn state_with_nothing_unopened(dir: &Path) -> Showcase {
    let reads: Reads = Arc::new(|_| anyhow::bail!("not read"));
    state(dir, 1, &[], reads)
}

fn state_with_nothing(dir: &Path) -> Showcase {
    let state = state_with_nothing_unopened(dir);
    state.open(&dodged_core::Paths::for_test(dir)).unwrap();
    state
}

/// Two subscribed curators whose manifests point to the same `list.json`
/// object share one download and both reach `"ready"` when it arrives.
#[test]
fn two_curators_sharing_a_list_object_both_settle() {
    use dodged_ipc::Event;
    const OTHER: GameKey = GameKey([0xc7; 32]);
    let dir = tempfile::tempdir().unwrap();
    let objects = dir.path().join("objects");
    std::fs::create_dir_all(&objects).unwrap();
    let list_bytes = serde_json::to_vec(&json!({
        "picks": [{"game": PICK.to_hex(), "card": {"title": "Выбранная"}}],
        "labels": []
    }))
    .unwrap();
    let list_hash = *blake3::hash(&list_bytes).as_bytes();
    let m1 = seal(
        &objects,
        &serde_json::to_vec(&json!({
            "format": 3, "kind": "curator-list", "gameKey": CURATOR.to_hex(),
            "version": "1", "requires": [], "permissions": {}, "page": {"title": "Первый"},
            "payload": {"list": reference(&list_bytes), "objects": []}
        }))
        .unwrap(),
    );
    let m2 = seal(
        &objects,
        &serde_json::to_vec(&json!({
            "format": 3, "kind": "curator-list", "gameKey": OTHER.to_hex(),
            "version": "1", "requires": [], "permissions": {}, "page": {"title": "Второй"},
            "payload": {"list": reference(&list_bytes), "objects": []}
        }))
        .unwrap(),
    );
    let delivery = Delivery::default();
    delivery
        .open_library(&dodged_core::Paths::for_test(dir.path()))
        .unwrap();
    delivery.with_sink_role();
    let reads: Reads = Arc::new(move |key| match key {
        CURATOR => Ok(read(1, m1, 3)),
        OTHER => Ok(read(2, m2, 4)),
        _ => anyhow::bail!("not read yet"),
    });
    let state = showcase_on(delivery.clone(), &objects, 0, &[CURATOR, OTHER], reads);
    refresh(&state);
    let request_id = {
        let catalog = state.locked();
        let (&id, fetch) = catalog
            .fetches
            .iter()
            .find(|(_, f)| f.hash == list_hash)
            .expect("shared list fetch");
        assert_eq!(fetch.purposes.len(), 2);
        id
    };
    seal(&objects, &list_bytes);
    on_event(
        &state,
        &Event::DownloadComplete {
            request_id,
            hash: list_hash,
            total_bytes: list_bytes.len() as u64,
            downloaded_bytes: list_bytes.len() as u64,
            providers_used: 1,
        },
    );
    let shown = window(&state);
    let curators = shown["curators"].as_array().unwrap();
    assert_eq!(curators.len(), 2);
    assert_eq!(curators[0]["state"], "ready");
    assert_eq!(curators[1]["state"], "ready");
    assert_eq!(shown["games"][0]["curators"], json!(["Первый", "Второй"]));
    let _ = delivery.stop_role();
}

/// Freezing a curator before its `list.json` arrives blocks the pending
/// manifest too; setting a price on an active curator drops its shown list.
#[test]
fn freezing_or_pricing_a_curator_stops_pending_and_shown_lists() {
    use dodged_ipc::Event;
    let dir = tempfile::tempdir().unwrap();
    let objects = dir.path().join("objects");
    std::fs::create_dir_all(&objects).unwrap();
    let old_root = curator_list(
        &objects,
        CURATOR,
        "Старое имя",
        json!({"picks": [{"game": PICK.to_hex(), "card": {"title": "Старая"}}], "labels": []}),
    );
    let new_list = serde_json::to_vec(&json!({
        "picks": [{"game": BAD.to_hex(), "card": {"title": "Новая"}}],
        "labels": []
    }))
    .unwrap();
    let new_list_hash = *blake3::hash(&new_list).as_bytes();
    let new_root = seal(
        &objects,
        &serde_json::to_vec(&json!({
            "format": 3, "kind": "curator-list", "gameKey": CURATOR.to_hex(),
            "version": "2", "requires": [], "permissions": {}, "page": {"title": "Новое имя"},
            "payload": {"list": reference(&new_list), "objects": []}
        }))
        .unwrap(),
    );
    let mode = Arc::new(Mutex::new((old_root, false, 0u64)));
    let mode_read = mode.clone();
    let delivery = Delivery::default();
    delivery
        .open_library(&dodged_core::Paths::for_test(dir.path()))
        .unwrap();
    delivery.with_sink_role();
    let reads: Reads = Arc::new(move |key| {
        if key == CURATOR {
            let (root, frozen, price) = *mode_read.lock().unwrap();
            let mut r = read(7, root, 3);
            r.record.frozen = frozen;
            r.record.price = price.into();
            return Ok(r);
        }
        anyhow::bail!("no card read needed")
    });
    let state = showcase_on(delivery.clone(), &objects, 0, &[CURATOR], reads);
    refresh(&state);
    assert_eq!(window(&state)["curators"][0]["title"], "Старое имя");

    // New manifest is published and read; `new_list` is not in store yet.
    *mode.lock().unwrap() = (new_root, false, 0);
    refresh(&state);
    // Before `new_list` arrives, the shown name stays matched to the old list!
    assert_eq!(window(&state)["curators"][0]["title"], "Старое имя");
    let request_id = state
        .locked()
        .fetches
        .iter()
        .find_map(|(&id, f)| (f.hash == new_list_hash).then_some(id))
        .expect("new list awaited");

    // Guardian freezes the curator record before `new_list` arrives.
    *mode.lock().unwrap() = (new_root, true, 0);
    refresh(&state);
    seal(&objects, &new_list);
    on_event(
        &state,
        &Event::DownloadComplete {
            request_id,
            hash: new_list_hash,
            total_bytes: new_list.len() as u64,
            downloaded_bytes: new_list.len() as u64,
            providers_used: 1,
        },
    );
    let shown = window(&state);
    assert_eq!(shown["curators"][0]["title"], "Старое имя");
    assert_eq!(shown["games"][0]["gameKey"], PICK.to_hex());

    // Now the curator sets a price: it ceases to be a curator, so its list and
    // payout eligibility are cleared.
    *mode.lock().unwrap() = (old_root, false, 100);
    refresh(&state);
    let shown = window(&state);
    assert_eq!(shown["curators"][0]["state"], "error");
    assert!(shown["games"].as_array().unwrap().is_empty());
    assert!(state.curators_of(PICK).is_empty());
    let _ = delivery.stop_role();
}

/// Delisted picks hide from the showcase once TON proves `listed == false`,
/// and `open_page` on an unlisted link reads TON numbers without P2P fetches.
#[test]
fn delisted_picks_hide_and_open_page_reads_ton_facts_without_p2p() {
    const DELISTED: GameKey = GameKey([0xd7; 32]);
    const LINKED: GameKey = GameKey([0xd8; 32]);
    let dir = tempfile::tempdir().unwrap();
    let root = curator_list(
        dir.path(),
        CURATOR,
        "Куратор",
        json!({
            "picks": [
                {"game": PICK.to_hex(), "card": {"title": "В продаже"}},
                {"game": DELISTED.to_hex(), "card": {"title": "Снятая"}}
            ],
            "labels": []
        }),
    );
    let game_manifest = game_root(dir.path(), PICK, "В продаже", b"a");
    let linked_manifest = [0x99; 32]; // Not in store; must NOT be fetched on open_page!
    let delivery = Delivery::default();
    delivery
        .open_library(&dodged_core::Paths::for_test(dir.path()))
        .unwrap();
    delivery.with_sink_role();
    let reads: Reads = Arc::new(move |key| match key {
        CURATOR => Ok(read(1, root, 3)),
        PICK => Ok(read(2, game_manifest, 4)),
        DELISTED => {
            let mut r = read(3, game_manifest, 5);
            r.record.listed = false;
            Ok(r)
        }
        LINKED => {
            let mut r = read(42, linked_manifest, 6);
            r.record.price = 500_000_000u64.into();
            r.record.likes = 7;
            r.record.dislikes = 1;
            Ok(r)
        }
        _ => anyhow::bail!("unknown"),
    });
    let state = showcase_on(delivery.clone(), dir.path(), 0, &[CURATOR], reads);
    refresh(&state);
    let shown = window(&state);
    let games = shown["games"].as_array().unwrap();
    assert_eq!(games.len(), 1);
    assert_eq!(games[0]["gameKey"], PICK.to_hex());

    open_page(&state, LINKED);
    let opened = serde_json::to_value(super::view::page(&state, LINKED)).unwrap();
    assert_eq!(opened["gameId"], 42);
    assert_eq!(opened["price"], "500000000");
    assert_eq!(opened["likes"], 7);
    assert_eq!(opened["dislikes"], 1);
    assert!(
        state.locked().fetches.is_empty(),
        "opening a direct link must not fetch P2P objects"
    );
    let _ = delivery.stop_role();
}

/// Policy §6: what the showcase has read takes old favorites and marks off
/// this computer — a delisted record and one whose page is not a game's at
/// once, a game whose seeders are gone after 30 days (a favorite) or 90 (a
/// mark), once it has been missed for a week. An installed game keeps its
/// favorite; a game the showcase knows nothing of keeps both; nothing ages
/// without the network; a launcher started after a long pause takes nothing
/// off by its first miss.
#[test]
fn old_favorites_and_marks_leave_by_what_the_showcase_read() {
    let key = |n: u8| GameKey([n; 32]);
    let (sold, delisted, not_game, month, quarter, unknown, installed, pause) =
        (key(1), key(2), key(3), key(4), key(5), key(6), key(7), key(8));
    let now = 1_000 * 86_400;
    let mut c = Catalog::default();
    let card = |listed: bool, not_game: bool| Record {
        price: Some("0".into()),
        listed,
        not_game,
        ..Record::default()
    };
    c.cards.insert(sold, card(true, false));
    c.cards.insert(delisted, card(false, false));
    c.cards.insert(not_game, card(true, true));
    c.cards.insert(installed, card(false, false));
    // A card whose record was not read yet says nothing of the sale.
    c.cards.insert(unknown, Record::default());
    let day = 86_400;
    c.saved.fetched.insert(month, now - 31 * day);
    c.saved.fetched.insert(quarter, now - 91 * day);
    c.saved.fetched.insert(pause, now - 91 * day);
    c.missed.extend([month, quarter]);
    for game in [month, quarter] {
        c.saved.first_missed.insert(game, now - 7 * day);
    }
    // Not given once, a moment ago, after 91 days of the launcher off.
    c.missed_now(pause, now);
    assert_eq!(c.saved.first_missed.get(&pause), Some(&now));
    c.missed_now(pause, now + day);
    assert_eq!(c.saved.first_missed.get(&pause), Some(&now), "the first miss");
    c.installed.insert(installed);
    let all: std::collections::BTreeSet<String> =
        [sold, delisted, not_game, month, quarter, unknown, installed, pause]
            .iter()
            .map(GameKey::to_hex)
            .chain(["deadline".to_owned()])
            .collect();
    let saved = dodged_core::Preferences {
        favorites: all.clone(),
        unacceptable: all.into_iter().filter(|id| id.len() == 64).collect(),
        ..Default::default()
    };
    let hexes = |keys: &[GameKey]| keys.iter().map(GameKey::to_hex).collect::<Vec<_>>();
    let sorted = |mut ids: Vec<String>| {
        ids.sort();
        ids
    };
    let (favorites, marks) = c.outdated_of(&saved, now);
    assert_eq!(sorted(favorites), sorted(hexes(&[delisted, not_game, month, quarter])));
    assert_eq!(sorted(marks), sorted(hexes(&[delisted, not_game, quarter, installed])));
    // Without the network nothing ages; delisting still counts.
    c.offline = true;
    let (favorites, marks) = c.outdated_of(&saved, now);
    assert_eq!(sorted(favorites), sorted(hexes(&[delisted, not_game])));
    assert_eq!(sorted(marks), sorted(hexes(&[delisted, not_game, installed])));
    // A week of misses after the pause: it goes too; a page that came
    // clears the miss.
    c.offline = false;
    let (favorites, _) = c.outdated_of(&saved, now + 7 * day);
    assert!(favorites.contains(&pause.to_hex()));
    c.fetched_now(pause, now + day);
    assert!(!c.saved.first_missed.contains_key(&pause));

    // The showcase writes the preferences once and keeps the rest.
    let dir = tempfile::tempdir().unwrap();
    let preferences = dodged_core::PreferencesService::new(dir.path()).unwrap();
    for id in &saved.favorites {
        preferences.set_favorite(id, true).unwrap();
    }
    preferences.set_unacceptable(&sold.to_hex(), true).unwrap();
    preferences.set_unacceptable(&delisted.to_hex(), true).unwrap();
    let state = Showcase::new(Delivery::default());
    state.locked().cards = std::mem::take(&mut c.cards);
    let left = state.tidy(&preferences).unwrap();
    let kept = hexes(&[sold, month, quarter, unknown, installed, pause]);
    let mut expected: std::collections::BTreeSet<String> = kept.into_iter().collect();
    expected.insert("deadline".to_owned());
    // The delivery of this test has no library: the installed game is not
    // installed there, and as a delisted record it goes.
    expected.remove(&installed.to_hex());
    assert_eq!(left.favorites, expected);
    assert_eq!(left.unacceptable, [sold.to_hex()].into_iter().collect());
    assert_eq!(preferences.status().unwrap(), left);
}

/// After a restart a subscribed curator's list and covers are there before any
/// read of TON; it pays no part of a payment until its record is read in this
/// session. Its shown list is what delivery shares.
#[test]
fn a_restart_shows_the_subscribed_curators_list_before_any_read() {
    let dir = tempfile::tempdir().unwrap();
    let paths = dodged_core::Paths::for_test(dir.path());
    let list = json!({"picks": [{"game": PICK.to_hex(), "card": {"title": "Выбранная"}}],
        "labels": []});
    let root = curator_list(dir.path(), CURATOR, "Куратор", list);
    let reads = Arc::new(AtomicUsize::new(0));
    let counted = reads.clone();
    let source: Reads = Arc::new(move |key| {
        if key == CURATOR {
            counted.fetch_add(1, Ordering::SeqCst);
        }
        Ok(read(7, if key == CURATOR { root } else { [0xee; 32] }, 3))
    });
    let first = state(dir.path(), 1, &[], source.clone());
    first.open(&paths).unwrap();
    super::commands::subscribe(&mut first.locked(), CURATOR).unwrap();
    refresh(&first);
    let shown_root = first.locked().curators[&CURATOR].list.as_ref().unwrap().0;
    assert_eq!(first.locked().saved.shown(&CURATOR), Some(shown_root));
    let (roots, objects) = first.locked().shared_lists();
    assert_eq!(roots, [shown_root].into());
    let manifest = first.locked().curators[&CURATOR]
        .record
        .manifest
        .clone()
        .unwrap();
    assert!(objects.contains(&manifest.list().unwrap().list.blake3));

    reads.store(0, Ordering::SeqCst);
    let again = state(dir.path(), 1, &[], source);
    again.open(&paths).unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 0, "no TON read");
    assert_eq!(view(&again).curators.len(), 1);
    assert_eq!(view(&again).games[0].title, "Выбранная");
    assert_eq!(again.curators_of(PICK).len(), 1);
}

/// The pass of [`read_curators`] — the start and every ten minutes — reads
/// the curator records alone: no card, no `gameCount`, no Board.
#[test]
fn the_watch_reads_only_the_curators() {
    let dir = tempfile::tempdir().unwrap();
    let keys = Arc::new(Mutex::new(Vec::new()));
    let seen = keys.clone();
    let reads: Reads = Arc::new(move |key| {
        seen.lock().unwrap().push(key);
        Ok(read(7, [0xee; 32], 3))
    });
    let state = state(dir.path(), 5, &[CURATOR], reads);
    read_curators(&state);
    assert_eq!(*keys.lock().unwrap(), [CURATOR]);
    let catalog = state.locked();
    assert!(catalog.game_count.is_none() && catalog.board.is_none() && catalog.cards.is_empty());
}

/// «Отборочные» show no cover, so none is asked for: the page of a record
/// nobody picked is read, its cover is not.
#[test]
fn a_fresh_record_asks_for_no_cover() {
    let dir = tempfile::tempdir().unwrap();
    let fresh = crate::ton_reads::game_key_by_id(1).unwrap();
    let cover = seal(dir.path(), b"cover of a fresh game");
    let manifest = json!({"format": 3, "kind": "game", "gameKey": fresh.to_hex(),
        "version": "1", "requires": ["native-windows-x64/1"], "permissions": {},
        "page": {"title": "Новая", "cover": reference(b"cover of a fresh game")},
        "payload": {"entrypoint": "Game.exe", "content": reference(b"content")}});
    let root = seal(dir.path(), &serde_json::to_vec(&manifest).unwrap());
    let reads: Reads = Arc::new(move |key| match key == fresh {
        true => Ok(aged(1, root, DAY)),
        false => anyhow::bail!("no such record"),
    });
    let state = state(dir.path(), 3, &[], reads);
    {
        let mut catalog = state.catalog.lock().unwrap();
        track(&mut catalog, root, 1, 1);
        track(&mut catalog, cover, 1, 1);
    }
    refresh(&state);
    assert_eq!(view(&state).fresh.len(), 1);
    let catalog = state.catalog.lock().unwrap();
    assert!(used_at(&catalog, &root) > Some(1), "the page is read");
    assert_eq!(used_at(&catalog, &cover), Some(1), "the cover is not");
}

/// «Доска кураторов» in numbers (policy §6), from the last read of the
/// Board alone: the price of a place now, how many are free, when the next
/// frees, and of one record its live place or the price of taking back its
/// run out one. No number of a place, nothing another record paid.
#[test]
fn the_board_offer_counts_places_from_the_last_read() {
    let board = &crate::ton_reads::family().board;
    let floor = board.prices.floor_gram.clone();
    let key = |n: usize| GameKey([n as u8 + 1; 32]);
    let total = board.max_proposals as u32;

    let zero = num_bigint::BigUint::ZERO;
    let empty = offer(board, &board_of(&[]), None, 1_000, &zero);
    assert_eq!(empty.price, Some(floor.to_string()));
    assert_eq!((empty.free, empty.total, empty.next_free), (total, total, None));

    let place = |n: usize| (key(n), 5_000 + n as u32);
    let mut places: Vec<(GameKey, u32)> = (0..board.max_proposals).map(place).collect();
    let full = offer(board, &board_of(&places), Some(key(0)), 1_000, &zero);
    assert_eq!((full.price, full.free, full.next_free), (None, 0, Some(5_000)));
    assert_eq!((full.own_until, full.own_price), (Some(5_000), None));

    // A place ran out: the cheapest one that did is the price, and the
    // record whose place it was can take back only its own.
    places[3].1 = 900;
    let state = board_of(&places);
    let price = board.place_price(&state.proposals[3], 1_000, &floor);
    assert_eq!(price, &floor * 4u8, "twice what was paid");
    let one = offer(board, &state, Some(key(3)), 1_000, &zero);
    assert_eq!((one.price.as_deref(), one.free), (Some(price.to_string().as_str()), 1));
    assert_eq!((one.own_until, one.own_price), (None, Some(price.to_string())));
    assert_eq!(one.own_tomorrow, Some((&floor * 2u8).to_string()), "halves a step later");
    // At the floor it costs the same tomorrow: no price of tomorrow then.
    let late = 900 + board.place_step * 8;
    let low = offer(board, &state, Some(key(3)), late, &zero);
    assert_eq!((low.own_price, low.own_tomorrow), (Some(floor.to_string()), None));
    let other = offer(board, &state, Some(GameKey([0xff; 32])), 1_000, &zero);
    assert_eq!((other.own_until, other.own_price), (None, None));

    // At a rate the floor is the price in dollars in GRAM (`usdToGram`).
    let rate = (&floor * 1_000_000u32 + &board.prices.floor_usd * 2u8) / (&board.prices.floor_usd * 2u8);
    let at_rate = offer(board, &board_of(&[]), None, 1_000, &rate);
    let floor_at_rate = board.prices.floor(&rate);
    assert!(floor_at_rate < floor && floor_at_rate >= &floor / 2u8);
    assert_eq!(at_rate.price, Some(floor_at_rate.to_string()));

    // The window gets the numbers of the player's view, before and after a
    // read of the Board.
    let dir = tempfile::tempdir().unwrap();
    let shown = state_with_nothing(dir.path());
    assert!(window(&shown)["boardOffer"].is_null());
    shown.locked().board = Some((board_of(&[(key(0), u32::MAX)]), 900));
    let numbers = &window(&shown)["boardOffer"];
    assert_eq!(numbers["free"], total - 1);
    assert_eq!(numbers["price"], floor.to_string());
    assert_eq!(numbers["nextFree"], u32::MAX);
    let keys: Vec<&String> = numbers.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["free", "nextFree", "price", "total"]);
}
/// Policy §9: a link to a curator list shows its line as the Board shows
/// one — read without a subscription, with the time of its place if it
/// stands on the Board, 0 off it; a game's record is no curator list.
/// Nothing is subscribed or saved.
#[test]
fn a_link_to_a_curator_reads_it_as_a_record_of_the_board() {
    const PLACED: GameKey = GameKey([0xe1; 32]);
    const SHARED: GameKey = GameKey([0xe2; 32]);
    const GAME: GameKey = GameKey([0xe3; 32]);
    let dir = tempfile::tempdir().unwrap();
    let pick = json!({"game": PICK.to_hex(), "card": {"title": "Выбранная"}});
    let list = || json!({"picks": [pick.clone()], "labels": []});
    let placed = curator_list(dir.path(), PLACED, "С доски", list());
    let shared = curator_list(dir.path(), SHARED, "По ссылке", list());
    let game = game_root(dir.path(), GAME, "Игра", b"content");
    let source: Reads = Arc::new(move |key| match key {
        PLACED => Ok(read(31, placed, 0x51)),
        SHARED => Ok(read(32, shared, 0x52)),
        GAME => Ok(read(33, game, 0x53)),
        _ => anyhow::bail!("only the record of the link is read"),
    });
    let state = state(dir.path(), 0, &[], source);
    state.catalog.lock().unwrap().board = Some((board_of(&[(PLACED, 9_000)]), 0));

    let line = |key| serde_json::to_value(super::linked::linked(&state, key)).unwrap();
    let on_board = line(PLACED);
    assert_eq!((&on_board["title"], &on_board["until"]), (&json!("С доски"), &json!(9_000)));
    assert_eq!(on_board["picked"], json!([PICK.to_hex()]));
    let off_board = line(SHARED);
    assert_eq!((&off_board["title"], &off_board["until"]), (&json!("По ссылке"), &json!(0)));
    assert_eq!(off_board["games"], json!(["Выбранная"]));
    assert_eq!(line(GAME), Value::Null);
    assert!(state.catalog.lock().unwrap().saved.curators.is_empty());
}

/// First publication of a developer's own curator collection subscribes their
/// launcher automatically once, persists the choice, and respects MAX_CURATORS.
#[test]
fn subscribe_own_adds_once_and_respects_limit() {
    let dir = tempfile::tempdir().unwrap();
    let state = state_with_nothing(dir.path());
    let own = GameKey([0x77; 32]);
    assert_eq!(state.subscription_count(), 0);
    state.subscribe_own(own);
    assert_eq!(state.subscription_count(), 1);
    assert!(state.locked().saved.curators.contains(&own));
    // Calling again is a no-op.
    state.subscribe_own(own);
    assert_eq!(state.subscription_count(), 1);
    // Persisted across restart.
    let reopened = state_with_nothing(dir.path());
    assert_eq!(reopened.subscription_count(), 1);
    assert!(reopened.locked().saved.curators.contains(&own));

    // At MAX_CURATORS, subscribe_own does not exceed the cap or panic.
    let dir2 = tempfile::tempdir().unwrap();
    let full = state_with_nothing(dir2.path());
    {
        let mut c = full.locked();
        for i in 0..rules::MAX_CURATORS {
            c.saved.curators.push(GameKey([i as u8 + 1; 32]));
        }
    }
    full.subscribe_own(GameKey([0xfe; 32]));
    assert_eq!(full.subscription_count(), rules::MAX_CURATORS);
    assert!(!full.locked().saved.curators.contains(&GameKey([0xfe; 32])));
}

/// Regression for H2/H3/L3: `spawn_refresh` sets `refreshing` synchronously so
/// an immediate `view()` reports `"loading"`, coalesces concurrent refresh
/// requests via `refresh_again`, notifies `on_updated`, and marks own curator
/// records via `own_wallet`.
#[test]
fn spawn_refresh_claims_loading_synchronously_coalesces_and_marks_own_curator() {
    let dir = tempfile::tempdir().unwrap();
    let own_curator = GameKey([0x91; 32]);
    let other_curator = GameKey([0x92; 32]);
    let list_json = json!({"picks": [], "labels": []});
    let root_own = curator_list(dir.path(), own_curator, "Моя студия", list_json.clone());
    let root_other = curator_list(dir.path(), other_curator, "Чужой", list_json);

    let reads_count = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let reads_count_c = reads_count.clone();
    let gate_c = gate.clone();
    let source: Reads = Arc::new(move |key| {
        reads_count_c.fetch_add(1, Ordering::SeqCst);
        let (lock, cvar) = &*gate_c;
        let mut open = lock.lock().unwrap();
        while !*open {
            open = cvar.wait(open).unwrap();
        }
        match key {
            k if k == own_curator => Ok(read(1, root_own, 0xaa)),
            k if k == other_curator => Ok(read(2, root_other, 0xbb)),
            _ => anyhow::bail!("unexpected"),
        }
    });

    let state = state(dir.path(), 0, &[own_curator, other_curator], source);
    let own_hex = TonAddress::new(0, tonlib_core::TonHash::from([0xaa; 32])).to_hex();
    state.own_wallet(move || Some(own_hex.clone()));
    let updates = Arc::new(AtomicUsize::new(0));
    let updates_c = updates.clone();
    state.on_updated(move || {
        updates_c.fetch_add(1, Ordering::SeqCst);
    });

    // Claiming synchronously guarantees immediate `loading` state before the
    // spawned thread even runs (H2).
    super::commands::spawn_refresh(&state);
    assert_eq!(window(&state)["state"], "loading");
    // A second request while refreshing coalesces into `pending_refresh` (H3).
    super::commands::spawn_refresh(&state);
    assert!(state.locked().pending_refresh == super::PendingRefresh::Full);

    // Release the gate and wait for both passes to complete.
    {
        let (lock, cvar) = &*gate;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
    let start = std::time::Instant::now();
    while state.locked().refreshing {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        updates.load(Ordering::SeqCst) >= 2,
        "coalesced second pass ran and notified"
    );
    assert!(
        reads_count.load(Ordering::SeqCst) >= 4,
        "2 curators x 2 passes"
    );
    let shown = window(&state);
    assert_eq!(shown["curators"][0]["own"], true);
    assert!(shown["curators"][1].get("own").is_none());
}

/// «Показать ещё» (`refresh_fresh_only`) reads only the newly exposed
/// «Отборочные» numbers and does not re-read subscribed curators, already
/// read cards (including non-qualifying >14 d records), or previously failed
/// cards from earlier pages.
#[test]
fn catalog_more_reads_only_new_fresh_numbers() {
    let dir = tempfile::tempdir().unwrap();
    let curator = crate::ton_reads::game_key_by_id(100).unwrap();
    let old_key = crate::ton_reads::game_key_by_id(14).unwrap();
    let bad_key = crate::ton_reads::game_key_by_id(13).unwrap();
    let list_root = seal(dir.path(), br#"{"format":3}"#);
    let asked = Arc::new(std::sync::Mutex::new(Vec::<GameKey>::new()));
    let asked_c = asked.clone();
    let source = Arc::new(move |key: GameKey| {
        asked_c.lock().unwrap().push(key);
        if key == curator {
            return Ok(read(100, list_root, 0xaa));
        }
        if key == bad_key {
            anyhow::bail!("record not configured");
        }
        let mut r = read(1, list_root, 0xbb);
        if key == old_key {
            // Older than 14 days (`at - activation_at > 14d`): non-qualifying.
            r.at = 30 * 86_400;
        }
        Ok(r)
    });
    // game_count = 16 -> IDs 1..=15; page 1 (shown_fresh=10) reads 15..=6 (10 items).
    let state = state(dir.path(), 16, &[curator], source);
    refresh(&state);
    let initial = asked.lock().unwrap().len();
    assert!(initial > 0);
    asked.lock().unwrap().clear();

    {
        let mut c = state.locked();
        c.shown_fresh = 15;
    }
    super::reads::refresh_fresh_only(&state);
    let more = asked.lock().unwrap().clone();
    assert!(!more.contains(&curator), "curators must not be re-read");
    assert!(!more.contains(&old_key), "non-qualifying >14d card must not be re-read");
    assert!(!more.contains(&bad_key), "failed card from earlier page must not be re-read");
    assert_eq!(more.len(), 5, "only numbers 5..=1 of 15 are new");
}

/// `apply_read` updates an existing card's TON numbers (price, likes, dislikes,
/// release) and fires `on_updated` with zero extra TON reads.
#[test]
fn apply_read_updates_existing_card_without_extra_ton_reads() {
    let dir = tempfile::tempdir().unwrap();
    let game = crate::ton_reads::game_key_by_id(1).unwrap();
    let root = game_root(dir.path(), game, "Игра", b"content");
    let reads = Arc::new(AtomicUsize::new(0));
    let reads_c = reads.clone();
    let source: Reads = Arc::new(move |key| {
        reads_c.fetch_add(1, Ordering::SeqCst);
        if key == game {
            Ok(aged(1, root, DAY))
        } else {
            anyhow::bail!("no such record")
        }
    });
    let state = state(dir.path(), 2, &[], source);
    let updates = Arc::new(AtomicUsize::new(0));
    let updates_c = updates.clone();
    state.on_updated(move || {
        updates_c.fetch_add(1, Ordering::SeqCst);
    });
    refresh(&state);
    let reads_before = reads.load(Ordering::SeqCst);
    let updates_before = updates.load(Ordering::SeqCst);

    let mut updated = aged(1, root, DAY);
    updated.record.likes = 7;
    updated.record.dislikes = 2;
    updated.record.price = num_bigint::BigUint::from(5_000_000_000u64);
    state.apply_read(game, &updated);

    assert_eq!(
        reads.load(Ordering::SeqCst),
        reads_before,
        "apply_read must not trigger any extra TON read"
    );
    assert!(
        updates.load(Ordering::SeqCst) > updates_before,
        "apply_read must notify the UI when card data changed"
    );
    let shown = serde_json::to_value(super::view::page(&state, game)).unwrap();
    assert_eq!(shown["likes"], 7);
    assert_eq!(shown["dislikes"], 2);
    assert_eq!(shown["price"], "5000000000");
}

/// `open_page` retries an unread card whose earlier TON read failed once the
/// retry cooldown elapses, instead of permanently stranding the card until restart.
#[test]
fn open_page_retries_transient_error_after_cooldown() {
    let dir = tempfile::tempdir().unwrap();
    let game = crate::ton_reads::game_key_by_id(9).unwrap();
    let root = game_root(dir.path(), game, "Возврат", b"content");
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = calls.clone();
    let source: Reads = Arc::new(move |key| {
        if key != game {
            anyhow::bail!("no such record");
        }
        let n = calls_c.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            anyhow::bail!("transient liteserver timeout");
        }
        Ok(aged(9, root, DAY))
    });
    let state = state(dir.path(), 0, &[], source);
    let updates = Arc::new(AtomicUsize::new(0));
    let updates_c = updates.clone();
    state.on_updated(move || {
        updates_c.fetch_add(1, Ordering::SeqCst);
    });

    let page_json = |s: &Showcase| serde_json::to_value(super::view::page(s, game)).unwrap();
    open_page(&state, game);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(page_json(&state)["price"].is_null());

    // Immediately retrying within the 15 s cooldown is throttled.
    open_page(&state, game);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Once the cooldown elapses, `open_page` retries and notifies the UI.
    state
        .locked()
        .cards
        .get_mut(&game)
        .unwrap()
        .open_page_error_at = Some(std::time::Instant::now() - Duration::from_secs(20));
    open_page(&state, game);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(!page_json(&state)["price"].is_null());
    assert!(updates.load(Ordering::SeqCst) >= 1);
}

/// A non-subscribed Board curator refreshes once `WATCH` (10 min) has elapsed
/// instead of being cached for the entire session.
#[test]
fn board_curator_refreshes_after_watch_ttl() {
    let dir = tempfile::tempdir().unwrap();
    let curator = crate::ton_reads::game_key_by_id(42).unwrap();
    let root = curator_list(
        dir.path(),
        curator,
        "Подборка доски",
        json!({"picks": [], "labels": []}),
    );
    let reads = Arc::new(AtomicUsize::new(0));
    let reads_c = reads.clone();
    let source: Reads = Arc::new(move |key| {
        if key == curator {
            reads_c.fetch_add(1, Ordering::SeqCst);
            Ok(read(42, root, 0x11))
        } else {
            anyhow::bail!("no such record")
        }
    });
    let state = state(dir.path(), 0, &[], source);
    super::reads::read_board(&state, &[curator]);
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert!(state.locked().curators.get(&curator).unwrap().list.is_some());

    // Within WATCH (600 s), repeated read_board skips TON.
    super::reads::read_board(&state, &[curator]);
    assert_eq!(reads.load(Ordering::SeqCst), 1);

    // Past WATCH (600 s), read_board refreshes the non-subscribed Board curator.
    state
        .locked()
        .curators
        .get_mut(&curator)
        .unwrap()
        .record
        .read_at = Some(std::time::Instant::now() - super::WATCH - Duration::from_secs(1));
    super::reads::read_board(&state, &[curator]);
    assert_eq!(reads.load(Ordering::SeqCst), 2);
}

/// Curators discovered among recent `StoreRoot` records (both fresh and older
/// than 14 days) load their `list.json` from iroh and appear in `board`
/// (`until: 0`) without paying for a Board slot and without auto-subscribing.
#[test]
fn discovered_curators_appear_in_suggested_list_without_board_slot() {
    let dir = tempfile::tempdir().unwrap();
    let fresh_curator = crate::ton_reads::game_key_by_id(1).unwrap();
    let older_curator = crate::ton_reads::game_key_by_id(2).unwrap();
    let game = crate::ton_reads::game_key_by_id(3).unwrap();
    let root_fresh = curator_list(
        dir.path(),
        fresh_curator,
        "Свежий куратор",
        json!({"picks": [{"game": game.to_hex(), "card": {"title": "Игра"}}], "labels": []}),
    );
    let root_older = curator_list(
        dir.path(),
        older_curator,
        "Давний куратор",
        json!({"picks": [], "labels": []}),
    );
    let root_game = game_root(dir.path(), game, "Игра", b"game-content");
    let source: Reads = Arc::new(move |key| {
        if key == fresh_curator {
            Ok(aged(1, root_fresh, DAY))
        } else if key == older_curator {
            Ok(aged(2, root_older, 30 * DAY))
        } else if key == game {
            Ok(aged(3, root_game, DAY))
        } else {
            anyhow::bail!("no such record")
        }
    });
    let s = state(dir.path(), 4, &[], source);
    refresh(&s);

    let shown = window(&s);
    assert!(shown["curators"].as_array().unwrap().is_empty(), "no auto-subscribe");
    assert_eq!(shown["fresh"].as_array().unwrap().len(), 1, "curators are not shown as games");
    let board = shown["board"].as_array().unwrap();
    assert_eq!(board.len(), 2, "both fresh and >14d curators discovered");
    let titles: Vec<&str> = board
        .iter()
        .map(|c| c["title"].as_str().unwrap())
        .collect();
    assert!(titles.contains(&"Свежий куратор"));
    assert!(titles.contains(&"Давний куратор"));
    assert!(board.iter().all(|c| c["until"] == 0));
    assert_eq!(shown["boardLoading"], false);
}

/// `deps/1`: two games declaring the same `payload.uses` base record group
/// under one `group_key` (`dep:<hex>`) named after the base record's filtered title.
#[test]
fn deps_v1_games_sharing_uses_group_into_one_card() {
    let dir = tempfile::tempdir().unwrap();
    let base = GameKey([0x51; 32]);
    let runner_a = GameKey([0x52; 32]);
    let runner_b = GameKey([0x53; 32]);
    let base_manifest = json!({
        "format": 3, "kind": "game", "gameKey": base.to_hex(),
        "version": "1", "requires": [dodged_package::DEPS], "permissions": {},
        "page": {"title": "Базовый мир"},
        "payload": {"content": reference(b"base")}
    });
    let runner_manifest = |key: GameKey, title: &str| {
        json!({
            "format": 3, "kind": "game", "gameKey": key.to_hex(),
            "version": "1", "requires": ["native-windows-x64/1", dodged_package::DEPS],
            "permissions": {},
            "page": {"title": title},
            "payload": {
                "entrypoint": "Run.exe",
                "uses": [base.to_hex()],
                "content": reference(title.as_bytes())
            }
        })
    };
    let root_base = seal(dir.path(), &serde_json::to_vec(&base_manifest).unwrap());
    let root_a = seal(
        dir.path(),
        &serde_json::to_vec(&runner_manifest(runner_a, "Порт А")).unwrap(),
    );
    let root_b = seal(
        dir.path(),
        &serde_json::to_vec(&runner_manifest(runner_b, "Порт Б")).unwrap(),
    );
    let list = json!({
        "picks": [
            {"game": runner_a.to_hex(), "card": {"title": "Порт А"}},
            {"game": runner_b.to_hex(), "card": {"title": "Порт Б"}}
        ],
        "labels": []
    });
    let root_curator = curator_list(dir.path(), CURATOR, "Куратор", list);
    let source: Reads = Arc::new(move |key| {
        if key == CURATOR {
            Ok(read(1, root_curator, 1))
        } else if key == base {
            Ok(read(2, root_base, 2))
        } else if key == runner_a {
            Ok(read(3, root_a, 3))
        } else if key == runner_b {
            Ok(read(4, root_b, 4))
        } else {
            anyhow::bail!("no such record")
        }
    });
    let s = state(dir.path(), 4, &[CURATOR], source);
    {
        let mut c = s.locked();
        let base_m = dodged_package::Manifest::decode(&serde_json::to_vec(&base_manifest).unwrap()).unwrap();
        let mut base_rec = super::Record::default();
        base_rec.game_id = Some(2);
        base_rec.listed = true;
        base_rec.root = Some(root_base);
        base_rec.manifest = Some(base_m);
        c.cards.insert(base, base_rec);
    }
    refresh(&s);
    let catalog_json = serde_json::to_value(view(&s)).unwrap();
    let games = catalog_json["games"].as_array().unwrap();
    assert_eq!(games.len(), 2);
    let expected_key = format!("dep:{}", base.to_hex());
    assert_eq!(games[0]["groupKey"], expected_key);
    assert_eq!(games[1]["groupKey"], expected_key);
    assert_eq!(games[0]["group"], "Базовый мир");
    assert_eq!(games[1]["group"], "Базовый мир");
    assert!(games[0].get("dataOnly").is_none());
}

/// A game first read while unpicked («Отборочные») skips its cover; once a
/// subscribed curator picks it without a restart (`card.root == current`),
/// both `arrived(Purpose::List)` and `shown_header` request its cover, while
/// unpicked «Отборочные» covers remain refused (policy §6, §9).
#[test]
fn cover_is_fetched_when_unpicked_card_joins_curator_without_restart() {
    use super::commands::image;
    let dir = tempfile::tempdir().unwrap();
    let objects = dir.path().join("objects");
    let delivery = Delivery::default();
    delivery
        .open_library(&dodged_core::Paths::for_test(dir.path()))
        .unwrap();
    delivery.with_sink_role();
    let picked_game = crate::ton_reads::game_key_by_id(1).unwrap();
    let fresh_game = crate::ton_reads::game_key_by_id(2).unwrap();
    let picked_cover = b"picked game cover bytes";
    let fresh_cover = b"fresh game cover bytes";
    let page_manifest = |key: GameKey, title: &str, cover: &[u8]| {
        json!({
            "format": 3, "kind": "game", "gameKey": key.to_hex(),
            "version": "1", "requires": ["native-windows-x64/1"], "permissions": {},
            "page": {"title": title, "cover": reference(cover)},
            "payload": {"entrypoint": "Game.exe", "content": reference(title.as_bytes())}
        })
    };
    let root_picked = seal(
        &objects,
        &serde_json::to_vec(&page_manifest(picked_game, "Избранная", picked_cover)).unwrap(),
    );
    let root_fresh = seal(
        &objects,
        &serde_json::to_vec(&page_manifest(fresh_game, "Отборочная", fresh_cover)).unwrap(),
    );
    let list = json!({
        "picks": [{"game": picked_game.to_hex(), "card": {"title": "Избранная"}}],
        "labels": []
    });
    let root_curator = curator_list(&objects, CURATOR, "Куратор", list);
    let reads: Reads = Arc::new(move |key| match key {
        key if key == picked_game => Ok(aged(1, root_picked, DAY)),
        key if key == fresh_game => Ok(aged(2, root_fresh, DAY)),
        CURATOR => Ok(read(3, root_curator, 3)),
        _ => anyhow::bail!("no such record"),
    });
    let state = showcase_on(delivery.clone(), &objects, 3, &[], reads);
    let awaited = |state: &Showcase| {
        let catalog = state.catalog.lock().unwrap();
        let mut hashes: Vec<Hash> = catalog.fetches.values().map(|f| f.hash).collect();
        hashes.sort();
        hashes
    };
    let hash = |bytes: &[u8]| *blake3::hash(bytes).as_bytes();
    let hex = |bytes: &[u8]| hex::encode(hash(bytes));

    // Phase 1: neither game is picked yet — neither cover is requested.
    refresh(&state);
    let none: [Hash; 0] = [];
    assert_eq!(awaited(&state), none);
    assert_eq!(
        image(&state, &hex(fresh_cover), fresh_cover.len() as u64),
        None
    );
    assert_eq!(
        image(&state, &hex(picked_cover), picked_cover.len() as u64),
        None
    );
    assert_eq!(awaited(&state), none, "unpicked covers must never be fetched");

    // Phase 2: subscribe to CURATOR who picks `picked_game` (already in `cards`
    // with the exact same `root`). Its cover is requested immediately without restart!
    state.locked().saved.curators.push(CURATOR);
    refresh(&state);
    assert_eq!(
        awaited(&state),
        vec![hash(picked_cover)],
        "picked game cover must be fetched right away when curator list arrives"
    );

    // Phase 3: clear in-flight fetches and verify `catalog_image` (via `shown_header`)
    // also fetches `picked_cover` on demand, while still refusing `fresh_cover`.
    state.locked().fetches.clear();
    assert_eq!(
        image(&state, &hex(fresh_cover), fresh_cover.len() as u64),
        None
    );
    assert_eq!(awaited(&state), none, "unpicked cover remains refused");
    assert_eq!(
        image(&state, &hex(picked_cover), picked_cover.len() as u64),
        None
    );
    assert_eq!(awaited(&state), vec![hash(picked_cover)]);
    let _ = delivery.stop_role();
}

/// `GameView` exposes `dataOnly: true` for `deps/1` data-only file packages so
/// the showcase banner prefers playable games over shared data packs.
#[test]
fn game_view_marks_data_only_packages() {
    let dir = tempfile::tempdir().unwrap();
    let data_pkg = GameKey([0x61; 32]);
    let game_pkg = GameKey([0x62; 32]);
    let data_manifest = json!({
        "format": 3, "kind": "game", "gameKey": data_pkg.to_hex(),
        "version": "1", "requires": [dodged_package::DEPS], "permissions": {},
        "page": {"title": "GTADATA"},
        "payload": {"content": reference(b"data")}
    });
    let game_manifest = json!({
        "format": 3, "kind": "game", "gameKey": game_pkg.to_hex(),
        "version": "1", "requires": ["native-windows-x64/1", dodged_package::DEPS],
        "permissions": {},
        "page": {"title": "GTA VI"},
        "payload": {
            "entrypoint": "launcher.exe",
            "uses": [data_pkg.to_hex()],
            "content": reference(b"game")
        }
    });
    let root_data = seal(dir.path(), &serde_json::to_vec(&data_manifest).unwrap());
    let root_game = seal(dir.path(), &serde_json::to_vec(&game_manifest).unwrap());
    let list = json!({
        "picks": [
            {"game": data_pkg.to_hex(), "card": {"title": "GTADATA"}},
            {"game": game_pkg.to_hex(), "card": {"title": "GTA VI"}}
        ],
        "labels": []
    });
    let root_curator = curator_list(dir.path(), CURATOR, "Куратор", list);
    let source: Reads = Arc::new(move |key| match key {
        CURATOR => Ok(read(1, root_curator, 1)),
        k if k == data_pkg => Ok(read(2, root_data, 2)),
        k if k == game_pkg => Ok(read(3, root_game, 3)),
        _ => anyhow::bail!("no such record"),
    });
    let s = state(dir.path(), 3, &[CURATOR], source);
    refresh(&s);
    let shown = serde_json::to_value(view(&s)).unwrap();
    let games = shown["games"].as_array().unwrap();
    let data_card = games
        .iter()
        .find(|g| g["gameKey"] == json!(data_pkg))
        .unwrap();
    let game_card = games
        .iter()
        .find(|g| g["gameKey"] == json!(game_pkg))
        .unwrap();
    assert_eq!(data_card["dataOnly"], json!(true));
    assert!(game_card.get("dataOnly").is_none());
}

/// An unsubscribed Board curator card prefetches up to `BOARD_COVERS` (4)
/// `pick.cover` thumbnails and exposes them in `BoardView.covers`; opening a
/// game page exposes `cover`/`header`/`hero` in `PageView` and lets
/// `shown_header` retry transiently failed `hero` and screenshots after
/// `open_page` (while refusing them before `open_page`).
#[test]
fn board_curator_prefetches_up_to_four_pick_covers_and_opened_page_retries_hero() {
    use super::commands::image;
    let dir = tempfile::tempdir().unwrap();
    let objects = dir.path().join("objects");
    let delivery = Delivery::default();
    delivery
        .open_library(&dodged_core::Paths::for_test(dir.path()))
        .unwrap();
    delivery.with_sink_role();

    let board_curator = GameKey([0x77; 32]);
    let covers: Vec<Vec<u8>> = (1..=5).map(|i| format!("board cover {i}").into_bytes()).collect();
    let picks: Vec<Value> = (0..5)
        .map(|i| {
            json!({
                "game": GameKey([0x80 + i as u8; 32]).to_hex(),
                "card": {"title": format!("Игра {i}"), "cover": reference(&covers[i])}
            })
        })
        .collect();
    let list_bytes = serde_json::to_vec(&json!({"picks": picks, "labels": []})).unwrap();
    let list_objects: Vec<Value> = covers.iter().map(|c| reference(c)).collect();
    let curator_manifest = json!({
        "format": 3, "kind": "curator-list", "gameKey": board_curator.to_hex(),
        "version": "1", "requires": [], "permissions": {}, "page": {"title": "Доска"},
        "payload": {"list": reference(&list_bytes), "objects": list_objects}
    });
    let root_curator = seal(&objects, &serde_json::to_vec(&curator_manifest).unwrap());
    seal(&objects, &list_bytes);

    let game = crate::ton_reads::game_key_by_id(1).unwrap();
    let [g_cover, g_header, g_hero, g_shot] = [
        b"page cover".as_slice(),
        b"page header",
        b"page hero",
        b"page shot 1",
    ];
    let game_manifest = json!({
        "format": 3, "kind": "game", "gameKey": game.to_hex(),
        "version": "1", "requires": ["native-windows-x64/1"], "permissions": {},
        "page": {
            "title": "С фоном",
            "cover": reference(g_cover),
            "header": reference(g_header),
            "hero": reference(g_hero),
            "screenshots": [reference(g_shot)]
        },
        "payload": {"entrypoint": "Game.exe", "content": reference(b"bin")}
    });
    let root_game = seal(&objects, &serde_json::to_vec(&game_manifest).unwrap());

    let reads: Reads = Arc::new(move |key| match key {
        k if k == board_curator => Ok(read(10, root_curator, 1)),
        k if k == game => Ok(aged(1, root_game, DAY)),
        _ => anyhow::bail!("no such record"),
    });
    let state = showcase_on(delivery.clone(), &objects, 2, &[], reads);
    state.locked().board = Some((board_of(&[(board_curator, 9_000)]), 0));

    let awaited = |state: &Showcase| {
        let catalog = state.catalog.lock().unwrap();
        let mut hashes: Vec<Hash> = catalog.fetches.values().map(|f| f.hash).collect();
        hashes.sort();
        hashes
    };
    let hash = |bytes: &[u8]| *blake3::hash(bytes).as_bytes();
    let hex = |bytes: &[u8]| hex::encode(hash(bytes));

    // 1. Board curator fetches strictly the first 4 pick covers (never the 5th).
    read_board(&state, &[board_curator]);
    let mut expected_four: Vec<Hash> = covers[..4].iter().map(|c| hash(c)).collect();
    expected_four.sort();
    assert_eq!(awaited(&state), expected_four);

    let shown = serde_json::to_value(view(&state)).unwrap();
    let b = &shown["board"][0];
    assert_eq!(b["covers"].as_array().unwrap().len(), 4);
    assert_eq!(b["covers"][0], reference(&covers[0]));
    assert_eq!(b["covers"][3], reference(&covers[3]));

    // 2. Refresh fresh card; before `open_page`, hero & screenshot are refused by `image()`.
    state.locked().fetches.clear();
    refresh(&state);
    assert_eq!(image(&state, &hex(g_hero), g_hero.len() as u64), None);
    assert_eq!(image(&state, &hex(g_shot), g_shot.len() as u64), None);
    assert!(awaited(&state).is_empty(), "unopened page hero/shot must stay refused");

    // 3. After `open_page`, `PageView` exposes cover/header/hero and transient
    // failures of hero/screenshot retry via `image()` -> `shown_header`.
    open_page(&state, game);
    let pv = serde_json::to_value(super::view::page(&state, game)).unwrap();
    assert_eq!(pv["cover"], reference(g_cover));
    assert_eq!(pv["header"], reference(g_header));
    assert_eq!(pv["hero"], reference(g_hero));

    state.locked().fetches.clear();
    assert_eq!(image(&state, &hex(g_hero), g_hero.len() as u64), None);
    assert_eq!(image(&state, &hex(g_shot), g_shot.len() as u64), None);
    let mut retried = vec![hash(g_hero), hash(g_shot)];
    retried.sort();
    assert_eq!(awaited(&state), retried);
    let _ = delivery.stop_role();
}

/// Snapshot round-trip, offline rehydration, library artwork pinning,
/// `(networkId, storeRoot)` isolation, Board curator `needed()` protection,
/// offline `sweep()` guard, and `open_page_error_at` separation.
#[test]
fn snapshot_rehydrates_offline_pins_library_art_and_guards_sweep() {
    let dir = tempfile::tempdir().unwrap();
    let objects = dir.path().join("objects");
    let snap_path = dir.path().join("showcase-snapshot.json");
    let paths = dodged_core::Paths::for_test(dir.path());
    let delivery = Delivery::default();
    delivery.open_library(&paths).unwrap();
    delivery.with_sink_role();

    // Build a subscribed curator with one pick, an unsubscribed Board curator,
    // and an installed library game that is NOT in any curator's list.
    let board_curator = GameKey([0x7b; 32]);
    let lib_game = GameKey([0x9c; 32]);
    let pick_cover = b"pick cover bytes";
    let pick_manifest = json!({
        "format": 3, "kind": "game", "gameKey": PICK.to_hex(),
        "version": "1", "requires": ["native-windows-x64/1"], "permissions": {},
        "page": {"title": "Пик дня", "summary": "Описание пика", "cover": reference(pick_cover)},
        "payload": {"entrypoint": "Game.exe", "content": reference(b"pick bin")}
    });
    let root_pick = seal(&objects, &serde_json::to_vec(&pick_manifest).unwrap());
    let hash_pick_cover = seal(&objects, pick_cover);

    let list_bytes = serde_json::to_vec(&json!({
        "picks": [{"game": PICK.to_hex(), "card": {"title": "Пик дня", "cover": reference(pick_cover)}}],
        "labels": []
    }))
    .unwrap();
    seal(&objects, &list_bytes);
    let curator_manifest = json!({
        "format": 3, "kind": "curator-list", "gameKey": CURATOR.to_hex(),
        "version": "1", "requires": [], "permissions": {}, "page": {"title": "Куратор кэша"},
        "payload": {"list": reference(&list_bytes), "objects": [reference(pick_cover)]}
    });
    let root_curator = seal(&objects, &serde_json::to_vec(&curator_manifest).unwrap());

    let board_cover = b"board preview cover";
    let board_list_bytes = serde_json::to_vec(&json!({
        "picks": [{"game": GameKey([0x88; 32]).to_hex(), "card": {"title": "С доски", "cover": reference(board_cover)}}],
        "labels": []
    }))
    .unwrap();
    let hash_board_list = seal(&objects, &board_list_bytes);
    let hash_board_cover = seal(&objects, board_cover);
    let board_manifest = json!({
        "format": 3, "kind": "curator-list", "gameKey": board_curator.to_hex(),
        "version": "1", "requires": [], "permissions": {}, "page": {"title": "Куратор с доски"},
        "payload": {"list": reference(&board_list_bytes), "objects": [reference(board_cover)]}
    });
    let root_board = seal(&objects, &serde_json::to_vec(&board_manifest).unwrap());

    // Seal library game manifest + artwork into default library packs dir.
    let lib_packs = paths.library_packs();
    let lib_cover = b"library cover art";
    let lib_hero = b"library hero art";
    let lib_shot = b"library screenshot";
    let lib_manifest = json!({
        "format": 3, "kind": "game", "gameKey": lib_game.to_hex(),
        "version": "1", "requires": ["native-windows-x64/1"], "permissions": {},
        "page": {
            "title": "Локальная игра",
            "summary": "Подробное офлайн-описание",
            "cover": reference(lib_cover),
            "hero": reference(lib_hero),
            "screenshots": [reference(lib_shot)]
        },
        "payload": {"entrypoint": "Local.exe", "content": reference(b"local bin")}
    });
    let root_lib = seal(&lib_packs, &serde_json::to_vec(&lib_manifest).unwrap());
    let hash_lib_cover = seal(&lib_packs, lib_cover);
    let hash_lib_hero = seal(&lib_packs, lib_hero);
    let hash_lib_shot = seal(&lib_packs, lib_shot);
    // Also mirror the library manifest in `objects` so test-mode `cached()` sees it.
    let _ = seal(&objects, &serde_json::to_vec(&lib_manifest).unwrap());
    delivery
        .library_mut(|library| {
            library.start_release(lib_game, root_lib, 1)?;
            let dummy = [0x44; 32];
            std::fs::write(library.pack_path(&dummy), b"pack")?;
            crate::delivery::mark_installed(library, lib_game, vec![(dummy, 4)])
        })
        .unwrap();

    // 1. Online refresh populates showcase + Board and saves snapshot.
    let reads: Reads = Arc::new(move |key| match key {
        k if k == CURATOR => Ok(read(1, root_curator, 1)),
        k if k == PICK => Ok(read(2, root_pick, 2)),
        k if k == board_curator => Ok(read(3, root_board, 3)),
        _ => anyhow::bail!("no such record"),
    });
    let online = showcase_on(delivery.clone(), &objects, 3, &[CURATOR], reads);
    {
        let mut c = online.locked();
        c.snapshot_path = Some(snap_path.clone());
        c.test.as_mut().unwrap().board = vec![(board_curator, u32::MAX)];
    }
    refresh(&online);
    super::snapshot::save(&online, true);
    assert!(snap_path.is_file(), "snapshot must be persisted");

    // `needed()` protects unsubscribed Board curator root, list, and cover!
    let needed = online.locked().needed();
    assert!(needed.contains(&root_board));
    assert!(needed.contains(&hash_board_list));
    assert!(needed.contains(&hash_board_cover));
    assert!(needed.contains(&hash_pick_cover));

    // `held_objects()` pins library game's cover, hero, and screenshot!
    let held = delivery.held_objects().unwrap();
    assert!(held.contains(&hash_lib_cover));
    assert!(held.contains(&hash_lib_hero));
    assert!(held.contains(&hash_lib_shot));

    // 2. Cold start OFFLINE into a fresh Showcase: loads snapshot + library manifests with 0 network.
    let offline_reads: Reads = Arc::new(|_| Err(anyhow::anyhow!(dodged_ton::lite::pool::ReadError::Offline)));
    let offline = showcase_on(delivery.clone(), &objects, 0, &[CURATOR], offline_reads);
    offline.locked().test.as_mut().unwrap().offline = true;
    super::snapshot::load(&offline, snap_path.clone());

    let restored = serde_json::to_value(view(&offline)).unwrap();
    assert_eq!(restored["state"], json!("ready"));
    assert_eq!(restored["boardLoading"], json!(false));
    assert_eq!(restored["games"].as_array().unwrap().len(), 1);
    assert_eq!(restored["games"][0]["title"], json!("Пик дня"));
    assert_eq!(restored["board"].as_array().unwrap().len(), 1);
    assert_eq!(restored["board"][0]["title"], json!("Куратор с доски"));

    // Library game not in snapshot still hydrates full PageView (title, summary + artwork) offline
    // WITHOUT fabricating `listed: true` / `likes: 0` or leaking into «Отборочные».
    let pv = serde_json::to_value(super::view::page(&offline, lib_game)).unwrap();
    assert_eq!(pv["title"], json!("Локальная игра"));
    assert_eq!(pv["summary"], json!("Подробное офлайн-описание"));
    assert_eq!(pv["cover"], reference(lib_cover));
    assert_eq!(pv["hero"], reference(lib_hero));
    assert!(pv["listed"].is_null());
    assert!(pv["likes"].is_null());
    assert!(restored["fresh"].as_array().unwrap().is_empty());

    // 3. Offline refresh failure keeps cached cards (`state == "ready"` + `error`) and skips `sweep()`.
    let extra_blob = seal(&objects, b"extra cached blob");
    {
        let mut c = offline.locked();
        c.cache = super::cache::Journal::open(dir.path().join("showcase-cache.json"));
        track(&mut c, extra_blob, 300, 1);
    }
    refresh(&offline);
    let after_fail = serde_json::to_value(view(&offline)).unwrap();
    assert_eq!(after_fail["state"], json!("ready"));
    assert!(after_fail["error"].is_string());
    assert_eq!(after_fail["games"].as_array().unwrap().len(), 1);
    assert_eq!(after_fail["board"].as_array().unwrap().len(), 1);
    // Offline failure must not have wiped the snapshot on disk or swept cached objects.
    assert!(snap_path.is_file());
    assert!(tracked(&offline.locked()).contains(&extra_blob));

    // 4. `open_page` failure on an uncached record sets `open_page_error_at`, NOT `read_at`.
    let missing = GameKey([0xfe; 32]);
    open_page(&offline, missing);
    {
        let c = offline.locked();
        let rec = c.cards.get(&missing).unwrap();
        assert!(rec.read_at.is_none(), "failed open_page must not poison read_at");
        assert!(rec.open_page_error_at.is_some());
    }

    // 5. Corrupt snapshot or mismatched `storeRoot` is safely ignored (no panic, no bleed).
    let wrong_root = dir.path().join("wrong-root-snapshot.json");
    let mut mutated: Value =
        serde_json::from_slice(&std::fs::read(&snap_path).unwrap()).unwrap();
    mutated["storeRoot"] = json!("0:deadbeef");
    std::fs::write(&wrong_root, serde_json::to_vec(&mutated).unwrap()).unwrap();
    let isolated = showcase_on(
        delivery.clone(),
        &objects,
        0,
        &[],
        Arc::new(|_| anyhow::bail!("offline")),
    );
    super::snapshot::load(&isolated, wrong_root);
    assert!(isolated.locked().cards.get(&PICK).is_none());

    let corrupt = dir.path().join("corrupt-snapshot.json");
    std::fs::write(&corrupt, b"{not valid json").unwrap();
    let recovered = showcase_on(
        delivery.clone(),
        &objects,
        0,
        &[],
        Arc::new(|_| anyhow::bail!("offline")),
    );
    super::snapshot::load(&recovered, corrupt);
    assert!(recovered.locked().cards.get(&PICK).is_none());

    let _ = delivery.stop_role();
}
