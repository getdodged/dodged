//! Reads and objects of the showcase: proven records of curators and cards,
//! objects from the role's cache or the network, and what arrives or fails.
//! Nothing is shown before its hash and its record are checked.

use super::rules::{check_curator, fresh_numbers, qualifying, FRESH_PAGE};
use super::{Fetch, Originals, Purpose, Record, Showcase, READ_AGAIN};
use crate::freshness::unix_now;
use crate::releases::{self, Gate};
use anyhow::{Context, Result};
use dodged_ipc::{Event, ObjectSize};
use dodged_package::{Hash, Manifest, ObjectRef, MAX_MANIFEST_BYTES};
use dodged_sdk_proto::ids::GameKey;
use dodged_ton::board::BoardState;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// An object not received in this time fails: without providers in the DHT
/// the role would keep the card at «загружается».
pub(super) const FETCH_TIMEOUT: Duration = Duration::from_secs(90);

/// The page of a game shows at most this many screenshots, and the wizard
/// takes as many (the protocol allows 16).
pub(crate) const PAGE_SCREENSHOTS: usize = 8;

/// An object the showcase needs: from the role's cache if it is there, else
/// from the network; `root` is the release whose providers have it.
pub(super) struct Need {
    purpose: Purpose,
    object: ObjectRef,
    bounded: bool,
    root: Hash,
}

/// The proven record of curator `key`, at a head of at most 90 s
/// (`ton_reads::release_record`), so subscriptions and freeze checks stay fresh
/// while `WATCH` runs every 10 min.
pub(super) fn record(state: &Showcase, key: GameKey) -> Result<releases::Read> {
    record_by(state, key, crate::ton_reads::release_record)
}

/// The proven record of card `key`, at a head for display
/// (`ton_reads::showcase_record`, 600 s).
fn card_record(state: &Showcase, key: GameKey) -> Result<releases::Read> {
    record_by(state, key, crate::ton_reads::showcase_record)
}

fn record_by(
    state: &Showcase,
    key: GameKey,
    read: fn(GameKey) -> Result<releases::Read>,
) -> Result<releases::Read> {
    #[cfg(test)]
    if let Some(test) = state.catalog.lock().ok().and_then(|c| c.test.clone()) {
        let _ = read;
        return (test.reads)(key);
    }
    let _ = state;
    read(key)
}

fn game_count(state: &Showcase) -> Result<u64> {
    #[cfg(test)]
    if let Some(test) = state.catalog.lock().ok().and_then(|c| c.test.clone()) {
        return Ok(test.count);
    }
    let _ = state;
    crate::ton_reads::game_count()
}

/// Every place of the Board and the time of the block (`ton_reads::board`).
fn board(state: &Showcase) -> Result<(BoardState, u32)> {
    #[cfg(test)]
    if let Some(test) = state.catalog.lock().ok().and_then(|c| c.test.clone()) {
        return Ok((super::tests::board_of(&test.board), 0));
    }
    let _ = state;
    crate::ton_reads::board()
}

/// `lastRate` of the UsdRate for the prices in dollars (`ton_reads::shown_rate`).
fn rate(state: &Showcase) -> num_bigint::BigUint {
    #[cfg(test)]
    if state.catalog.lock().is_ok_and(|c| c.test.is_some()) {
        return num_bigint::BigUint::ZERO;
    }
    let _ = state;
    crate::ton_reads::shown_rate()
}

/// The role's PackStore, where downloaded objects lie sealed by hash.
fn objects_root(state: &Showcase) -> Result<PathBuf> {
    #[cfg(test)]
    let root = match state.catalog.lock().ok().and_then(|c| c.test.clone()) {
        Some(test) => test.objects,
        None => dodged_net::managed_pack_root()?,
    };
    #[cfg(not(test))]
    let root = {
        let _ = state;
        dodged_net::managed_pack_root()?
    };
    Ok(root)
}

/// The verified bytes of a cached object of at most `limit` bytes. Reading
/// it is using it (`cache`).
pub(super) fn cached(state: &Showcase, hash: &Hash, limit: u64) -> Option<Vec<u8>> {
    #[cfg(test)]
    let bytes = match state.catalog.lock().ok().and_then(|c| c.test.clone()) {
        Some(test) => dodged_net::sealed_object_bytes(&test.objects, hash, limit)?,
        None => dodged_net::sealed_object_bytes_in(&state.delivery.pack_stores(), hash, limit)?,
    };
    #[cfg(not(test))]
    let bytes = dodged_net::sealed_object_bytes_in(&state.delivery.pack_stores(), hash, limit)?;
    if let Ok(mut catalog) = state.catalog.lock() {
        catalog.cache.used(hash, unix_now());
    }
    Some(bytes)
}

pub(super) fn get(state: &Showcase, needs: Vec<Need>) {
    let catalog = &state.catalog;
    for need in needs {
        let hash = need.object.blake3;
        let limit = if need.bounded {
            MAX_MANIFEST_BYTES
        } else {
            need.object.size
        };
        // The page of a pick is asked from the seeders again
        // (`rules::RECHECK`): it leaves the cache first, so only they can
        // answer. A page delivery holds stays — this node serves it itself.
        let due = match need.purpose {
            Purpose::Card(key) => catalog.lock().is_ok_and(|c| {
                !c.verdict_of(key, None).picked_by.is_empty() && c.recheck_due(key, unix_now())
            }).then_some(key),
            _ => None,
        };
        let mut recheck = false;
        if let Some(key) = due {
            let held = state.delivery.held_objects().is_some_and(|held| held.contains(&hash));
            if held {
                if let Ok(mut c) = catalog.lock() {
                    c.fetched_now(key, unix_now());
                }
            } else if state.delivery.remove_objects(&[hash]).contains(&hash) {
                recheck = true;
                if let Ok(mut c) = catalog.lock() {
                    c.cache.forget(&hash);
                }
            }
        }
        if !recheck {
            if let Some(bytes) = cached(state, &hash, limit) {
                arrived(state, need.purpose, &hash, &bytes);
                continue;
            }
        }
        if catalog
            .lock()
            .is_ok_and(|mut c| c.awaited(&hash, need.purpose))
        {
            continue;
        }
        let size = if need.bounded {
            ObjectSize::Bounded(MAX_MANIFEST_BYTES)
        } else {
            ObjectSize::Exact(need.object.size)
        };
        // The wait is registered before the request leaves: a fast answer
        // (the object is already in the role's store) finds it.
        let mut waiting = None;
        let sent = state
            .delivery
            .fetch_object_awaited(hash, size, need.root, |request_id| {
                waiting = Some(request_id);
                if let Ok(mut c) = catalog.lock() {
                    c.fetches.insert(
                        request_id,
                        Fetch {
                            purposes: vec![need.purpose],
                            hash,
                            since: Instant::now(),
                        },
                    );
                }
            });
        if let Err(error) = sent {
            if let (Some(request_id), Ok(mut c)) = (waiting, catalog.lock()) {
                c.fetches.remove(&request_id);
            }
            failed(state, need.purpose, error);
        }
    }
}

