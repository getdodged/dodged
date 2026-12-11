//! Change offers (protocol §5.5; docs/source-changes-design.md §3, §7): the
//! one place where an offer is signed by the device key, under the right
//! `PROPOSE` of the wallet's delegation. No money moves and no transaction is
//! sent.
//!
//! - «Предложить изменение» (`change_propose`): the working folder is packed
//!   and checked by `sources::propose`, its objects go to the role's store
//!   and the offer is signed;
//! - its renewal ([`run`]) is signed without a window every 7 days, and only
//!   for an offer of the journal `state/proposed.json` of this wallet;
//!   the content stays, only `signedAt` changes. An offer the
//!   current release took («принято») is not renewed: it stays as signed
//!   until it is 30 days old;
//! - «Отозвать» (`change_withdraw`) signs a revocation of any own offer of
//!   the list without a window; it is given away until it is 30 days old,
//!   like an offer. An offer of a folder that is no longer the working one
//!   is not renewed: it leaves in 30 days, unless withdrawn before;
//! - «Принять» (`change_accept`) of an offer of another wallet: `sources::review`
//!   merges it into the folder of the record. Nothing is signed.
//!
//! The journal keeps the signed bytes: what delivery gives the role to serve
//! by `changes/1`, and the objects each offer laid out: what a replaced,
//! withdrawn or forgotten offer leaves in the role's store is removed when
//! no other offer names it and delivery does not hold it. The sources layer
//! packs and seeds the tree; it sees neither the key nor the wallet.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dodged_package::Hash;
use dodged_sdk_proto::change::{Source, MAX_AGE_SECS, SLOTS};
use dodged_sdk_proto::ids::GameKey;
use dodged_wallet::WalletStore;
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::catalog::Showcase;
use crate::delivery::Delivery;
use crate::freshness::unix_now;
use crate::sources::folder::MergeReport;
use crate::sources::offers::{self, Line};
use crate::sources::review::{self};
use crate::ton_reads::{self};

/// What is signed for a change offer.
pub(crate) struct Offer {
    pub game: GameKey,
    pub slot: u8,
    /// The base release: its manifest hash.
    pub parent: [u8; 32],
    pub source: Source,
    pub changed: usize,
    pub added: usize,
    pub removed: usize,
}

/// An own offer is signed anew when it is this old (§7).
const RENEW_SECS: u64 = 7 * 86_400;
/// The pass runs this often, and once at the start (§7).
const PASS: Duration = Duration::from_secs(10 * 60);

/// What «Предложить изменение» published.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Proposed {
    /// The first 8 hex of the listing: the offer as lists name it.
    id: String,
    slot: u8,
    changed: usize,
    added: usize,
    removed: usize,
}

/// An own offer to a game, as the page shows it.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OwnOffer {
    id: String,
    slot: u8,
    signed_at: u64,
    /// «Отозвать» was pressed: the revocation is given away.
    withdrawn: bool,
    /// It is the offer of the working folder of the game.
    working: bool,
    /// «принято в релизе №N»: derived by the hashes as for the offers of
    /// others ([`offers::own_accepted_in`]), not kept.
    accepted_in: Option<u32>,
}

/// «Предложить изменение»: the offer of the working folder of `game_key`,
/// signed and published directly by the device key (no money moves).
#[tauri::command]
pub(crate) async fn change_propose(
    showcase: State<'_, Showcase>,
    delivery: State<'_, Delivery>,
    game_key: GameKey,
) -> Result<Option<Proposed>, String> {
    let (showcase, delivery) = (showcase.inner().clone(), delivery.inner().clone());
    crate::work::blocking(move || propose(&showcase, &delivery, game_key)).await
}

