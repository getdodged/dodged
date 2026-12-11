//! Persistent display snapshot of the showcase (`state/showcase-snapshot.json`).
//!
//! Stores only display-side TON metadata (`cards`, `curators`, `board`, `rate`,
//! `discovered_curators`, `game_count`) scoped by `(network_id, store_root)`.
//! On cold start, verified `manifest.json`, `list.json` and `original-assets.json`
//! objects are re-hydrated directly from local `PackStore` sealed objects (full
//! BLAKE3 + `check_record` verification, zero network I/O).
//!
//! Security boundary (policy §2–§6): snapshot fields are display hints only and
//! NEVER authorize purchases, transactions, release activation, or alarms.

use super::{Catalog, Originals, Record, Showcase};
use dodged_package::{Hash, MAX_MANIFEST_BYTES};
use dodged_sdk_proto::ids::GameKey;
use dodged_ton::board::{BoardState, Proposal};
use num_bigint::BigUint;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const SNAPSHOT_VERSION: u32 = 1;
const MAX_SNAPSHOT_CARDS: usize = 2000;
const MAX_SNAPSHOT_CURATORS: usize = 128;
const SNAPSHOT_DEBOUNCE: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    version: u32,
    network_id: i32,
    store_root: String,
    saved_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    game_count: Option<u64>,
    #[serde(default)]
    shown_fresh: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    board: Option<SavedBoard>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    discovered_curators: Vec<GameKey>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    curators: BTreeMap<GameKey, SavedCurator>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    cards: BTreeMap<GameKey, SavedCard>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct SavedBoard {
    at: u32,
    #[serde(default)]
    proposals: Vec<SavedProposal>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct SavedProposal {
    record: String,
    expires_at: u32,
    paid: String,
    node_key: String,
    nodes_seq: u32,
    nodes_at: u32,
    #[serde(default)]
    nodes: Vec<SocketAddr>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct SavedCurator {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    game_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    root: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    seller: String,
    #[serde(default)]
    frozen: bool,
    #[serde(default)]
    listed: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct SavedCard {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    game_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    price: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    price_usd: Option<String>,
    #[serde(default)]
    listed: bool,
    #[serde(default)]
    frozen: bool,
    #[serde(default)]
    qualifying: bool,
    #[serde(default)]
    likes: u32,
    #[serde(default)]
    dislikes: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    seller: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    release: Option<(u32, u32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    root: Option<String>,
    #[serde(default)]
    not_game: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    non_curator_root: Option<String>,
}

fn decode_hash(value: &str) -> Option<Hash> {
    hex::decode(value).ok()?.try_into().ok()
}

fn store_root_key() -> (i32, String) {
    let family = crate::ton_reads::family();
    (family.network_id, family.store_root.to_hex())
}

/// Loads `state/showcase-snapshot.json` (if present and matching the current
/// network/store_root) and rehydrates verified manifests/lists from local
/// `PackStore` for subscribed curators, Board/discovered curators, cached
/// cards, and all installed library games. Zero network I/O.
pub(super) fn load(state: &Showcase, path: PathBuf) {
    let (network_id, store_root) = store_root_key();
    let loaded = dodged_core::load_json::<Snapshot>(&path).filter(|snap| {
        snap.version == SNAPSHOT_VERSION
            && snap.network_id == network_id
            && snap.store_root == store_root
    });

    // Apply metadata into `Catalog` first (without holding lock during disk PackStore reads).
    let mut curator_roots: BTreeMap<GameKey, Hash> = BTreeMap::new();
    let mut card_roots: Vec<(GameKey, Hash)> = Vec::new();
    {
        let mut catalog = state.locked();
        catalog.snapshot_path = Some(path);
        if let Some(snap) = loaded {
            catalog.game_count = snap.game_count;
            catalog.shown_fresh = snap.shown_fresh.min(super::rules::FRESH_PAGE);
            if let Some(rate) = snap.rate.as_deref().and_then(|s| s.parse::<BigUint>().ok()) {
                catalog.rate = rate;
            }
            if let Some(saved_board) = snap.board {
                let family = crate::ton_reads::family();
                let proposals: Vec<Proposal> = saved_board
                    .proposals
                    .into_iter()
                    .filter_map(|p| {
                        Some(Proposal {
                            record: decode_hash(&p.record)?,
                            expires_at: p.expires_at,
                            paid: p.paid.parse::<BigUint>().ok()?,
                            node_key: decode_hash(&p.node_key)?,
                            nodes_seq: p.nodes_seq,
                            nodes_at: p.nodes_at,
                            nodes: p.nodes,
                        })
                    })
                    .collect();
                catalog.board = Some((
                    BoardState {
                        treasury: family.treasury.clone(),
                        prices: family.board.prices.clone(),
                        proposals,
                    },
                    saved_board.at,
                ));
            }
            catalog.discovered_curators = snap.discovered_curators.into_iter().collect();
            for (key, saved) in snap.curators {
                let root = saved.root.as_deref().and_then(decode_hash);
                let curator = catalog.curators.entry(key).or_default();
                curator.record.game_id = saved.game_id;
                curator.record.seller = saved.seller;
                curator.record.frozen = saved.frozen;
                curator.record.listed = saved.listed;
                curator.record.root = root;
                if let Some(root) = root {
                    curator_roots.insert(key, root);
                }
            }
            for (key, saved) in snap.cards {
                let root = saved.root.as_deref().and_then(decode_hash);
                let non_curator_root = saved.non_curator_root.as_deref().and_then(decode_hash);
                catalog.cards.insert(
                    key,
                    Record {
                        game_id: saved.game_id,
                        price: saved.price,
                        price_usd: saved.price_usd,
                        listed: saved.listed,
                        frozen: saved.frozen,
                        qualifying: saved.qualifying,
                        likes: saved.likes,
                        dislikes: saved.dislikes,
                        seller: saved.seller,
                        release: saved.release,
                        root,
                        manifest: None,
                        not_game: saved.not_game,
                        curator_read: None,
                        non_curator_root,
                        originals: None,
                        error: None,
                        read_at: None,
                        open_page_error_at: None,
                    },
                );
                if let Some(root) = root {
                    card_roots.push((key, root));
                }
            }
        }
        // Subscribed curators' `saved.enabled` root always takes precedence so
        // a frozen curator keeps its last enabled list.
        for &key in &catalog.saved.curators {
            if let Some(root) = catalog.saved.shown(&key) {
                curator_roots.insert(key, root);
            }
        }
    }

    // Rehydrate verified curator manifests + `list.json` from local PackStore.
    let now = crate::freshness::unix_now();
    for (key, root) in curator_roots {
        let restored = (|| {
            let manifest_bytes = super::reads::cached(state, &root, MAX_MANIFEST_BYTES)?;
            let manifest = super::reads::root_of(key, &root, &manifest_bytes).ok()?;
            let list_ref = manifest.list()?.list;
            let list_bytes = super::reads::cached(state, &list_ref.blake3, list_ref.size)?;
            Some((manifest.decode_list(&list_bytes).ok()?, manifest))
        })();
        if let Some((list, manifest)) = restored {
            let mut catalog = state.locked();
            let subscribed = catalog.saved.curators.contains(&key);
            let picks: Vec<GameKey> = list.picks.iter().map(|p| GameKey(p.game)).collect();
            let curator = catalog.curators.entry(key).or_default();
            curator.record.manifest = Some(manifest);
            curator.record.root = Some(root);
            curator.list = Some((root, list));
            if subscribed {
                catalog.first_seen(&picks, now);
            }
        }
    }

    // Merge installed/library games' local manifest roots so every library game
    // hydrates its local page (`cover`, `header`, `hero`, `screenshots`,
    // `summary`, `title`, `genres`, `requirements`, `uses`) even without a
    // snapshot — without fabricating `listed` or `price` (TON facts still load
    // cleanly once online and library games never leak into «Отборочные»).
    let library_entries = state.delivery.library_manifests();
    let mut library_missing_cover: BTreeSet<GameKey> = BTreeSet::new();
    let mut seen_cards: BTreeSet<GameKey> = card_roots.iter().map(|(k, _)| *k).collect();
    {
        let mut catalog = state.locked();
        for (key, root, meta) in library_entries {
            if seen_cards.insert(key) {
                card_roots.push((key, root));
            }
            if meta.as_ref().is_some_and(|m| m.cover.is_none()) {
                library_missing_cover.insert(key);
            }
            let card = catalog.cards.entry(key).or_default();
            if card.root.is_none() {
                card.root = Some(root);
            }
        }
    }

    // Rehydrate verified game manifests + BYOA `original-assets.json` locally.
    let mut cover_backfills = Vec::new();
    for (key, root) in card_roots {
        let Some(manifest_bytes) = super::reads::cached(state, &root, MAX_MANIFEST_BYTES) else {
            continue;
        };
        let Ok(manifest) = super::reads::root_of(key, &root, &manifest_bytes) else {
            continue;
        };
        let is_game = manifest.game().is_some();
        if is_game && library_missing_cover.contains(&key) {
            if let Some(cover) = manifest.page.cover {
                cover_backfills.push((key, cover));
            }
        }
        let originals = manifest
            .game()
            .and_then(|game| game.original_assets)
            .and_then(|orig| {
                let bytes = super::reads::cached(state, &orig.blake3, orig.size)?;
                let assets = dodged_package::OriginalAssets::decode_verified(&orig.blake3, &bytes)
                    .ok()?;
                Originals::of(&manifest, &assets).ok()
            });
        let mut catalog = state.locked();
        if let Some(card) = catalog.cards.get_mut(&key) {
            if card.root == Some(root) {
                card.not_game = !is_game;
                if is_game {
                    card.manifest = Some(manifest);
                    if originals.is_some() {
                        card.originals = originals;
                    }
                }
            }
        }
    }
    for (key, cover) in cover_backfills {
        state.delivery.remember_cover(key, cover);
    }
}

/// Persists `state/showcase-snapshot.json` atomically. Uses a trailing-edge
/// 5 s debounce when `force` is false (so rapid post-refresh P2P arrivals are
/// never dropped) and serializes writes via `Showcase::snapshot_writer` outside
/// `catalog` lock so an older snapshot can never overwrite a newer one.
pub(super) fn save(state: &Showcase, force: bool) {
    if !force {
        let arm_timer = {
            let mut catalog = state.locked();
            if catalog.snapshot_path.is_none() {
                return;
            }
            if catalog
                .snapshot_saved_at
                .is_some_and(|at| at.elapsed() < SNAPSHOT_DEBOUNCE)
            {
                let first = !catalog.snapshot_pending;
                catalog.snapshot_pending = true;
                Some(first)
            } else {
                None
            }
        };
        if let Some(arm) = arm_timer {
            if arm {
                let state = state.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(SNAPSHOT_DEBOUNCE);
                    flush(&state);
                });
            }
            return;
        }
    }
    write_now(state);
}

/// Writes the snapshot immediately if a trailing-edge save is pending (called
/// by the debounce timer and on `RunEvent::Exit`).
pub(super) fn flush(state: &Showcase) {
    if state.locked().snapshot_pending {
        write_now(state);
    }
}

fn write_now(state: &Showcase) {
    let _writer = state
        .snapshot_writer
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let library_games: BTreeSet<GameKey> = state.delivery.library_games().into_iter().collect();
    let (path, snapshot) = {
        let mut catalog = state.locked();
        catalog.snapshot_pending = false;
        let Some(path) = catalog.snapshot_path.clone() else {
            return;
        };
        let snapshot = build_snapshot(&catalog, &library_games);
        let empty = snapshot.cards.is_empty()
            && snapshot.curators.is_empty()
            && snapshot.board.is_none()
            && snapshot.game_count.is_none();
        if empty {
            return;
        }
        catalog.snapshot_saved_at = Some(Instant::now());
        (path, snapshot)
    };
    if let Err(error) = dodged_core::atomic_json(&path, &snapshot) {
        eprintln!("showcase snapshot: {error:#}");
    }
}

fn build_snapshot(catalog: &Catalog, library_games: &BTreeSet<GameKey>) -> Snapshot {
    let (network_id, store_root) = store_root_key();
    let subscribed: BTreeSet<GameKey> = catalog.saved.curators.iter().copied().collect();
    let board_keys: BTreeSet<GameKey> = catalog
        .board
        .as_ref()
        .map(|(board, _)| board.proposals.iter().map(|p| GameKey(p.record)).collect())
        .unwrap_or_default();

    // Prioritize subscribed curators, then Board slots, then discovered curators.
    let mut curators = BTreeMap::new();
    let mut seen_curators = BTreeSet::new();
    let mut curator_order: Vec<GameKey> = Vec::new();
    for &key in subscribed
        .iter()
        .chain(&board_keys)
        .chain(&catalog.discovered_curators)
    {
        if seen_curators.insert(key) {
            curator_order.push(key);
        }
    }
    for key in curator_order.into_iter().take(MAX_SNAPSHOT_CURATORS) {
        let Some(curator) = catalog.curators.get(&key) else {
            continue;
        };
        let root = curator
            .list
            .as_ref()
            .map(|(r, _)| *r)
            .or(curator.record.root);
        if root.is_none() && curator.record.game_id.is_none() {
            continue;
        }
        curators.insert(
            key,
            SavedCurator {
                game_id: curator.record.game_id,
                root: root.map(hex::encode),
                seller: curator.record.seller.clone(),
                frozen: curator.record.frozen,
                listed: curator.record.listed,
            },
        );
    }

    // Prioritize subscribed picks & library games, then newest records by `game_id`.
    let picked: BTreeSet<GameKey> = catalog
        .names()
        .into_iter()
        .flat_map(|(_, _, list)| list.picks.iter().map(|p| GameKey(p.game)))
        .collect();
    let mut candidates: Vec<(GameKey, &Record)> = catalog
        .cards
        .iter()
        .filter(|(_, card)| {
            card.game_id.is_some()
                || card.root.is_some()
                || card.price.is_some()
                || card.non_curator_root.is_some()
        })
        .map(|(k, v)| (*k, v))
        .collect();
    if candidates.len() > MAX_SNAPSHOT_CARDS {
        candidates.sort_by_key(|(key, card)| {
            let priority = if picked.contains(key) || library_games.contains(key) {
                0u8
            } else {
                1u8
            };
            (priority, std::cmp::Reverse(card.game_id.unwrap_or(0)))
        });
        candidates.truncate(MAX_SNAPSHOT_CARDS);
    }
    let cards = candidates
        .into_iter()
        .map(|(key, card)| {
            (
                key,
                SavedCard {
                    game_id: card.game_id,
                    price: card.price.clone(),
                    price_usd: card.price_usd.clone(),
                    listed: card.listed,
                    frozen: card.frozen,
                    qualifying: card.qualifying,
                    likes: card.likes,
                    dislikes: card.dislikes,
                    seller: card.seller.clone(),
                    release: card.release,
                    root: card.root.map(hex::encode),
                    not_game: card.not_game,
                    non_curator_root: card.non_curator_root.map(hex::encode),
                },
            )
        })
        .collect();

    let board = catalog.board.as_ref().map(|(state, at)| SavedBoard {
        at: *at,
        proposals: state
            .proposals
            .iter()
            .map(|p| SavedProposal {
                record: hex::encode(p.record),
                expires_at: p.expires_at,
                paid: p.paid.to_string(),
                node_key: hex::encode(p.node_key),
                nodes_seq: p.nodes_seq,
                nodes_at: p.nodes_at,
                nodes: p.nodes.clone(),
            })
            .collect(),
    });
    let rate = (catalog.rate != BigUint::ZERO).then(|| catalog.rate.to_string());

    Snapshot {
        version: SNAPSHOT_VERSION,
        network_id,
        store_root,
        saved_at: crate::freshness::unix_now(),
        game_count: catalog.game_count,
        shown_fresh: catalog.shown_fresh,
        rate,
        board,
        discovered_curators: catalog
            .discovered_curators
            .iter()
            .take(MAX_SNAPSHOT_CURATORS)
            .copied()
            .collect(),
        curators,
        cards,
    }
}