fn record_of(read: &releases::Read) -> Record {
    let (price, price_usd) = crate::ton_reads::shown_price(&read.record, read.at);
    Record {
        game_id: Some(read.game_id),
        price: Some(price),
        price_usd,
        listed: read.record.listed,
        frozen: read.record.frozen,
        likes: read.record.likes,
        dislikes: read.record.dislikes,
        seller: read.record.keys.seller_payout.to_hex(),
        release: read
            .record
            .current
            .as_ref()
            .map(|current| (current.release_id, current.activation_at)),
        ..Record::default()
    }
}

fn allowed_curator_root(catalog: &super::Catalog, key: GameKey) -> Option<Hash> {
    let curator = catalog.curators.get(&key)?;
    let read = curator.read.as_ref()?;
    let (current, _) = read.current()?;
    let shown = curator
        .list
        .as_ref()
        .map(|(root, _)| *root)
        .or_else(|| catalog.saved.shown(&key));
    match releases::gate(Some(read), &current) {
        Gate::Enable => Some(current),
        _ => shown,
    }
}

/// Reads a curator record and asks for the list it may show.
pub(super) fn read_curator(state: &Showcase, key: GameKey) -> Vec<Need> {
    let raw = record(state, key);
    let Ok(mut catalog) = state.catalog.lock() else {
        return Vec::new();
    };
    let saved = catalog.saved.curators.contains(&key);
    let read = match raw {
        Ok(read) => match check_curator(&read) {
            Ok(()) => read,
            Err(error) => {
                let curator = catalog.curators.entry(key).or_default();
                curator.read = None;
                curator.pending = None;
                curator.list = None;
                curator.record = Record {
                    error: Some(format!("{error:#}")),
                    ..record_of(&read)
                };
                if saved && catalog.saved.enabled.remove(&key).is_some() {
                    let _ = catalog.save();
                }
                return Vec::new();
            }
        },
        Err(error) => {
            catalog.curators.entry(key).or_default().record.error = Some(format!("{error:#}"));
            return Vec::new();
        }
    };
    let fresh = record_of(&read);
    // The first read of a session asks for the list again even when it was
    // restored from the cache: its pictures and cards follow its arrival.
    let first = catalog.curators.get(&key).is_none_or(|c| c.read.is_none());
    if saved {
        if let std::collections::btree_map::Entry::Vacant(seen) = catalog.saved.seen.entry(key) {
            seen.insert(read.at);
            let _ = catalog.save();
        }
    }
    catalog.curators.entry(key).or_default().read = Some(read.clone());
    let curator = catalog.curators.entry(key).or_default();
    curator.record = Record {
        root: curator.record.root,
        manifest: curator.record.manifest.take(),
        ..fresh
    };
    if read.current().is_none() {
        curator.pending = None;
        curator.list = None;
        curator.record.root = None;
        curator.record.manifest = None;
        return Vec::new();
    }
    // A frozen record enables no new list (§3.7).
    let target = allowed_curator_root(&catalog, key);
    let curator = catalog.curators.entry(key).or_default();
    if curator
        .pending
        .as_ref()
        .is_some_and(|(root, _)| Some(*root) != target)
    {
        curator.pending = None;
    }
    match target {
        Some(root) if first || curator.list.as_ref().map(|(shown, _)| *shown) != Some(root) => {
            vec![Need {
                purpose: Purpose::Curator(key),
                object: ObjectRef {
                    blake3: root,
                    size: 0,
                },
                bounded: true,
                root,
            }]
        }
        _ => Vec::new(),
    }
}