fn propose(
    showcase: &Showcase,
    delivery: &Delivery,
    game: GameKey,
) -> Result<Option<Proposed>, String> {
    let prepared = crate::sources::propose::prepare(showcase, delivery, game).map_err(text)?;
    let (store, state) = session()?;
    let folder = prepared.folder.display().to_string();
    let offer = Offer {
        game,
        slot: slot_for(&store, &state, game, &folder)?,
        parent: prepared.parent,
        source: prepared.source,
        changed: prepared.changed,
        added: prepared.added.len(),
        removed: prepared.removed,
    };
    let stage = || crate::sources::propose::stage(delivery, &prepared);
    let (_, freed) = propose_in(&store, &state, &offer, &folder, stage)?;
    give(delivery, &state, game);
    delivery.remove_objects(&freed);
    Ok(Some(Proposed {
        id: crate::sources::propose::id(&offer.source),
        slot: offer.slot,
        changed: offer.changed,
        added: offer.added,
        removed: offer.removed,
    }))
}

/// «Отозвать»: the own offer to `game_key` in `slot` (a line of
/// `change_status`) is revoked, whatever folder it was made from.
#[tauri::command]
pub(crate) async fn change_withdraw(
    delivery: State<'_, Delivery>,
    game_key: GameKey,
    slot: u8,
) -> Result<(), String> {
    let delivery = delivery.inner().clone();
    crate::work::blocking(move || {
        let (store, state) = session()?;
        let (_, freed) = withdraw_in(&store, &state, game_key, slot)?;
        give(&delivery, &state, game_key);
        delivery.remove_objects(&freed);
        Ok::<_, String>(())
    })
    .await
}

/// The own offers to `game_key` of this wallet, the newest first; none
/// without a wallet.
#[tauri::command]
pub(crate) async fn change_status(
    delivery: State<'_, Delivery>,
    game_key: GameKey,
) -> Result<Vec<OwnOffer>, String> {
    let delivery = delivery.inner().clone();
    crate::work::blocking(move || {
        let Ok((store, state)) = session() else {
            return Ok(Vec::new());
        };
        let wallet = account(&store)?;
        let folder = working(&state, game_key).ok();
        let accepted = offers::own_accepted_in(&delivery, game_key);
        Ok::<_, String>(own_offers(
            &state,
            &wallet,
            game_key,
            folder.as_deref(),
            &accepted,
        ))
    })
    .await
}

fn own_offers(
    state: &Path,
    wallet: &str,
    game: GameKey,
    folder: Option<&str>,
    accepted: &dyn Fn(&Hash, &Source) -> Option<u32>,
) -> Vec<OwnOffer> {
    let mut offers: Vec<_> = (read(state).into_iter())
        .filter(|own| own.is_of(wallet, game))
        .map(|own| OwnOffer {
            id: crate::sources::propose::id(&own.source),
            slot: own.slot,
            signed_at: own.signed_at,
            withdrawn: own.withdrawn,
            working: folder == Some(own.folder.as_str()),
            accepted_in: accepted(&own.parent, &own.source),
        })
        .collect();
    offers.sort_by_key(|offer| std::cmp::Reverse(offer.signed_at));
    offers
}

/// The working folder of `game` as the journal names it.
fn working(state: &Path, game: GameKey) -> Result<String, String> {
    let (folder, _) = crate::sources::folder::working(state, game).ok_or("Рабочей папки нет.")?;
    Ok(folder.display().to_string())
}

/// The pass, on a thread of its own: once at the start, then every 10
/// minutes (§7). Own offers of the working folder older than 7 days are
/// signed anew without a window, but not one the current release took
/// («принято», §2 rule 7: it stays as signed), offers and revocations 30
/// days old leave the journal and their objects the role's store. Then the offers of others to
/// the records of the journal of publications are looked for, and delivery
/// gives the role what is left with the offers of others it keeps.
pub(crate) fn run(delivery: Delivery) {
    loop {
        crate::ton_reads::in_background(|| {
            if let Ok(state) = dodged_core::Paths::state_dir() {
                let store = super::wallet_commands::wallet();
                let working = |game| working(&state, game).ok();
                // «Принято», as the page shows it ([`offers::own_accepted_in`]):
                // its chain of releases read once a game, only for an offer due.
                let mut by_game = BTreeMap::new();
                let taken = |game, parent: &[u8; 32], source: &Source| {
                    let rule = (by_game.entry(game))
                        .or_insert_with(|| offers::own_accepted_in(&delivery, game));
                    rule(parent, source).is_some()
                };
                let (mut games, freed) =
                    renew_in(store.as_deref(), &state, unix_now(), working, taken);
                delivery.remove_objects(&freed);
                offers::pass_journal(&delivery);
                games.extend(offers::games(&state));
                for game in games {
                    give(&delivery, &state, game);
                }
            }
        });
        std::thread::sleep(PASS);
    }
}