/// Reads the GameSale of a card and asks for its root. Policy §6: a release
/// that left «Отборочные» (`rules::qualifying`) of a record no curator of
/// the player picked is not asked for, and its page and cover are dropped.
fn read_card(state: &Showcase, key: GameKey) -> Vec<Need> {
    // Check and mark under one lock: two threads never read the same card.
    let claimed = state.catalog.lock().is_ok_and(|mut c| {
        let card = c.cards.entry(key).or_default();
        if card.read_at.is_some_and(|at| at.elapsed() < READ_AGAIN) {
            return false;
        }
        card.read_at = Some(Instant::now());
        true
    });
    if !claimed {
        return Vec::new();
    }
    let read = card_record(state, key);
    // A price in dollars is shown at the rate: it is read before the lock
    // (`record_of` then finds it kept).
    let usd = |r: &releases::Read| *r.record.effective_price_usd(r.at) != num_bigint::BigUint::ZERO;
    if read.as_ref().is_ok_and(usd) {
        crate::ton_reads::shown_rate();
    }
    let Ok(mut catalog) = state.catalog.lock() else {
        return Vec::new();
    };
    let picked = !catalog.verdict_of(key, None).picked_by.is_empty();
    let in_library = state.delivery.library_games().contains(&key);
    // A page shown already is asked again when the seeders are due to be asked.
    let current_root = read.as_ref().ok().and_then(|read| read.current()).map(|(root, _)| root);
    let due = picked && current_root.is_some() && catalog.recheck_due(key, unix_now());
    let card = catalog.cards.entry(key).or_default();
    let read = match read {
        Ok(read) => read,
        Err(error) => {
            card.error = Some(format!("{error:#}"));
            // Allow retry immediately rather than blocking for READ_AGAIN.
            card.read_at = None;
            return Vec::new();
        }
    };
    let fresh = record_of(&read);
    let curator_ok = check_curator(&read).is_ok() && !read.record.frozen;
    let current_any = read.current().map(|(root, _)| root);
    let non_curator_root = card.non_curator_root.or_else(|| {
        (card.manifest.is_some() && card.root == current_any)
            .then_some(card.root)
            .flatten()
    });
    let shown = read
        .current()
        .filter(|(_, activation_at)| picked || qualifying(*activation_at, read.at));
    let current = shown.map(|(root, _)| root);
    let keep = card.root == current;
    *card = Record {
        root: card.root.filter(|_| keep),
        manifest: card.manifest.take().filter(|_| keep),
        curator_read: curator_ok.then(|| read.clone()),
        non_curator_root,
        // Keep `read_at` even when `current` is none (e.g. older than 14 days
        // and not picked) so «Показать ещё» does not re-read earlier pages O(N²);
        // `arrived(Purpose::List)` clears `read_at` when a curator picks it.
        read_at: card.read_at,
        ..fresh
    };
    match current {
        Some(root) if !keep || due => vec![Need {
            purpose: Purpose::Card(key),
            object: ObjectRef {
                blake3: root,
                size: 0,
            },
            bounded: true,
            root,
        }],
        Some(root) if picked || in_library => {
            // A card first read while unpicked («Отборочные» or direct link) skipped its
            // cover and originals; once picked by a subscribed curator or installed in the
            // library, fetch them now without requiring a restart or a new release.
            let mut needs = Vec::new();
            if let Some(manifest) = card.manifest.as_ref() {
                if let Some(cover) = manifest.page.cover {
                    needs.push(Need {
                        purpose: Purpose::Image,
                        object: cover,
                        bounded: false,
                        root,
                    });
                }
                if picked && card.originals.is_none() {
                    if let Some(object) = manifest.game().and_then(|game| game.original_assets) {
                        needs.push(Need {
                            purpose: Purpose::Originals(key),
                            object,
                            bounded: false,
                            root,
                        });
                    }
                }
            }
            needs
        }
        None if curator_ok && !picked => {
            let Some(root) = current_any else {
                return Vec::new();
            };
            if non_curator_root == Some(root) {
                return Vec::new();
            }
            if catalog.subscribed().contains(&key) {
                if catalog.curators.get(&key).is_some_and(|c| c.list.is_some()) {
                    catalog.discovered_curators.insert(key);
                }
                return Vec::new();
            }
            if catalog.board_places().iter().any(|(k, _)| *k == key) {
                return Vec::new();
            }
            if catalog
                .curators
                .get(&key)
                .is_some_and(|c| c.list.as_ref().map(|(r, _)| *r) == Some(root))
            {
                catalog.discovered_curators.insert(key);
                return Vec::new();
            }
            let curator = catalog.curators.entry(key).or_default();
            curator.read = Some(read.clone());
            curator.record = record_of(&read);
            vec![Need {
                purpose: Purpose::Curator(key),
                object: ObjectRef {
                    blake3: root,
                    size: 0,
                },
                bounded: true,
                root,
            }]
        }
        _ => Vec::new(),
    }
}

/// Applies an already-proven `GameSale` read (from delivery or publish) to an
/// existing showcase card without making an extra TON read; queues a new card
/// manifest fetch if the current release root changed.
pub(super) fn apply_read(state: &Showcase, key: GameKey, read: &releases::Read) {
    if *read.record.effective_price_usd(read.at) != num_bigint::BigUint::ZERO {
        crate::ton_reads::shown_rate();
    }
    let mut needs = Vec::new();
    let mut changed = false;
    {
        let Ok(mut catalog) = state.catalog.lock() else {
            return;
        };
        let picked = !catalog.verdict_of(key, None).picked_by.is_empty();
        if let Some(card) = catalog.cards.get_mut(&key) {
            let fresh = record_of(read);
            let shown = read
                .current()
                .filter(|(_, activation_at)| picked || qualifying(*activation_at, read.at));
            let current = shown.map(|(root, _)| root);
            let keep = card.root == current;
            let same = card.game_id == fresh.game_id
                && card.price == fresh.price
                && card.price_usd == fresh.price_usd
                && card.listed == fresh.listed
                && card.frozen == fresh.frozen
                && card.likes == fresh.likes
                && card.dislikes == fresh.dislikes
                && card.seller == fresh.seller
                && card.release == fresh.release
                && card.error.is_none()
                && keep;
            *card = Record {
                root: card.root.filter(|_| keep),
                manifest: card.manifest.take().filter(|_| keep),
                not_game: card.not_game && keep,
                originals: card.originals.take().filter(|_| keep),
                read_at: Some(Instant::now()),
                ..fresh
            };
            if let Some(root) = current {
                if !keep {
                    needs.push(Need {
                        purpose: Purpose::Card(key),
                        object: ObjectRef {
                            blake3: root,
                            size: 0,
                        },
                        bounded: true,
                        root,
                    });
                }
            }
            changed = !same;
        }
        if let Some(curator) = catalog.curators.get_mut(&key) {
            let current_root = read.current().map(|(root, _)| root);
            if curator.record.root != current_root {
                curator.record.read_at = None;
            }
        }
    }
    if !needs.is_empty() {
        get(state, needs);
    }
    if changed {
        remember_metadata(state);
        state.notify_updated();
    }
}

/// Re-reads one showcase card right now (called by `refresh_card_later`).
#[cfg(not(test))]
pub(super) fn refresh_one_card(state: &Showcase, key: GameKey) {
    let needs = read_card(state, key);
    get(state, needs);
    remember_metadata(state);
}

/// Re-reads the Board once, updates `catalog.board`, persists Board DHT nodes,
/// and returns `true` when the Board proposals changed compared to the last read.
#[cfg(not(test))]
pub(super) fn refresh_board_now(state: &Showcase) -> bool {
    let Ok(fresh_board) = board(state) else {
        return false;
    };
    if crate::ton_reads::persist_board_nodes(&fresh_board.0, fresh_board.1) > 0 {
        state.delivery.apply_board_nodes();
    }
    let fresh_rate = rate(state);
    let (changed, places) = {
        let mut c = state.locked();
        let changed = c.board.as_ref().map(|(b, _)| b) != Some(&fresh_board.0);
        c.board = Some(fresh_board);
        c.rate = fresh_rate;
        (changed, c.board_places())
    };
    let keys: Vec<GameKey> = places.into_iter().map(|(key, _)| key).collect();
    read_board(state, &keys);
    changed
}

/// The records `keys` standing on the Board are read as curators without a
/// subscription (policy §6): the record of each one the player is not
/// subscribed to is read with proofs and its list asked for, as for a
/// subscription, at most once per [`READ_AGAIN`] while missing and once per
/// `WATCH` (10 min) once loaded so Board/linked curators stay fresh without
/// restarting. Nothing is subscribed.
pub(super) fn read_board(state: &Showcase, keys: &[GameKey]) {
    let claim = |key: &GameKey| {
        state.catalog.lock().is_ok_and(|mut c| {
            if c.subscribed().contains(key) {
                return false;
            }
            let curator = c.curators.entry(*key).or_default();
            let read = &mut curator.record.read_at;
            let ttl = if curator.list.is_some() {
                super::WATCH
            } else {
                READ_AGAIN
            };
            let due = !read.is_some_and(|at| at.elapsed() < ttl);
            if due {
                *read = Some(Instant::now());
            }
            due
        })
    };
    for key in keys.iter().copied().filter(claim) {
        let needs = read_curator(state, key);
        // The read replaced the record: keep the claim only when the read
        // succeeded, so transient TON errors can retry immediately (`catalog_linked`).
        if let Ok(mut catalog) = state.catalog.lock() {
            if let Some(curator) = catalog.curators.get_mut(&key) {
                curator.record.read_at = curator.record.error.is_none().then(Instant::now);
            }
        }
        get(state, needs);
    }
}

/// Cooldown before `open_page` retries a transient TON read failure on an unread card.
const OPEN_PAGE_ERROR_RETRY: Duration = Duration::from_secs(15);

/// The page of game `key` is opened: the header, the hero and the
/// screenshots of its verified page are asked from the seeders of its
/// release, the first [`PAGE_SCREENSHOTS`] screenshots.
/// If the record itself has not been read yet, only its TON numbers (`GameSale`)
/// are read — never an unverified page or images from P2P (policy §9).
pub(super) fn open_page(state: &Showcase, key: GameKey) {
    let unread = state.catalog.lock().is_ok_and(|c| {
        c.cards.get(&key).is_none_or(|card| {
            card.price.is_none()
                && (card.error.is_none()
                    || card
                        .read_at
                        .is_none_or(|at| at.elapsed() >= OPEN_PAGE_ERROR_RETRY))
        })
    });
    if unread {
        // The price in dollars may read the rate: before the lock.
        let read = card_record(state, key).map(|read| record_of(&read));
        let mut updated = false;
        if let Ok(mut catalog) = state.catalog.lock() {
            let card = catalog.cards.entry(key).or_default();
            if card.price.is_none() {
                match read {
                    Ok(fresh) => {
                        *card = Record {
                            root: card.root,
                            manifest: card.manifest.take(),
                            not_game: card.not_game,
                            read_at: Some(Instant::now()),
                            ..fresh
                        };
                        updated = true;
                    }
                    Err(error) => {
                        card.error = Some(format!("{error:#}"));
                        card.read_at = Some(Instant::now());
                    }
                }
            }
        }
        if updated {
            state.notify_updated();
        }
    }
    let needs = match state.catalog.lock() {
        Ok(mut catalog) => {
            catalog.opened_pages.insert(key);
            (|| {
                let card = catalog.cards.get(&key)?;
                let (root, manifest) = (card.root?, card.manifest.as_ref()?);
                let page = &manifest.page;
                let shots = page.screenshots.iter().take(PAGE_SCREENSHOTS);
                let shots = page.header.iter().chain(&page.hero).chain(shots);
                let need = |object: &ObjectRef| Need {
                    purpose: Purpose::Image,
                    object: *object,
                    bounded: false,
                    root,
                };
                Some(shots.map(need).collect())
            })()
            .unwrap_or_default()
        }
        Err(_) => return,
    };
    get(state, needs);
}