/// «Принять»: the offer of `line` to `game_key` merged into the folder of
/// the sources of the record directly without a native window.
#[tauri::command]
pub(crate) async fn change_accept(
    showcase: State<'_, Showcase>,
    delivery: State<'_, Delivery>,
    game_key: GameKey,
    line: Line,
) -> Result<Option<MergeReport>, String> {
    let (showcase, delivery) = (showcase.inner().clone(), delivery.inner().clone());
    crate::work::blocking(move || {
        let what = review::prepare_accept(&showcase, &delivery, game_key, line).map_err(text)?;
        review::accept(&showcase, &delivery, game_key, &what)
            .map(Some)
            .map_err(text)
    })
    .await
}

/// The offers of the journal to `game` that still act, the newest first:
/// what the role gives away.
fn given(state: &Path, game: GameKey, now: u64) -> Vec<Vec<u8>> {
    let mut journal: Vec<Own> = (read(state).into_iter())
        .filter(|own| own.game == game && !own.offer.is_empty() && fresh(own, now))
        .collect();
    journal.sort_by_key(|own| std::cmp::Reverse(own.signed_at));
    journal.into_iter().map(|own| own.offer).collect()
}

/// What the role gives away for `game`: the own offers, then the offers of
/// others whose objects it keeps (§7).
fn give(delivery: &Delivery, state: &Path, game: GameKey) {
    let now = unix_now();
    let mut offers = given(state, game, now);
    let network = ton_reads::family().network_id;
    offers.extend(offers::given(state, game, network, now));
    delivery.give_offers(game, offers);
}

fn fresh(own: &Own, now: u64) -> bool {
    own.signed_at + MAX_AGE_SECS > now
}

/// The slot of an offer from `folder`: the one it has (a new offer replaces
/// the old), else the first slot without an offer that acts.
fn slot_for(store: &WalletStore, state: &Path, game: GameKey, folder: &str) -> Result<u8, String> {
    let wallet = account(store)?;
    let journal: Vec<Own> = (read(state).into_iter())
        .filter(|own| own.is_of(&wallet, game))
        .collect();
    if let Some(own) = journal.iter().find(|own| own.folder == folder) {
        return Ok(own.slot);
    }
    let taken: BTreeSet<u8> = (journal.iter())
        .filter(|own| !own.withdrawn)
        .map(|own| own.slot)
        .collect();
    (0..SLOTS)
        .find(|slot| !taken.contains(slot))
        .ok_or_else(|| format!("У вас уже {SLOTS} предложений к этой игре: отзовите одно."))
}

/// The launcher's wallet and the state folder it signs with.
fn session() -> Result<(Arc<WalletStore>, PathBuf), String> {
    let store = super::wallet_commands::wallet().ok_or("Нет аккаунта на этом компьютере.")?;
    let state = dodged_core::Paths::state_dir().map_err(text)?;
    Ok((store, state))
}

/// Stages the objects into the role's store, signs the offer directly
/// without a native window, and keeps the offer in the journal. Answers the
/// signed bytes and the objects the replaced offer leaves.
fn propose_in(
    store: &WalletStore,
    state: &Path,
    offer: &Offer,
    folder: &str,
    stage: impl FnOnce() -> Result<BTreeSet<Hash>, String>,
) -> Result<(Vec<u8>, Vec<Hash>), String> {
    let objects = stage()?;
    let wallet = account(store)?;
    let signed_at = unix_now();
    let signed = sign(
        store,
        state,
        offer.game,
        offer.slot,
        Some((offer.parent, offer.source)),
    )?;
    let own = Own {
        wallet,
        game: offer.game,
        slot: offer.slot,
        parent: offer.parent,
        source: offer.source,
        folder: folder.to_owned(),
        offer: signed.clone(),
        signed_at,
        withdrawn: false,
        objects,
    };
    let _held = JOURNAL.lock().map_err(text)?;
    let (replaced, mut journal): (Vec<_>, Vec<_>) =
        (read(state).into_iter()).partition(|held| held.is(&own.wallet, own.game, own.slot));
    journal.push(own);
    write(state, &journal)?;
    Ok((signed, freed(&journal, replaced)))
}