/// The window shows picture `hash` that is not here yet:
/// - `page.header` of any verified page (the showcase banner);
/// - `page.cover` of a card picked by a subscribed curator, installed in the
///   library, or whose page was opened in this session;
/// - `page.hero` and the first `PAGE_SCREENSHOTS` screenshots once that game's
///   page was opened in this session (retries transient cold-start failures);
/// - `pick.cover` of a subscribed curator, or the first `BOARD_COVERS` (4)
///   picks of a Board/discovered curator card.
/// Unpicked unopened «Отборочные» covers and heroes are never requested here
/// (policy §6, §9).
pub(super) fn shown_header(state: &Showcase, hash: &Hash) {
    let library = state.delivery.library_games();
    let need = state.catalog.lock().ok().and_then(|catalog| {
        catalog
            .cards
            .iter()
            .find_map(|(&key, card)| {
                let root = card.root?;
                let page = &card.manifest.as_ref()?.page;
                if let Some(header) = page.header.filter(|h| h.blake3 == *hash) {
                    return Some(Need {
                        purpose: Purpose::Image,
                        object: header,
                        bounded: false,
                        root,
                    });
                }
                let opened = catalog.opened_pages.contains(&key);
                if let Some(cover) = page.cover.filter(|c| c.blake3 == *hash) {
                    let allowed = opened
                        || library.contains(&key)
                        || !catalog.verdict_of(key, None).picked_by.is_empty();
                    if allowed {
                        return Some(Need {
                            purpose: Purpose::Image,
                            object: cover,
                            bounded: false,
                            root,
                        });
                    }
                }
                if opened {
                    if let Some(hero) = page.hero.filter(|h| h.blake3 == *hash) {
                        return Some(Need {
                            purpose: Purpose::Image,
                            object: hero,
                            bounded: false,
                            root,
                        });
                    }
                    if let Some(shot) = page
                        .screenshots
                        .iter()
                        .take(PAGE_SCREENSHOTS)
                        .copied()
                        .find(|s| s.blake3 == *hash)
                    {
                        return Some(Need {
                            purpose: Purpose::Image,
                            object: shot,
                            bounded: false,
                            root,
                        });
                    }
                }
                None
            })
            .or_else(|| {
                let subscribed = catalog.subscribed();
                catalog.curators.iter().find_map(|(&curator_key, curator)| {
                    let (root, list) = curator.list.as_ref()?;
                    let limit = if subscribed.contains(&curator_key) {
                        usize::MAX
                    } else {
                        super::BOARD_COVERS
                    };
                    let cover = list
                        .picks
                        .iter()
                        .take(limit)
                        .filter_map(|p| p.cover)
                        .find(|c| c.blake3 == *hash)?;
                    Some(Need {
                        purpose: Purpose::Image,
                        object: cover,
                        bounded: false,
                        root: *root,
                    })
                })
            })
    });
    if let Some(need) = need {
        get(state, vec![need]);
    }
}

/// The verified root `hash` of a release of record `key`.
fn root_of(key: GameKey, hash: &Hash, bytes: &[u8]) -> Result<Manifest> {
    let manifest = Manifest::decode_verified(hash, bytes)?;
    manifest.check_record(&key.0)?;
    Ok(manifest)
}

/// A verified object arrived: parse it and ask for what follows from it.
fn arrived(state: &Showcase, purpose: Purpose, hash: &Hash, bytes: &[u8]) {
    let mut follow = Vec::new();
    let mut cards = Vec::new();
    {
        let Ok(mut catalog) = state.catalog.lock() else {
            return;
        };
        let result = (|| -> Result<()> {
            match purpose {
                Purpose::Curator(key) => {
                    if allowed_curator_root(&catalog, key) != Some(*hash) {
                        return Ok(());
                    }
                    let ephemeral = !catalog.subscribed().contains(&key)
                        && !catalog.board_places().iter().any(|(k, _)| *k == key)
                        && catalog.cards.contains_key(&key);
                    let manifest = match root_of(key, hash, bytes) {
                        Ok(manifest) => manifest,
                        Err(error) => {
                            if ephemeral {
                                catalog.cards.entry(key).or_default().non_curator_root =
                                    Some(*hash);
                                catalog.curators.remove(&key);
                            }
                            return Err(error);
                        }
                    };
                    let Some(list) = manifest.list().map(|l| l.list) else {
                        catalog.cards.entry(key).or_default().non_curator_root = Some(*hash);
                        if ephemeral {
                            catalog.curators.remove(&key);
                        }
                        anyhow::bail!("это не список куратора: манифест записи другого вида");
                    };
                    if ephemeral {
                        catalog.discovered_curators.insert(key);
                    }
                    let curator = catalog.curators.get_mut(&key).context("куратор удалён")?;
                    follow.push(Need {
                        purpose: Purpose::List(key),
                        object: list,
                        bounded: false,
                        root: *hash,
                    });
                    curator.pending = Some((*hash, manifest));
                }
                Purpose::Card(key) => {
                    let manifest = root_of(key, hash, bytes)?;
                    if manifest.kind == dodged_package::Kind::CuratorList {
                        let cread = {
                            let card = catalog.cards.entry(key).or_default();
                            card.not_game = true;
                            card.root = None;
                            card.manifest = None;
                            card.curator_read.clone()
                        };
                        if let (Some(cread), Some(list)) =
                            (cread, manifest.list().map(|l| l.list))
                        {
                            catalog.discovered_curators.insert(key);
                            let subscribed = catalog.subscribed().contains(&key);
                            let already = catalog
                                .curators
                                .get(&key)
                                .is_some_and(|c| c.list.as_ref().map(|(r, _)| *r) == Some(*hash));
                            if !subscribed && !already {
                                let curator = catalog.curators.entry(key).or_default();
                                curator.read = Some(cread.clone());
                                curator.record = record_of(&cread);
                                curator.pending = Some((*hash, manifest));
                                follow.push(Need {
                                    purpose: Purpose::List(key),
                                    object: list,
                                    bounded: false,
                                    root: *hash,
                                });
                            }
                            return Ok(());
                        }
                        anyhow::bail!("запись — не игра");
                    }
                    if manifest.kind != dodged_package::Kind::Game {
                        let card = catalog.cards.entry(key).or_default();
                        card.not_game = true;
                        card.non_curator_root = Some(*hash);
                        anyhow::bail!("запись — не игра");
                    }
                    // «Отборочные» show no cover: only a pick's or installed library game's is asked for.
                    let picked = !catalog.verdict_of(key, None).picked_by.is_empty();
                    let in_library = state.delivery.library_games().contains(&key);
                    if let Some(cover) = manifest.page.cover.filter(|_| picked || in_library) {
                        follow.push(Need {
                            purpose: Purpose::Image,
                            object: cover,
                            bounded: false,
                            root: *hash,
                        });
                    }
                    // The game a pick is of: the originals it requires.
                    let originals = manifest.game().and_then(|game| game.original_assets);
                    if let Some(object) = originals.filter(|_| picked) {
                        follow.push(Need {
                            purpose: Purpose::Originals(key),
                            object,
                            bounded: false,
                            root: *hash,
                        });
                    }
                    let card = catalog.cards.entry(key).or_default();
                    card.manifest = Some(manifest);
                    card.originals = None;
                    card.root = Some(*hash);
                    card.non_curator_root = Some(*hash);
                    card.not_game = false;
                    card.error = None;
                }
                Purpose::List(key) => {
                    let allowed = allowed_curator_root(&catalog, key);
                    let curator = catalog.curators.get_mut(&key).context("куратор удалён")?;
                    let Some((root, manifest)) = curator.pending.as_ref() else {
                        return Ok(());
                    };
                    let root = *root;
                    if allowed != Some(root) {
                        curator.pending = None;
                        return Ok(());
                    }
                    let list = manifest.decode_list(bytes)?;
                    let (_, manifest) = curator.pending.take().context("нет манифеста")?;
                    // The list of a curator of the Board is not saved and its
                    // cards are not read, but up to `BOARD_COVERS` (4) pick
                    // cover thumbnails are fetched so newcomers see previews
                    // before subscribing (policy §6).
                    let subscribed = catalog.subscribed().contains(&key);
                    let curator = catalog.curators.get_mut(&key).context("куратор удалён")?;
                    if subscribed {
                        for pick in &list.picks {
                            cards.push(GameKey(pick.game));
                            if let Some(cover) = pick.cover {
                                follow.push(Need {
                                    purpose: Purpose::Image,
                                    object: cover,
                                    bounded: false,
                                    root,
                                });
                            }
                        }
                    } else {
                        for cover in list
                            .picks
                            .iter()
                            .take(super::BOARD_COVERS)
                            .filter_map(|pick| pick.cover)
                        {
                            follow.push(Need {
                                purpose: Purpose::Image,
                                object: cover,
                                bounded: false,
                                root,
                            });
                        }
                    }
                    curator.record.root = Some(root);
                    curator.record.manifest = Some(manifest);
                    curator.list = Some((root, list));
                    curator.record.error = None;
                    // The root a subscription showed — the default curator's
                    // too — is shown at the next start before any read.
                    if subscribed {
                        catalog.saved.enabled.insert(key, hex::encode(root));
                        catalog.save()?;
                    }
                }
                Purpose::Originals(key) => {
                    let card = catalog.cards.get_mut(&key).context("запись не прочитана")?;
                    let manifest = card.manifest.as_ref().context("страница не пришла")?;
                    let named = manifest.game().and_then(|game| game.original_assets);
                    // A declaration of a release no longer shown is not used.
                    if named.map(|object| object.blake3) != Some(*hash) {
                        return Ok(());
                    }
                    let assets = dodged_package::OriginalAssets::decode_verified(hash, bytes)?;
                    card.originals = Some(Originals::of(manifest, &assets)?);
                }
                Purpose::Image => {}
            }
            Ok(())
        })();
        if let Err(error) = result {
            drop(catalog);
            failed(state, purpose, format!("{error:#}"));
            return;
        }
        // A pick seen for the first time: from now its seeders have
        // `rules::ALIVE` to give a page of it. If it was previously read as a
        // non-qualifying fresh record without a manifest, allow re-reading now.
        catalog.first_seen(&cards, unix_now());
        for &pick in &cards {
            if let Some(card) = catalog.cards.get_mut(&pick) {
                if card.manifest.is_none() {
                    card.read_at = None;
                } else if let (Some(root), Some(manifest)) = (card.root, card.manifest.as_ref()) {
                    // Card was already cached before this curator picked it (e.g. from
                    // «Отборочные»): fetch its cover and originals right away.
                    if let Some(cover) = manifest.page.cover {
                        follow.push(Need {
                            purpose: Purpose::Image,
                            object: cover,
                            bounded: false,
                            root,
                        });
                    }
                    if card.originals.is_none() {
                        if let Some(object) = manifest.game().and_then(|game| game.original_assets) {
                            follow.push(Need {
                                purpose: Purpose::Originals(pick),
                                object,
                                bounded: false,
                                root,
                            });
                        }
                    }
                }
            }
        }
    }
    get(state, follow);
    if !cards.is_empty() {
        let state = state.clone();
        std::thread::spawn(move || {
            crate::ton_reads::in_background(|| {
                let needs = cards
                    .into_iter()
                    .flat_map(|card| read_card(&state, card))
                    .collect();
                get(&state, needs);
            });
            remember_metadata(&state);
            state.notify_updated();
        });
    }
}

/// After a restart: the list each subscribed curator showed last, with the
/// titles and covers of its cards, parsed from the role's cache, so that the
/// showcase is there before the first read of TON. Nothing is asked from the
/// network here; a list that is not in the cache comes with the first refresh.
pub(super) fn restore_lists(state: &Showcase) {
    let shown: Vec<(GameKey, Hash)> = match state.catalog.lock() {
        Ok(catalog) => catalog
            .saved
            .curators
            .iter()
            .copied()
            .filter_map(|key| Some((key, catalog.saved.shown(&key)?)))
            .collect(),
        Err(_) => return,
    };
    for (key, root) in shown {
        let list = (|| {
            let manifest = cached(state, &root, MAX_MANIFEST_BYTES)?;
            let manifest = root_of(key, &root, &manifest).ok()?;
            let object = manifest.list()?.list;
            let list = cached(state, &object.blake3, object.size)?;
            Some((manifest.decode_list(&list).ok()?, manifest))
        })();
        if let (Some((list, manifest)), Ok(mut catalog)) = (list, state.catalog.lock()) {
            let picks: Vec<GameKey> = list.picks.iter().map(|pick| GameKey(pick.game)).collect();
            let curator = catalog.curators.entry(key).or_default();
            curator.record.manifest = Some(manifest);
            curator.record.root = Some(root);
            curator.list = Some((root, list));
            catalog.first_seen(&picks, unix_now());
        }
    }
}