/// The objects of the offers `gone` that no offer of `journal` names.
fn freed(journal: &[Own], gone: impl IntoIterator<Item = Own>) -> Vec<Hash> {
    let kept: BTreeSet<Hash> = journal.iter().flat_map(|own| own.objects.clone()).collect();
    let gone = gone.into_iter().flat_map(|own| own.objects);
    let freed: BTreeSet<Hash> = gone.filter(|hash| !kept.contains(hash)).collect();
    freed.into_iter().collect()
}

/// The renewal of the journal at `now`: what is 30 days old leaves it, the
/// offers of the wallet of `store` 7 days old are signed anew (a failed
/// signature keeps the old one) while their folder is the one `working`
/// names for their game and the current release did not take them
/// (`taken`, §2 rule 7: «принято» holds while the offer lives, a new
/// `signedAt` would make it a copy). Answers the games the journal named and
/// the objects the offers that left it leave.
fn renew_in(
    store: Option<&WalletStore>,
    state: &Path,
    now: u64,
    working: impl Fn(GameKey) -> Option<String>,
    mut taken: impl FnMut(GameKey, &[u8; 32], &Source) -> bool,
) -> (BTreeSet<GameKey>, Vec<Hash>) {
    let Ok(_held) = JOURNAL.lock() else {
        return Default::default();
    };
    let journal = read(state);
    let games = journal.iter().map(|own| own.game).collect();
    let (mut journal, old): (Vec<_>, Vec<_>) = journal.into_iter().partition(|own| fresh(own, now));
    let mut changed = !old.is_empty();
    let gone = freed(&journal, old);
    let wallet = store.and_then(|store| account(store).ok());
    for own in journal.iter_mut() {
        let due = !own.withdrawn && now.saturating_sub(own.signed_at) >= RENEW_SECS;
        let (Some(store), Some(wallet)) = (store, wallet.as_deref()) else {
            break;
        };
        let mine = due && own.wallet == wallet && working(own.game).as_ref() == Some(&own.folder);
        if mine && !taken(own.game, &own.parent, &own.source) {
            let renewed = sign(
                store,
                state,
                own.game,
                own.slot,
                Some((own.parent, own.source)),
            );
            match renewed {
                Ok(signed) => {
                    (own.offer, own.signed_at) = (signed, now);
                    changed = true;
                }
                Err(error) => eprintln!("offer not renewed: {error}"),
            }
        }
    }
    if changed {
        if let Err(error) = write(state, &journal) {
            eprintln!("offers journal not written: {error}");
        }
    }
    (games, gone)
}

/// The revocation of the own offer in `slot`, without a window: the journal
/// keeps it in place of the offer, to give it away. Answers it and the
/// objects the offer leaves.
fn withdraw_in(
    store: &WalletStore,
    state: &Path,
    game: GameKey,
    slot: u8,
) -> Result<(Vec<u8>, Vec<Hash>), String> {
    let wallet = account(store)?;
    let offered = |own: &Own| own.is(&wallet, game, slot) && !own.withdrawn;
    if !read(state).iter().any(offered) {
        return Err("Такого предложения нет.".into());
    }
    let signed_at = unix_now();
    let signed = sign(store, state, game, slot, None)?;
    let _held = JOURNAL.lock().map_err(text)?;
    let mut journal = read(state);
    let mut gone = Vec::new();
    for own in journal.iter_mut().filter(|own| offered(own)) {
        gone.push(own.clone());
        (own.offer, own.signed_at, own.withdrawn) = (signed.clone(), signed_at, true);
        own.objects.clear();
    }
    write(state, &journal)?;
    Ok((signed, freed(&journal, gone)))
}