/// Gives delivery the display hints of the games its library owns.
fn remember_metadata(state: &Showcase) {
    let games = state.delivery.library_games();
    let known: Vec<_> = match state.catalog.lock() {
        Ok(catalog) => games
            .into_iter()
            .filter_map(|game| Some((game, catalog.metadata(game)?)))
            .collect(),
        Err(_) => return,
    };
    state.delivery.remember_games(known);
}

fn failed(state: &Showcase, purpose: Purpose, error: String) {
    if let Ok(mut catalog) = state.catalog.lock() {
        match purpose {
            Purpose::Curator(key) | Purpose::List(key) => {
                if let Some(curator) = catalog.curators.get_mut(&key) {
                    curator.record.error = Some(error);
                }
            }
            Purpose::Card(key) => {
                // The network was asked for its page and did not give it.
                catalog.missed_now(key, unix_now());
                catalog.cards.entry(key).or_default().error = Some(error);
            }
            Purpose::Originals(_) | Purpose::Image => {}
        }
    }
}

fn limit_of(purpose: Purpose) -> u64 {
    match purpose {
        Purpose::Curator(_) | Purpose::Card(_) => MAX_MANIFEST_BYTES,
        Purpose::List(_) => dodged_package::MAX_LIST_BYTES,
        Purpose::Image => dodged_package::MAX_CONTENT_BYTES,
        Purpose::Originals(_) => dodged_package::MAX_ORIGINAL_ASSETS_BYTES,
    }
}

/// An awaited object did not come: its download failed, was cancelled or
/// expired. The wait fails, and what the download left in the role's cache
/// is removed — unless delivery holds the object (`Delivery::remove_objects`)
/// or it lies there sealed, which this download did not do. A refresh asks
/// for the object again, from the start.
fn lost(state: &Showcase, fetch: Fetch, reason: String) {
    for purpose in fetch.purposes {
        failed(state, purpose, reason.clone());
    }
    let id = dodged_net::ObjectId::from_bytes(fetch.hash);
    let sealed =
        objects_root(state).is_ok_and(|root| dodged_net::sealed_object_path(&root, id).exists());
    if !sealed {
        state.delivery.remove_objects(&[fetch.hash]);
    }
}

/// A role event of a showcase object; other events are not ours.
pub fn on_event(state: &Showcase, event: &Event) {
    let (request_id, result) = match event {
        Event::DownloadComplete {
            request_id,
            total_bytes,
            ..
        } => (*request_id, Ok(*total_bytes)),
        Event::DownloadFailed {
            request_id, reason, ..
        } => (*request_id, Err(reason.clone())),
        _ => return,
    };
    let Some(fetch) = state.catalog.lock().ok().and_then(|mut c| {
        let fetch = c.fetches.remove(&request_id)?;
        // What the showcase downloaded is its own to remove later; a page
        // that came from the seeders keeps its pick live (`rules::alive`).
        if let Ok(size) = result {
            c.cache.fetched(fetch.hash, size, unix_now());
            for purpose in &fetch.purposes {
                if let Purpose::Card(key) = purpose {
                    c.fetched_now(*key, unix_now());
                }
            }
        }
        Some(fetch)
    }) else {
        return;
    };
    let failure = result.err();
    match failure {
        // Delivery has applied the event (`Notice::Role`): the request no
        // longer counts as a download that runs.
        Some(reason) => {
            eprintln!("showcase download failed (req={request_id}): {reason}");
            lost(
                state,
                fetch,
                crate::delivery::humanize_download_error(&reason),
            );
        }
        None => {
            let limit = fetch
                .purposes
                .iter()
                .copied()
                .map(limit_of)
                .max()
                .unwrap_or(MAX_MANIFEST_BYTES);
            match cached(state, &fetch.hash, limit) {
                Some(bytes) => {
                    for purpose in fetch.purposes {
                        if bytes.len() as u64 <= limit_of(purpose) {
                            arrived(state, purpose, &fetch.hash, &bytes);
                        } else {
                            failed(state, purpose, "объект не прошёл проверку".into());
                        }
                    }
                }
                None => {
                    for purpose in fetch.purposes {
                        failed(state, purpose, "объект не прошёл проверку".into());
                    }
                }
            }
        }
    }
    state.notify_updated();
}

/// The player cancelled a showcase object on the downloads page.
pub fn cancelled(state: &Showcase, request_id: u64) {
    let fetch = state
        .catalog
        .lock()
        .ok()
        .and_then(|mut c| c.fetches.remove(&request_id));
    if let Some(fetch) = fetch {
        lost(state, fetch, "Загрузка отменена".into());
        state.notify_updated();
    }
}

/// Objects still missing after [`FETCH_TIMEOUT`] fail; a refresh asks again.
pub(super) fn expire(state: &Showcase) {
    let expired: Vec<_> = state
        .catalog
        .lock()
        .map(|mut c| {
            let old: Vec<u64> = c
                .fetches
                .iter()
                .filter(|(_, f)| f.since.elapsed() >= FETCH_TIMEOUT)
                .map(|(id, _)| *id)
                .collect();
            old.into_iter()
                .filter_map(|id| Some((id, c.fetches.remove(&id)?)))
                .collect()
        })
        .unwrap_or_default();
    if expired.is_empty() {
        return;
    }
    let root = objects_root(state).ok();
    let reason = format!(
        "не получено из сети за {} с: нет доступных раздающих",
        FETCH_TIMEOUT.as_secs()
    );
    let mut to_remove = Vec::new();
    for (request_id, fetch) in expired {
        state.delivery.cancel_object(request_id);
        for purpose in fetch.purposes {
            failed(state, purpose, reason.clone());
        }
        let id = dodged_net::ObjectId::from_bytes(fetch.hash);
        let sealed = root
            .as_ref()
            .is_some_and(|dir| dodged_net::sealed_object_path(dir, id).exists());
        if !sealed {
            to_remove.push(fetch.hash);
        }
    }
    if !to_remove.is_empty() {
        state.delivery.remove_objects(&to_remove);
    }
}