/// The device key signs the offer (parent, source) or, without it, the
/// revocation of `slot`; the wallet checks the slot and the right.
fn sign(
    store: &WalletStore,
    state: &Path,
    game: GameKey,
    slot: u8,
    offer: Option<([u8; 32], Source)>,
) -> Result<Vec<u8>, String> {
    let (parent, source) = (offer.map(|o| o.0), offer.map(|o| o.1));
    store
        .sign_change(state, ton_reads::TESTNET, &game.0, slot, parent, source)
        .map_err(text)
}

/// The wallet that signs: its raw address in the network of the offers.
fn account(store: &WalletStore) -> Result<String, String> {
    let status = store.status_for_network(ton_reads::TESTNET).map_err(text)?;
    status
        .raw_address
        .ok_or_else(|| "Нет аккаунта на этом компьютере.".into())
}

/// One change of the journal at a time.
static JOURNAL: Mutex<()> = Mutex::new(());

const JOURNAL_FILE: &str = "proposed.json";

/// An offer that passed the window of `wallet`, or its revocation.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Own {
    wallet: String,
    game: GameKey,
    slot: u8,
    parent: [u8; 32],
    source: Source,
    /// The working folder it was made from.
    folder: String,
    /// The signed bytes given away; the revocation once withdrawn.
    offer: Vec<u8>,
    signed_at: u64,
    withdrawn: bool,
    /// What its layout put into the role's store; none once withdrawn.
    objects: BTreeSet<Hash>,
}

impl Own {
    fn is(&self, wallet: &str, game: GameKey, slot: u8) -> bool {
        self.is_of(wallet, game) && self.slot == slot
    }

    fn is_of(&self, wallet: &str, game: GameKey) -> bool {
        (self.wallet.as_str(), self.game) == (wallet, game)
    }
}

/// A line of `state/proposed.json`.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    wallet: String,
    game: String,
    slot: u8,
    parent: String,
    source: String,
    size: u64,
    #[serde(default)]
    folder: String,
    /// The signed bytes, hex.
    #[serde(default)]
    offer: String,
    #[serde(default)]
    signed_at: u64,
    #[serde(default)]
    withdrawn: bool,
    /// The objects of the offer, hex.
    #[serde(default)]
    objects: Vec<String>,
}

/// The journal; a damaged line is left out, so its offer is not renewed.
fn read(state: &Path) -> Vec<Own> {
    let bytes = std::fs::read(state.join(JOURNAL_FILE)).unwrap_or_default();
    let stored: Vec<Stored> = serde_json::from_slice(&bytes).unwrap_or_default();
    let hash = |hex: &str| <[u8; 32]>::try_from(hex::decode(hex).ok()?).ok();
    let own = |line: Stored| {
        Some(Own {
            game: GameKey::from_hex(&line.game)?,
            slot: line.slot,
            parent: hash(&line.parent)?,
            source: Source {
                blake3: hash(&line.source)?,
                size: line.size,
            },
            folder: line.folder,
            offer: hex::decode(&line.offer).ok()?,
            signed_at: line.signed_at,
            withdrawn: line.withdrawn,
            objects: line
                .objects
                .iter()
                .map(|o| hash(o))
                .collect::<Option<_>>()?,
            wallet: line.wallet,
        })
    };
    stored.into_iter().filter_map(own).collect()
}

fn write(state: &Path, journal: &[Own]) -> Result<(), String> {
    let stored: Vec<Stored> = journal
        .iter()
        .map(|own| Stored {
            wallet: own.wallet.clone(),
            game: own.game.to_hex(),
            slot: own.slot,
            parent: hex::encode(own.parent),
            source: hex::encode(own.source.blake3),
            size: own.source.size,
            folder: own.folder.clone(),
            offer: hex::encode(&own.offer),
            signed_at: own.signed_at,
            withdrawn: own.withdrawn,
            objects: own.objects.iter().map(hex::encode).collect(),
        })
        .collect();
    std::fs::create_dir_all(state).map_err(text)?;
    dodged_core::atomic_json(&state.join(JOURNAL_FILE), &stored).map_err(text)
}

fn text(error: impl std::fmt::Display) -> String {
    format!("{error:#}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::sign::TEST_ANSWER;
    use dodged_sdk_proto::change::{accept, Change};

    const GAME: GameKey = GameKey([4; 32]);
    const FOLDER: &str = "D:\\dev\\game";

    fn offer() -> Offer {
        Offer {
            game: GAME,
            slot: 2,
            parent: [8; 32],
            source: Source {
                blake3: [9; 32],
                size: 77,
            },
            changed: 7,
            added: 0,
            removed: 0,
        }
    }

    /// A new wallet of its own folder.
    fn wallet() -> (tempfile::TempDir, WalletStore) {
        let root = tempfile::tempdir().unwrap();
        let store = WalletStore::new(root.path()).unwrap();
        store
            .create_local(dodged_wallet::WalletVersion::V4R2)
            .unwrap();
        (root, store)
    }

    /// What a network peer accepts of `signed`.
    fn accepted(signed: &[u8]) -> Change {
        let network = ton_reads::family().network_id;
        accept(signed, &GAME.0, network, unix_now()).unwrap()
    }

    fn staged() -> Result<BTreeSet<Hash>, String> {
        Ok(BTreeSet::from([[1; 32]]))
    }

    /// A stage that lays out `objects`.
    fn laying(objects: &[u8]) -> impl FnOnce() -> Result<BTreeSet<Hash>, String> + '_ {
        || Ok(objects.iter().map(|n| [*n; 32]).collect())
    }

    fn hashes(objects: &[u8]) -> Vec<Hash> {
        objects.iter().map(|n| [*n; 32]).collect()
    }

    /// The working folder of every game is `FOLDER`.
    fn at_folder(_: GameKey) -> Option<String> {
        Some(FOLDER.to_owned())
    }

    /// The current release took no offer.
    fn untaken(_: GameKey, _: &[u8; 32], _: &Source) -> bool {
        false
    }

    fn no_window() {
        TEST_ANSWER.set(Some(Box::new(|_| panic!("a window"))));
    }

    #[test]
    fn a_failed_layout_signs_nothing() {
        let ((_root, store), state) = (wallet(), tempfile::tempdir().unwrap());
        no_window();
        let failed = propose_in(&store, state.path(), &offer(), FOLDER, || {
            Err("диск".to_owned())
        });
        assert_eq!(failed, Err("диск".to_owned()));
        assert!(read(state.path()).is_empty());
    }

    #[test]
    fn one_folder_keeps_its_slot_and_a_wallet_has_eight() {
        let ((_root, store), state) = (wallet(), tempfile::tempdir().unwrap());
        no_window();
        let mut first = offer();
        first.slot = slot_for(&store, state.path(), GAME, FOLDER).unwrap();
        assert_eq!(first.slot, 0);
        let (signed, _) = propose_in(&store, state.path(), &first, FOLDER, staged).unwrap();
        assert_eq!(accepted(&signed).slot, 0);
        // The same folder again: the same slot, the offer replaced.
        assert_eq!(slot_for(&store, state.path(), GAME, FOLDER), Ok(0));
        propose_in(&store, state.path(), &first, FOLDER, staged).unwrap();
        assert_eq!(read(state.path()).len(), 1);
        for n in 1..SLOTS {
            let folder = format!("D:\\other{n}");
            let mut next = offer();
            next.slot = slot_for(&store, state.path(), GAME, &folder).unwrap();
            assert_eq!(next.slot, n);
            propose_in(&store, state.path(), &next, &folder, staged).unwrap();
        }
        let ninth = slot_for(&store, state.path(), GAME, "D:\\ninth");
        assert!(ninth.unwrap_err().contains("отзовите одно"));
        // Another game has its own eight.
        assert_eq!(
            slot_for(&store, state.path(), GameKey([5; 32]), "D:\\ninth"),
            Ok(0)
        );
        // A revocation of an offer of another folder frees its slot.
        withdraw_in(&store, state.path(), GAME, 3).unwrap();
        assert_eq!(slot_for(&store, state.path(), GAME, "D:\\ninth"), Ok(3));
        let raw = account(&store).unwrap();
        let own = own_offers(state.path(), &raw, GAME, Some(FOLDER), &|_, _| None);
        assert_eq!(own.len(), SLOTS as usize);
        assert!(own.iter().any(|offer| offer.working && offer.slot == 0));
        assert!(own.iter().any(|offer| offer.withdrawn && offer.slot == 3));
        // Twice, or a slot without an offer: nothing to revoke.
        assert!(withdraw_in(&store, state.path(), GAME, 3).is_err());
        assert!(withdraw_in(&store, state.path(), GAME, SLOTS).is_err());
    }

    #[test]
    fn the_journal_is_renewed_given_away_and_forgotten() {
        let state = tempfile::tempdir().unwrap();
        let (_root, store) = wallet();
        no_window();
        let (signed, _) = propose_in(&store, state.path(), &offer(), FOLDER, staged).unwrap();
        let change = accepted(&signed);
        assert_eq!(
            (change.slot, change.parent, change.source),
            (2, Some([8; 32]), Some(offer().source))
        );
        let raw = account(&store).unwrap();
        assert_eq!(raw, format!("0:{}", hex::encode(change.wallet().unwrap())));
        let now = unix_now();
        assert_eq!(given(state.path(), GAME, now), [signed.clone()]);

        // Renewed without a window when 7 days old: the same offer.
        let renewed = renew_in(Some(&store), state.path(), now, at_folder, untaken);
        assert_eq!(renewed, (BTreeSet::from([GAME]), Vec::new()));
        assert_eq!(given(state.path(), GAME, now), [signed.clone()], "not due");
        let later = now + RENEW_SECS;
        renew_in(Some(&store), state.path(), later, at_folder, untaken);
        let renewed = &read(state.path())[0];
        assert_eq!(renewed.signed_at, later);
        assert_eq!(accepted(&renewed.offer).source, change.source);

        // Another wallet of this data folder renews nothing it did not see,
        // and has no offer to revoke.
        let (_other_root, other) = wallet();
        let before = read(state.path());
        renew_in(
            Some(&other),
            state.path(),
            later + RENEW_SECS,
            at_folder,
            untaken,
        );
        assert_eq!(read(state.path()), before);
        assert!(withdraw_in(&other, state.path(), GAME, 2).is_err());
        assert_eq!(read(state.path()), before);

        // A revocation carries no source and is given away in place of the
        // offer, not renewed, until it is 30 days old.
        let (revoked, freed) = withdraw_in(&store, state.path(), GAME, 2).unwrap();
        assert!(accepted(&revoked).is_revocation());
        assert_eq!(freed, hashes(&[1]));
        let now = unix_now();
        assert_eq!(given(state.path(), GAME, now), [revoked.clone()]);
        renew_in(
            Some(&store),
            state.path(),
            now + RENEW_SECS,
            at_folder,
            untaken,
        );
        assert_eq!(read(state.path())[0].offer, revoked);
        renew_in(None, state.path(), now + MAX_AGE_SECS, at_folder, untaken);
        assert!(read(state.path()).is_empty());
        assert!(given(state.path(), GAME, now).is_empty());
    }

    /// The pass neither withdraws nor renews an own offer the current
    /// release took (§2 rule 7): it stays as signed, so «принято» holds
    /// until it is 30 days old; the offer not taken is renewed.
    #[test]
    fn an_accepted_own_offer_is_kept_as_signed_by_the_pass() {
        let ((_root, store), state) = (wallet(), tempfile::tempdir().unwrap());
        no_window();
        let mut first = offer();
        first.slot = 0;
        propose_in(&store, state.path(), &first, FOLDER, laying(&[1])).unwrap();
        let mut second = offer();
        second.slot = 1;
        second.source.blake3 = [7; 32];
        propose_in(&store, state.path(), &second, FOLDER, laying(&[2])).unwrap();
        let before = read(state.path());
        let taken =
            |game: GameKey, _: &[u8; 32], source: &Source| game == GAME && source.blake3 == [9; 32];
        let later = unix_now() + RENEW_SECS;
        let (games, freed) = renew_in(Some(&store), state.path(), later, at_folder, taken);
        assert_eq!((games, freed), (BTreeSet::from([GAME]), Vec::new()));
        let journal = read(state.path());
        let line = |journal: &[Own], slot| journal.iter().find(|own| own.slot == slot).cloned();
        assert_eq!(line(&journal, 0), line(&before, 0), "taken: kept as signed");
        let renewed = line(&journal, 1).unwrap();
        assert!(!renewed.withdrawn && renewed.signed_at == later);
        assert!(journal.iter().all(|own| !own.withdrawn));
        assert_eq!(given(state.path(), GAME, later).len(), 2);
        // «принято в релизе №5»: derived by the hashes as for the offers
        // of others; the journal keeps no number.
        let stored = std::fs::read_to_string(state.path().join(JOURNAL_FILE)).unwrap();
        assert!(!stored.contains("acceptedIn"), "{stored}");
        let raw = account(&store).unwrap();
        let derived = |_: &Hash, source: &Source| (source.blake3 == [9; 32]).then_some(5);
        let shown = own_offers(state.path(), &raw, GAME, None, &derived);
        let accepted_in = |slot| shown.iter().find(|o| o.slot == slot).unwrap().accepted_in;
        assert_eq!((accepted_in(0), accepted_in(1)), (Some(5), None));
        // It leaves when 30 days old, as any offer.
        let signed_at = line(&before, 0).unwrap().signed_at;
        let (_, freed) = renew_in(
            None,
            state.path(),
            signed_at + MAX_AGE_SECS,
            at_folder,
            taken,
        );
        assert_eq!(freed, hashes(&[1]));
    }

    /// An offer of a folder that is no longer the working one is not
    /// renewed, can be withdrawn, and its objects leave once no other offer
    /// names them.
    #[test]
    fn an_offer_of_a_former_folder_is_withdrawn_and_its_objects_leave() {
        let ((_root, store), state) = (wallet(), tempfile::tempdir().unwrap());
        no_window();
        let (old, new) = ("D:\\old", FOLDER);
        let mut first = offer();
        first.slot = slot_for(&store, state.path(), GAME, old).unwrap();
        propose_in(&store, state.path(), &first, old, laying(&[1, 2])).unwrap();
        // Replaced from the same folder: what the new one does not name leaves.
        let (_, freed) = propose_in(&store, state.path(), &first, old, laying(&[2, 3])).unwrap();
        assert_eq!(freed, hashes(&[1]));
        let mut second = offer();
        second.slot = slot_for(&store, state.path(), GAME, new).unwrap();
        assert_ne!(second.slot, first.slot);
        propose_in(&store, state.path(), &second, new, laying(&[3, 4])).unwrap();

        // The working folder is now `new`: the old offer is not renewed.
        let later = unix_now() + RENEW_SECS;
        renew_in(Some(&store), state.path(), later, at_folder, untaken);
        let journal = read(state.path());
        let signed_at = |slot| {
            journal
                .iter()
                .find(|own| own.slot == slot)
                .unwrap()
                .signed_at
        };
        assert!(signed_at(first.slot) < later);
        assert_eq!(signed_at(second.slot), later);

        // «Отозвать» of its line: what the working offer names stays.
        let raw = account(&store).unwrap();
        let lines = own_offers(state.path(), &raw, GAME, Some(new), &|_, _| None);
        let former = lines.iter().find(|line| !line.working).unwrap();
        let (_, freed) = withdraw_in(&store, state.path(), GAME, former.slot).unwrap();
        assert_eq!(freed, hashes(&[2]));

        // Forgotten after 30 days: the rest leaves.
        let (_, freed) = renew_in(None, state.path(), later + MAX_AGE_SECS, at_folder, untaken);
        assert_eq!(freed, hashes(&[3, 4]));
        assert!(read(state.path()).is_empty());
    }
}