/// Clears `refreshing` if a refresh thread panics so future refreshes are
/// never permanently blocked.
struct RefreshGuard<'a>(&'a Showcase);

impl Drop for RefreshGuard<'_> {
    fn drop(&mut self) {
        let mut c = self.0.locked();
        c.refreshing = false;
        c.pending_refresh = super::PendingRefresh::None;
    }
}

/// Runs a claimed background pass (`More` or `Full`, called after setting
/// `refreshing = true` synchronously), then drains any coalesced follow-up pass.
pub(super) fn refresh_claimed(state: &Showcase, mut kind: super::PendingRefresh) {
    let guard = RefreshGuard(state);
    crate::ton_reads::in_background(|| loop {
        match kind {
            super::PendingRefresh::Full => refresh_once(state),
            super::PendingRefresh::More => refresh_fresh_only(state),
            super::PendingRefresh::None => break,
        }
        state.notify_updated();
        let next = {
            let mut c = state.locked();
            let pending = std::mem::take(&mut c.pending_refresh);
            if pending == super::PendingRefresh::None {
                c.refreshing = false;
            }
            pending
        };
        if next == super::PendingRefresh::None {
            break;
        }
        kind = next;
    });
    std::mem::forget(guard);
}

pub(super) fn refresh_fresh_only(state: &Showcase) {
    let result = (|| -> Result<()> {
        let count = match state.locked().game_count {
            Some(count) => count,
            None => {
                let count = game_count(state)?;
                state.locked().game_count = Some(count);
                count
            }
        };
        let shown_fresh = {
            let mut c = state.locked();
            c.shown_fresh = c.shown_fresh.max(FRESH_PAGE);
            c.shown_fresh
        };
        let fresh = fresh_numbers(count, shown_fresh)
            .into_iter()
            .filter_map(|id| crate::ton_reads::game_key_by_id(id).ok());
        for key in fresh {
            let already_tried = state
                .locked()
                .cards
                .get(&key)
                .is_some_and(|card| card.read_at.is_some() || card.error.is_some());
            if !already_tried {
                let needs = read_card(state, key);
                get(state, needs);
            }
        }
        Ok(())
    })();
    if let Ok(mut c) = state.catalog.lock() {
        c.error = result
            .err()
            .map(|error| format!("каталог в TON: {error:#}"));
    }
    remember_metadata(state);
    super::cache::sweep(state);
}

/// Reads TON and asks for what the showcase shows; one refresh at a time,
/// off the command thread (tests call this synchronously). Its end is when
/// the cache is swept (`cache`).
#[cfg(test)]
pub(super) fn refresh(state: &Showcase) {
    let claimed = {
        let mut c = state.locked();
        if c.refreshing {
            c.pending_refresh.merge(super::PendingRefresh::Full);
            false
        } else {
            c.refreshing = true;
            c.pending_refresh = super::PendingRefresh::None;
            true
        }
    };
    if claimed {
        refresh_claimed(state, super::PendingRefresh::Full);
    }
}

fn refresh_once(state: &Showcase) {
    let catalog = &state.catalog;
    let result = (|| -> Result<()> {
        // The curators and their picks first: they are the showcase.
        read_curators(state);
        let picks: Vec<GameKey> = catalog
            .lock()
            .map(|c| {
                c.names()
                    .iter()
                    .flat_map(|(_, _, list)| list.picks.iter().map(|p| GameKey(p.game)))
                    .collect()
            })
            .unwrap_or_default();
        let mut seen = BTreeSet::new();
        for key in picks {
            if seen.insert(key) {
                let needs = read_card(state, key);
                get(state, needs);
            }
        }
        // «Доска кураторов»: the records standing on the Board are read as
        // curators without a subscription. A failed read of the Board keeps
        // the places read before and fails nothing else.
        if let Ok(board) = board(state) {
            #[cfg(not(test))]
            if crate::ton_reads::persist_board_nodes(&board.0, board.1) > 0 {
                state.delivery.apply_board_nodes();
            }
            let rate = rate(state);
            let places = {
                let mut c = state.locked();
                c.board = Some(board);
                c.rate = rate;
                c.board_places()
            };
            let keys: Vec<GameKey> = places.into_iter().map(|(key, _)| key).collect();
            read_board(state, &keys);
        }
        let count = game_count(state)?;
        let shown_fresh = {
            let mut c = state.locked();
            c.game_count = Some(count);
            c.shown_fresh = c.shown_fresh.max(FRESH_PAGE);
            c.shown_fresh
        };
        let fresh = fresh_numbers(count, shown_fresh)
            .into_iter()
            .filter_map(|id| crate::ton_reads::game_key_by_id(id).ok());
        for key in fresh {
            if seen.insert(key) {
                let needs = read_card(state, key);
                get(state, needs);
            }
        }
        Ok(())
    })();
    if let Ok(mut c) = catalog.lock() {
        c.error = result
            .err()
            .map(|error| format!("каталог в TON: {error:#}"));
    }
    remember_metadata(state);
    share_lists(state);
    super::cache::sweep(state);
}

/// Reads the record of each subscribed curator, and asks for the list it may
/// show: a new root only when the record names another one (`read_curator`).
pub(super) fn read_curators(state: &Showcase) {
    let curators = state.locked().saved.curators.clone();
    for key in curators {
        let needs = read_curator(state, key);
        get(state, needs);
    }
}

/// Gives delivery the shown lists of the subscriptions (policy §2): their
/// roots are announced while «Раздавать» is on, and they and their objects
/// stay in the cache.
pub(super) fn share_lists(state: &Showcase) {
    let (roots, objects) = state.locked().shared_lists();
    state.delivery.share_lists(roots, objects);
}
