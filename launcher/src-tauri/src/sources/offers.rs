//! The offers of others to a record (docs/source-changes-design.md §2, §7,
//! §9а): found by the background pass of the author and by anyone who opened
//! the list, kept in `state/offers.json`, laid out on the shelves
//! «Участники», «Оплатившие» and «Прочие».
//!
//! - Only offers come without a click, at most 1 KiB each; a listing and its
//!   packs come when a person opens the offer (`review`).
//! - An offer is checked from the cheap to the dear: a hidden wallet and an
//!   offer not newer than the one held are dropped before the signatures.
//! - A wallet becomes a member only by the author's hand: «Принять» or «В
//!   участники». «Принято» — every path the offer changed is so in the
//!   current release — is only shown, it makes nobody a member.
//! - The marks are the user's own and leave this computer never.

use super::history::listing_changes;
use super::history_view::HISTORY_DEPTH;
use super::store::{unrecorded, Store};
use crate::delivery::Delivery;
use crate::releases::Named;
use crate::ton_reads::{self, Freshness};
use anyhow::{Context, Result};
use dodged_package::{Content, Hash, ObjectRef};
use dodged_sdk_proto::change::{self, Change, Source, Unverified};
use dodged_sdk_proto::ids::GameKey;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// Offers kept for one record (§7).
pub const MAX_HELD: usize = 256;
/// Rows of one shelf (§9а.3).
pub const MAX_ROWS: usize = 64;
/// Rows of «Прочие» from one network /24 or /48 (§9а.3).
pub const PER_NET: usize = 4;
/// Wallets whose license one pass reads at most (§9а.4).
pub const CHECKS: usize = 16;
/// Nodes one pass asks at most (§9а.8): the known ones first.
pub const MAX_NODES: usize = 64;
/// Networks and nodes remembered of one offer.
const MAX_SOURCES: usize = 8;
const FILE: &str = "offers.json";

/// An offer as a node gave it: the bytes, the node and its network — the
/// prefix /24 or /48 of its address, `relay` for a node reached by relay.
#[derive(Clone, Debug)]
pub struct Found {
    pub offer: Vec<u8>,
    pub node: [u8; 32],
    pub net: String,
}

/// Asks the network for the offers to a game: `known` nodes first, then the
/// topic `changesRoot` in the DHT, [`MAX_NODES`] nodes in all.
pub type Ask<'a> = dyn Fn(GameKey, &[[u8; 32]]) -> Vec<Found> + 'a;

/// [`Ask`] by the role (`Delivery::find_offers`, `FindOffers` of
/// `dodged-ipc`). A role that did not answer finds nothing: the shelves keep
/// what was found before.
pub fn ask_role(delivery: &Delivery) -> impl Fn(GameKey, &[[u8; 32]]) -> Vec<Found> + '_ {
    move |game, known| match delivery.find_offers(game, known) {
        Ok(found) => (found.into_iter())
            .map(|found| Found {
                offer: found.offer,
                node: found.node,
                net: found.net,
            })
            .collect(),
        Err(error) => {
            eprintln!("offers not asked: {error}");
            Vec::new()
        }
    }
}

/// A personal mark of a line of the list (§9а.11).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Mark {
    /// «Скрыть»: this offer.
    Hide,
    /// «Скрыть участника»: every offer of the wallet, now and later.
    HideWallet,
    /// «В участники».
    Member,
    /// Out of «Участники».
    Unmember,
}

/// The book of one record.
#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
struct Record {
    /// One offer (or revocation) per wallet and slot.
    found: Vec<Held>,
    /// Wallets, hex of the hash part.
    members: BTreeSet<String>,
    hidden_wallets: BTreeSet<String>,
    /// Hidden offers: [`hidden_key`] of the wallet and the id.
    hidden: BTreeSet<String>,
    /// A license was proven: for ever.
    paid: BTreeSet<String>,
    /// No license at the read: until the wallet signs another offer.
    unpaid: BTreeMap<String, u64>,
    /// Nodes that gave offers of members and of paid wallets, hex.
    nodes: Vec<String>,
    /// Revocations seen in verified delegations, of wallets the book keeps:
    /// wallet hex → device key hex → the highest `seq` that revoked it.
    revoked: BTreeMap<String, BTreeMap<String, u32>>,
}

impl Record {
    /// Whether `change` is signed by a device key a delegation of its wallet
    /// with a higher `seq` revoked (identity §2.4).
    fn superseded(&self, change: &Change) -> bool {
        let delegation = &change.delegation;
        let wallet = change.wallet().map(hex::encode).unwrap_or_default();
        let device = hex::encode(delegation.device_key);
        let by = self.revoked.get(&wallet).and_then(|keys| keys.get(&device));
        by.is_some_and(|&seq| seq > delegation.seq)
    }

    /// «В участники»: `wallet` hex, out of the hidden ones.
    fn member(&mut self, wallet: String) {
        self.hidden_wallets.remove(&wallet);
        self.members.insert(wallet);
    }

    /// The revocations of the delegation of a verified `change` stay: seen
    /// once, they act always.
    fn saw(&mut self, change: &Change) {
        let delegation = &change.delegation;
        if delegation.revoked.is_empty() {
            return;
        }
        let wallet = change.wallet().map(hex::encode).unwrap_or_default();
        let keys = self.revoked.entry(wallet).or_default();
        for key in &delegation.revoked {
            let seq = keys.entry(hex::encode(key)).or_default();
            *seq = (*seq).max(delegation.seq);
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
struct Held {
    /// The signed bytes, hex.
    offer: String,
    nets: Vec<String>,
    nodes: Vec<String>,
    /// What opening it put into the role's store, hex.
    objects: Vec<String>,
}

/// An offer of the book with what it says.
struct Entry {
    at: usize,
    change: Change,
    wallet: [u8; 32],
}

impl Entry {
    fn id(&self) -> Option<String> {
        self.change.source.as_ref().map(super::propose::id)
    }

    fn hidden_key(&self) -> Option<String> {
        Some(format!("{}/{}", hex::encode(self.wallet), self.id()?))
    }
}

/// A line of the list as the window names it back: the wallet and the slot
/// hold one offer, `id` (the full key, [`super::propose::id`]) says which.
/// An id alone is not enough: another wallet may sign the same listing.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    /// Raw: `0:` and 64 hex, as in [`Row`].
    pub wallet: String,
    pub slot: u8,
    pub id: String,
}

impl Line {
    fn is(&self, entry: &Entry) -> bool {
        self.wallet == raw(&entry.wallet)
            && self.slot == entry.change.slot
            && entry.id().as_deref() == Some(self.id.as_str())
    }
}

fn raw(wallet: &[u8; 32]) -> String {
    format!("0:{}", hex::encode(wallet))
}

/// The wallet of a [`raw`] text, as the window names it back.
pub fn wallet_of(raw: &str) -> Option<[u8; 32]> {
    hex::decode(raw.strip_prefix("0:")?).ok()?.try_into().ok()
}

type Book = BTreeMap<String, Record>;

/// One writer of the book at a time; never held over a read of the network.
static BOOK: Mutex<()> = Mutex::new(());

fn read_book(state: &Path) -> Book {
    let bytes = std::fs::read(state.join(FILE)).unwrap_or_default();
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// `work` on the book of `game`, written back.
fn update<T>(state: &Path, game: GameKey, work: impl FnOnce(&mut Record) -> T) -> Result<T> {
    let _held = BOOK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut book = read_book(state);
    let out = work(book.entry(game.to_hex()).or_default());
    std::fs::create_dir_all(state)?;
    dodged_core::atomic_json(&state.join(FILE), &book)?;
    Ok(out)
}

fn record(state: &Path, game: GameKey) -> Record {
    let _held = BOOK.lock().unwrap_or_else(PoisonError::into_inner);
    read_book(state).remove(&game.to_hex()).unwrap_or_default()
}

/// The offers of the book that still act at `now`, cheaply re-read.
fn entries(record: &Record, game: GameKey, network: i32, now: u64) -> Vec<Entry> {
    let one = |(at, held): (usize, &Held)| {
        let bytes = hex::decode(&held.offer).ok()?;
        let change = change::parse(&bytes, &game.0, network, now).ok()?;
        let change = change.change().clone();
        if record.superseded(&change) {
            return None;
        }
        let wallet = change.wallet()?;
        Some(Entry { at, change, wallet })
    };
    record.found.iter().enumerate().filter_map(one).collect()
}

fn hashes(hex_list: &[String]) -> Vec<Hash> {
    let one = |text: &String| hex::decode(text).ok()?.try_into().ok();
    hex_list.iter().filter_map(one).collect()
}

fn add(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) && list.len() < MAX_SOURCES {
        list.push(item);
    }
}

/// Takes `found` into `record`, the cheap checks first: a hidden wallet, an
/// offer by a revoked device key and an offer not newer than the one held
/// for its wallet and slot are dropped before `verify`; the same bytes only
/// add where they came from. What is 30 days old or by a device key revoked
/// since leaves, and past [`MAX_HELD`] the last by [`keep_first`]. Answers
/// the objects of the offers that left.
fn take(
    record: &mut Record,
    game: GameKey,
    network: i32,
    now: u64,
    found: Vec<Found>,
    verify: &dyn Fn(Unverified) -> Option<Change>,
) -> Vec<Hash> {
    let mut gone = Vec::new();
    let mut held: BTreeMap<([u8; 32], u8), Entry> = (entries(record, game, network, now))
        .into_iter()
        .map(|entry| ((entry.wallet, entry.change.slot), entry))
        .collect();
    for item in found {
        let Ok(unverified) = change::parse(&item.offer, &game.0, network, now) else {
            continue;
        };
        let Some(wallet) = unverified.change().wallet() else {
            continue;
        };
        if record.hidden_wallets.contains(&hex::encode(wallet))
            || record.superseded(unverified.change())
        {
            continue;
        }
        let offer = hex::encode(&item.offer);
        let key = (wallet, unverified.change().slot);
        if let Some(entry) = held.get(&key) {
            let same = record.found[entry.at].offer == offer;
            if same || !change::newer(unverified.change(), &entry.change, now) {
                if same {
                    let kept = &mut record.found[entry.at];
                    add(&mut kept.nets, item.net);
                    add(&mut kept.nodes, hex::encode(item.node));
                }
                continue;
            }
        }
        let Some(change) = verify(unverified) else {
            continue;
        };
        record.saw(&change);
        let mut new = Held {
            offer,
            ..Held::default()
        };
        add(&mut new.nets, item.net);
        add(&mut new.nodes, hex::encode(item.node));
        let at = match held.get(&key) {
            Some(entry) => {
                let old = std::mem::replace(&mut record.found[entry.at], new);
                gone.extend(hashes(&old.objects));
                entry.at
            }
            None => {
                record.found.push(new);
                record.found.len() - 1
            }
        };
        held.insert(key, Entry { at, change, wallet });
    }
    // What no longer acts, then the oldest of the strangers past the limit.
    let kept: Vec<Entry> = (held.into_values())
        .filter(|entry| !record.superseded(&entry.change))
        .collect();
    let mut kept = keep_first(record, kept, now);
    kept.truncate(MAX_HELD);
    let kept_at: BTreeSet<usize> = kept.iter().map(|entry| entry.at).collect();
    // Revocations only of wallets the book keeps: strangers cannot grow it.
    let held: BTreeSet<String> = kept.iter().map(|entry| hex::encode(entry.wallet)).collect();
    let (members, paid) = (&record.members, &record.paid);
    let keeps = |wallet: &String| {
        held.contains(wallet) || members.contains(wallet) || paid.contains(wallet)
    };
    record.revoked.retain(|wallet, _| keeps(wallet));
    // A refused license is remembered only for offers the book keeps.
    record.unpaid.retain(|wallet, _| held.contains(wallet));
    let all = std::mem::take(&mut record.found);
    for (at, held) in all.into_iter().enumerate() {
        match kept_at.contains(&at) {
            true => record.found.push(held),
            false => gone.extend(hashes(&held.objects)),
        }
    }
    gone
}

/// The order in which offers are kept and given away: of members and paid
/// wallets first, then of the other wallets one of each network in turn
/// ([`nets_of`], as [`due`] reads licenses), each by [`change::rank`] — an
/// offer from the future stands behind every present one until its time
/// comes. One network of fresh offers cannot push out the offer of a
/// wallet whose license is not read yet.
fn keep_first(record: &Record, mut entries: Vec<Entry>, now: u64) -> Vec<Entry> {
    entries.sort_by_cached_key(|entry| std::cmp::Reverse(change::rank(&entry.change, now)));
    let nets = nets_of(record, &entries);
    let mut turns: BTreeMap<String, usize> = BTreeMap::new();
    let mut keyed: Vec<((bool, usize, usize), Entry)> = Vec::with_capacity(entries.len());
    for (place, (entry, net)) in entries.into_iter().zip(nets).enumerate() {
        let wallet = hex::encode(entry.wallet);
        let known = record.members.contains(&wallet) || record.paid.contains(&wallet);
        let turn = match known {
            true => 0,
            false => {
                let turn = turns.entry(net).or_default();
                *turn += 1;
                *turn
            }
        };
        keyed.push(((!known, turn, place), entry));
    }
    keyed.sort_by_key(|(key, _)| *key);
    keyed.into_iter().map(|(_, entry)| entry).collect()
}

/// The network of each wallet of `rows`: the least populated of the networks
/// that gave its offer (§9а.3).
fn nets_of(record: &Record, rows: &[Entry]) -> Vec<String> {
    let mut population: BTreeMap<&str, usize> = BTreeMap::new();
    for entry in rows {
        for net in &record.found[entry.at].nets {
            *population.entry(net).or_default() += 1;
        }
    }
    let least = |entry: &Entry| {
        let nets = record.found[entry.at].nets.iter();
        let net = nets.min_by_key(|net| (population[net.as_str()], net.as_str()));
        net.cloned().unwrap_or_default()
    };
    rows.iter().map(least).collect()
}

/// The newest offer of each wallet, the newest wallet first.
fn per_wallet(entries: Vec<Entry>) -> Vec<Entry> {
    let mut latest: BTreeMap<[u8; 32], Entry> = BTreeMap::new();
    for entry in entries {
        let newer = latest
            .get(&entry.wallet)
            .is_none_or(|held| entry.change.signed_at > held.change.signed_at);
        if newer {
            latest.insert(entry.wallet, entry);
        }
    }
    newest_first(latest.into_values().collect())
}

fn newest_first(mut entries: Vec<Entry>) -> Vec<Entry> {
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.change.signed_at));
    entries
}

/// The three shelves of a record: offers that act, not revocations, not
/// hidden. «Оплатившие» is none for a free record (§9а.2).
struct Shelved {
    members: Vec<Entry>,
    paid: Option<Vec<Entry>>,
    others: Vec<Entry>,
}

fn shelve(record: &Record, game: GameKey, network: i32, now: u64, free: bool) -> Shelved {
    let shown = entries(record, game, network, now)
        .into_iter()
        .filter(|entry| {
            let hidden = (entry.hidden_key()).is_none_or(|key| record.hidden.contains(&key));
            !hidden && !record.hidden_wallets.contains(&hex::encode(entry.wallet))
        });
    let (members, rest): (Vec<Entry>, Vec<Entry>) =
        shown.partition(|entry| record.members.contains(&hex::encode(entry.wallet)));
    let rest = per_wallet(rest);
    let (paid, rest): (Vec<Entry>, Vec<Entry>) = match free {
        true => (Vec::new(), rest),
        false => rest
            .into_iter()
            .partition(|entry| record.paid.contains(&hex::encode(entry.wallet))),
    };
    let mut members = newest_first(members);
    members.truncate(MAX_ROWS);
    let paid = (!free).then(|| paid.into_iter().take(MAX_ROWS).collect());
    Shelved {
        members,
        paid,
        others: others(record, rest),
    }
}

/// «Прочие»: at most [`PER_NET`] rows of one network and [`MAX_ROWS`] in
/// all; past them the newest row of the most populated network leaves.
fn others(record: &Record, rows: Vec<Entry>) -> Vec<Entry> {
    let nets = nets_of(record, &rows);
    let mut groups: BTreeMap<String, Vec<Entry>> = BTreeMap::new();
    for (entry, net) in rows.into_iter().zip(nets) {
        groups.entry(net).or_default().push(entry);
    }
    // Each group is newest first: the newest is the first to leave.
    for group in groups.values_mut() {
        group.drain(..group.len().saturating_sub(PER_NET));
    }
    let count =
        |groups: &BTreeMap<String, Vec<Entry>>| groups.values().map(Vec::len).sum::<usize>();
    while count(&groups) > MAX_ROWS {
        let fullest = groups.values_mut().max_by_key(|group| group.len());
        fullest.expect("rows").remove(0);
    }
    newest_first(groups.into_values().flatten().collect())
}

/// The wallets whose license this pass reads: of «Прочие» not read yet for
/// their current offer, one of each network in turn, [`CHECKS`] at most.
fn due(record: &Record, game: GameKey, network: i32, now: u64) -> Vec<([u8; 32], u64)> {
    let unread = per_wallet(entries(record, game, network, now))
        .into_iter()
        .filter(|entry| !entry.change.is_revocation())
        .filter(|entry| {
            let wallet = hex::encode(entry.wallet);
            let read_for = record.unpaid.get(&wallet);
            !record.members.contains(&wallet)
                && !record.paid.contains(&wallet)
                && !record.hidden_wallets.contains(&wallet)
                && read_for != Some(&entry.change.signed_at)
        })
        .collect::<Vec<_>>();
    let nets = nets_of(record, &unread);
    let mut queues: BTreeMap<String, Vec<&Entry>> = BTreeMap::new();
    for (entry, net) in unread.iter().zip(nets) {
        queues.entry(net).or_default().push(entry);
    }
    let mut out = Vec::new();
    let mut round = 0;
    while out.len() < CHECKS {
        let turn: Vec<&Entry> = (queues.values())
            .filter_map(|queue| queue.get(round).copied())
            .collect();
        if turn.is_empty() {
            break;
        }
        let room = CHECKS - out.len();
        out.extend(
            (turn.into_iter().take(room)).map(|entry| (entry.wallet, entry.change.signed_at)),
        );
        round += 1;
    }
    out
}

/// One pass for record `game` at `now`: the offers `ask` finds are taken
/// into the book, then the licenses of at most [`CHECKS`] new wallets are
/// read by `paid` (none for a free record) with the book unlocked. Answers
/// the objects of the offers that left the book.
#[allow(clippy::too_many_arguments)]
pub fn pass(
    state: &Path,
    game: GameKey,
    network: i32,
    now: u64,
    free: bool,
    ask: &Ask,
    paid: &dyn Fn(&[u8; 32]) -> Option<bool>,
    verify: &dyn Fn(Unverified) -> Option<Change>,
) -> Result<Vec<Hash>> {
    let known: Vec<[u8; 32]> = (record(state, game).nodes.iter())
        .filter_map(|node| hex::decode(node).ok()?.try_into().ok())
        .take(MAX_NODES)
        .collect();
    let found = ask(game, &known);
    let (gone, due) = update(state, game, |record| {
        let gone = take(record, game, network, now, found, verify);
        let due = match free {
            true => Vec::new(),
            false => due(record, game, network, now),
        };
        (gone, due)
    })?;
    let read: Vec<_> = (due.into_iter())
        .map(|(wallet, signed_at)| (wallet, signed_at, paid(&wallet)))
        .collect();
    update(state, game, |record| {
        for (wallet, signed_at, answer) in read {
            let wallet = hex::encode(wallet);
            match answer {
                Some(true) => {
                    record.unpaid.remove(&wallet);
                    record.paid.insert(wallet);
                }
                Some(false) => drop(record.unpaid.insert(wallet, signed_at)),
                None => {}
            }
        }
        let mut nodes = Vec::new();
        for entry in entries(record, game, network, now) {
            let wallet = hex::encode(entry.wallet);
            if record.members.contains(&wallet) || record.paid.contains(&wallet) {
                for node in &record.found[entry.at].nodes {
                    if !nodes.contains(node) && nodes.len() < MAX_NODES {
                        nodes.push(node.clone());
                    }
                }
            }
        }
        record.nodes = nodes;
    })?;
    Ok(gone)
}

/// Every check of an offer that passed the cheap ones.
pub fn verified(unverified: Unverified) -> Option<Change> {
    unverified.verify().ok()
}

/// The license `Receipt(game, wallet, 0)` by a proven read; none — not read.
fn paid_in_ton(game: GameKey) -> impl Fn(&[u8; 32]) -> Option<bool> {
    move |wallet| {
        let state = dodged_core::Paths::state_dir().ok()?;
        let owner = tonlib_core::TonAddress::new(0, tonlib_core::TonHash::from(*wallet));
        let zero = num_bigint::BigUint::ZERO;
        ton_reads::receipt_paid(&state, game, &owner, &zero, || Some(false)).ok()
    }
}

/// The author of a record: the wallets of its publisher and of its payout
/// address (workchain 0). A thank-you never goes to them: the record pays
/// them already.
pub fn authors(read: &crate::releases::Read) -> Vec<[u8; 32]> {
    let keys = &read.record.keys;
    [&keys.publisher, &keys.seller_payout]
        .into_iter()
        .filter(|address| address.workchain == 0)
        .filter_map(|address| address.hash_part.as_slice().try_into().ok())
        .collect()
}

/// What a record is now: its current release, whether it is free and its
/// [`authors`]; none without a proven read.
fn record_now(game: GameKey) -> Option<(Option<Hash>, bool, Vec<[u8; 32]>)> {
    let read = ton_reads::configured(game, Freshness::Display).ok()?;
    let free = *read.record.effective_price(read.at) == num_bigint::BigUint::ZERO;
    Some((read.current().map(|(root, _)| root), free, authors(&read)))
}

/// The current release of record `game` by a proven read.
pub fn current(game: GameKey) -> Option<Hash> {
    record_now(game)?.0
}

/// [`pass`] of `game` as this launcher makes it; answers the objects to
/// remove.
pub fn pass_now(delivery: &Delivery, game: GameKey) -> Result<Vec<Hash>> {
    let free = record_now(game).is_some_and(|(_, free, _)| free);
    pass_now_with_free(delivery, game, free)
}

fn pass_now_with_free(delivery: &Delivery, game: GameKey, free: bool) -> Result<Vec<Hash>> {
    let state = dodged_core::Paths::state_dir()?;
    let network = ton_reads::family().network_id;
    let paid = paid_in_ton(game);
    let now = crate::freshness::unix_now();
    let ask = ask_role(delivery);
    pass(&state, game, network, now, free, &ask, &paid, &verified)
}

/// The background pass of the author (§7): every record of the journal of
/// publications whose current release has sources.
pub fn pass_journal(delivery: &Delivery) {
    crate::ton_reads::in_background(|| {
        let Ok(objects) = dodged_net::managed_pack_root() else {
            return;
        };
        let extra = delivery.pack_stores();
        for game in delivery.journal_records().into_keys() {
            if crate::ton_reads::is_offline() {
                break;
            }
            let Some((Some(current), free, _)) = record_now(game) else {
                continue;
            };
            if on_disk_in(&objects, &extra, |store| super::history::tip(store, &current)).is_none()
            {
                continue;
            }
            match pass_now_with_free(delivery, game, free) {
                Ok(gone) => drop(delivery.remove_objects(&gone)),
                Err(error) => eprintln!("offers not found: {error:#}"),
            }
        }
    });
}

/// `work` over the store of this disk only: nothing is fetched.
pub(super) fn on_disk<T>(objects: &Path, work: impl FnOnce(&Store) -> Result<T>) -> Option<T> {
    on_disk_in(objects, &[], work)
}

fn on_disk_in<T>(
    objects: &Path,
    extra: &[PathBuf],
    work: impl FnOnce(&Store) -> Result<T>,
) -> Option<T> {
    let fetch = |_: Hash, _: dodged_ipc::ObjectSize, _: Hash, _: std::time::Duration| {
        Err::<(), String>("не на диске".to_owned())
    };
    work(&Store {
        objects,
        extra,
        fetch: &fetch,
        used: &unrecorded,
        limit: None,
    })
    .ok()
}

fn configured_extra_stores() -> Vec<PathBuf> {
    dodged_core::Paths::discover()
        .map(|paths| paths.object_dirs())
        .unwrap_or_default()
}

/// «Принято» (§2, rule 7): the offer `offer` changed something against
/// `parent`, and every path it changed is in `current` as in the offer.
pub fn accepted(parent: &Content, offer: &Content, current: &Content) -> bool {
    let changes = listing_changes(Some(parent), offer);
    if changes.old.is_empty() && changes.new.is_empty() {
        return false;
    }
    let by_path = |of: &Content| -> BTreeMap<String, (u64, Hash)> {
        let files = of.files.iter();
        files
            .map(|f| (f.path.clone(), (f.size, f.blake3)))
            .collect()
    };
    let (theirs, now) = (by_path(offer), by_path(current));
    let new = changes.new.iter().map(|&i| &offer.files[i].path);
    let old = changes.old.iter().map(|&i| &parent.files[i].path);
    new.chain(old).all(|path| theirs.get(path) == now.get(path))
}

/// The listing of offer `source`, when it is on the disk.
fn listing_on_disk(objects: &Path, source: &Source) -> Option<Content> {
    let object = ObjectRef {
        blake3: source.blake3,
        size: source.size,
    };
    dodged_package::source_tree(&dodged_net::tree::read_object(objects, &object).ok()?).ok()
}

/// The releases from `current` down its parents by the roots on this disk
/// (no packs), each as (number, `activationAt`, root) by `known`: up to the
/// first one `known` does not name, at most [`HISTORY_DEPTH`] below.
pub fn release_chain(current: &Hash, known: &Named) -> Vec<(u32, u32, Hash)> {
    let extra = configured_extra_stores();
    let parents = dodged_net::managed_pack_root().ok().and_then(|objects| {
        on_disk_in(&objects, &extra, |store| {
            let parent = |at: &Hash| super::folder::parent(store, at);
            Ok(super::history::chain(parent, current, HISTORY_DEPTH))
        })
    });
    std::iter::once(*current)
        .chain(parents.unwrap_or_default())
        .map_while(|release| {
            let &(n, at) = known.get(&hex::encode(release))?;
            Some((n, at, release))
        })
        .collect()
}

/// [`accepted_in`] known by (base, listing, signed at, current release).
#[allow(clippy::type_complexity)]
static ACCEPTED_IN: Mutex<BTreeMap<(Hash, Hash, u64, Hash), Option<u32>>> =
    Mutex::new(BTreeMap::new());
/// Answers [`ACCEPTED_IN`] keeps before it starts again.
const ACCEPTED_KEPT: usize = 4096;

/// «Принято в релизе №N»: the number of the release the offer (`parent`,
/// `source`) came in with — of `chain` ([`release_chain`]), from the current
/// release back, the oldest of the unbroken run of releases [`accepted`]
/// holds for; none when the current one does not. The last run counts: an
/// offer taken, undone and taken again came in with the later release. An
/// offer taken with edits is not «принято» by the hashes, as before. A
/// release of the run active before the offer was signed (`signed_at`) means
/// a copy of what was there already: none.
pub fn accepted_in(
    parent: &Hash,
    source: &Source,
    signed_at: u64,
    chain: &[(u32, u32, Hash)],
) -> Option<u32> {
    let current = chain.first()?.2;
    let key = (*parent, source.blake3, signed_at, current);
    let kept = || ACCEPTED_IN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(&known) = kept().get(&key) {
        return known;
    }
    let objects = dodged_net::managed_pack_root().ok()?;
    let extra = configured_extra_stores();
    // Load `parent` and `offer` listings once before walking the release chain.
    let parent_tip = on_disk_in(&objects, &extra, |store| super::history::tip(store, parent))?;
    let offer = listing_on_disk(&objects, source)
        .or_else(|| extra.iter().find_map(|dir| listing_on_disk(dir, source)))?;
    let takes = |release: &Hash| {
        let release_tip =
            on_disk_in(&objects, &extra, |store| super::history::tip(store, release))?;
        Some(accepted(&parent_tip.source, &offer, &release_tip.source))
    };
    let (n, sure) = oldest_run(chain, signed_at, takes);
    if sure {
        let mut kept = kept();
        if kept.len() >= ACCEPTED_KEPT {
            kept.clear();
        }
        kept.insert(key, n);
    }
    n
}

/// The number of the oldest release of the run from the start of `chain`
/// that `takes`, none when one of the run was active before `signed_at`;
/// with whether the run ended on a release it does not take (else on one
/// whose files are not on this disk, or at the end of `chain`: a later call
/// may know more).
fn oldest_run(
    chain: &[(u32, u32, Hash)],
    signed_at: u64,
    takes: impl Fn(&Hash) -> Option<bool>,
) -> (Option<u32>, bool) {
    let mut oldest = None;
    for (n, at, release) in chain {
        match takes(release) {
            Some(true) if u64::from(*at) < signed_at => return (None, true),
            Some(true) => oldest = Some(*n),
            Some(false) => return (oldest, true),
            None => return (oldest, false),
        }
    }
    (oldest, false)
}

/// [`accepted_in`] of a change against the chain of release `current`.
pub fn accepted_by(current: Option<Hash>, known: &Named) -> impl Fn(&Change) -> Option<u32> {
    let chain = current.map(|current| release_chain(&current, known));
    let chain = chain.unwrap_or_default();
    move |change| accepted_in(&change.parent?, &change.source?, change.signed_at, &chain)
}

/// [`accepted_in`] of an own offer (base, listing) of `game`: the same
/// rule, without the check of a copy — an own change is no copy, and a
/// withdrawn one is dated by its revocation.
pub fn own_accepted_in(
    delivery: &Delivery,
    game: GameKey,
) -> impl Fn(&Hash, &Source) -> Option<u32> {
    let known = super::history_view::named(delivery, game);
    let chain = current(game).map(|current| release_chain(&current, &known));
    let chain = chain.unwrap_or_default();
    move |parent, source| accepted_in(parent, source, 0, &chain)
}

/// A line of a shelf.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    /// The key of the offer, 64 hex ([`super::propose::id`]).
    pub id: String,
    /// The participant, raw: `0:` and 64 hex.
    pub wallet: String,
    /// The same wallet as people copy it (non-bounceable).
    pub wallet_shown: String,
    pub slot: u8,
    /// The base release, hex.
    pub parent: String,
    /// It is made on the current release of the record.
    pub current: bool,
    pub signed_at: u64,
    /// «Принято»: the number of the release it came in with
    /// ([`accepted_in`]); none — not accepted.
    pub accepted_in: Option<u32>,
    /// The wallet is an author of the record ([`authors`]).
    pub author: bool,
}

/// A member of the book without a row in «Участники» or «Оплатившие» now.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    /// Raw: `0:` and 64 hex, as in [`Row`].
    pub wallet: String,
    pub wallet_shown: String,
    pub author: bool,
}

/// «Предложения» of a record.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shelves {
    pub members: Vec<Row>,
    /// None for a free record.
    pub paid: Option<Vec<Row>>,
    pub others: Vec<Row>,
    pub known_members: Vec<Member>,
}

/// `wallet` as people copy it (non-bounceable).
fn shown(wallet: &[u8; 32]) -> String {
    let address = tonlib_core::TonAddress::new(0, tonlib_core::TonHash::from(*wallet));
    crate::ton_reads::address_shown(&address, false)
}

/// The shelves of `game` as the book holds them, each row against release
/// `current` by `accepted_in` ([`accepted_by`]); the wallets of `authors`
/// ([`authors`]) are marked.
#[allow(clippy::too_many_arguments)]
pub fn shelves(
    state: &Path,
    game: GameKey,
    network: i32,
    now: u64,
    free: bool,
    current: Option<&Hash>,
    authors: &[[u8; 32]],
    accepted_in: &dyn Fn(&Change) -> Option<u32>,
) -> Shelves {
    let record = record(state, game);
    let shelved = shelve(&record, game, network, now, free);
    let rows = |entries: Vec<Entry>| -> Vec<Row> {
        let row = |entry: Entry| {
            let (source, parent) = (entry.change.source?, entry.change.parent?);
            let accepted_in = accepted_in(&entry.change);
            Some(Row {
                id: super::propose::id(&source),
                wallet: raw(&entry.wallet),
                wallet_shown: shown(&entry.wallet),
                slot: entry.change.slot,
                parent: hex::encode(parent),
                current: current == Some(&parent),
                signed_at: entry.change.signed_at,
                accepted_in,
                author: authors.contains(&entry.wallet),
            })
        };
        entries.into_iter().filter_map(row).collect()
    };
    let (members, paid) = (rows(shelved.members), shelved.paid.map(rows));
    let on_shelf: BTreeSet<&str> = (members.iter().chain(paid.iter().flatten()))
        .map(|row| row.wallet.as_str())
        .collect();
    let known_members = (record.members.iter())
        .filter(|wallet| !record.hidden_wallets.contains(*wallet))
        .filter_map(|wallet| <[u8; 32]>::try_from(hex::decode(wallet).ok()?).ok())
        .filter(|wallet| !on_shelf.contains(raw(wallet).as_str()))
        .map(|wallet| Member {
            wallet: raw(&wallet),
            wallet_shown: shown(&wallet),
            author: authors.contains(&wallet),
        })
        .collect();
    Shelves {
        members,
        paid,
        others: rows(shelved.others),
        known_members,
    }
}

/// `wallet` is a participant of record `game` in the book: a member, or the
/// wallet of an offer the shelves show; a hidden wallet is not.
pub fn known(state: &Path, game: GameKey, network: i32, now: u64, wallet: &[u8; 32]) -> bool {
    let record = record(state, game);
    let wallet_hex = hex::encode(wallet);
    if record.hidden_wallets.contains(&wallet_hex) {
        return false;
    }
    if record.members.contains(&wallet_hex) {
        return true;
    }
    // Not free: «Оплатившие» stays its own shelf, out of the limits of «Прочие».
    let shelved = shelve(&record, game, network, now, false);
    let shown = (shelved.members.iter())
        .chain(shelved.paid.iter().flatten())
        .chain(&shelved.others);
    shown
        .filter(|entry| entry.change.source.is_some())
        .any(|entry| entry.wallet == *wallet)
}

const NO_OFFER: &str = "такого предложения нет или оно истекло";

/// The offer of `line` in the book of `game` that acts at `now`.
pub fn find(state: &Path, game: GameKey, network: i32, now: u64, line: &Line) -> Result<Change> {
    let record = record(state, game);
    let mut entries = entries(&record, game, network, now).into_iter();
    let entry = entries.find(|entry| line.is(entry)).context(NO_OFFER)?;
    Ok(entry.change)
}

/// `mark` on the offer of `line` of `game`; answers the objects of the
/// offers it took out of the book.
pub fn mark(
    state: &Path,
    game: GameKey,
    network: i32,
    now: u64,
    line: &Line,
    mark: Mark,
) -> Result<Vec<Hash>> {
    update(state, game, |record| {
        let entries = entries(record, game, network, now);
        let entry = (entries.iter())
            .find(|entry| line.is(entry))
            .context(NO_OFFER)?;
        let wallet = hex::encode(entry.wallet);
        let mut gone = Vec::new();
        match mark {
            Mark::Hide => {
                record.hidden.extend(entry.hidden_key());
                gone.extend(hashes(&record.found[entry.at].objects));
                record.found[entry.at].objects.clear();
            }
            Mark::HideWallet => {
                record.members.remove(&wallet);
                let of_wallet: BTreeSet<usize> = (entries.iter())
                    .filter(|other| other.wallet == entry.wallet)
                    .map(|other| other.at)
                    .collect();
                let all = std::mem::take(&mut record.found);
                for (at, held) in all.into_iter().enumerate() {
                    match of_wallet.contains(&at) {
                        true => gone.extend(hashes(&held.objects)),
                        false => record.found.push(held),
                    }
                }
                record.hidden_wallets.insert(wallet);
            }
            Mark::Member => record.member(wallet),
            Mark::Unmember => drop(record.members.remove(&wallet)),
        }
        Ok(gone)
    })?
}

/// «В участники» by the wallet itself: «Принять» marks the wallet whose
/// offer it merged, held in the book still or not.
pub fn member(state: &Path, game: GameKey, wallet: &[u8; 32]) -> Result<()> {
    update(state, game, |record| record.member(hex::encode(wallet)))
}

/// What opening the offer of `line` put into the role's store: it leaves
/// with the offer.
pub fn opened(
    state: &Path,
    game: GameKey,
    network: i32,
    now: u64,
    line: &Line,
    objects: &BTreeSet<Hash>,
) {
    let noted = update(state, game, |record| {
        let entries = entries(record, game, network, now);
        if let Some(entry) = entries.iter().find(|entry| line.is(entry)) {
            let held = &mut record.found[entry.at];
            for object in objects {
                let object = hex::encode(object);
                if !held.objects.contains(&object) {
                    held.objects.push(object);
                }
            }
        }
    });
    if let Err(error) = noted {
        eprintln!("offer objects not noted: {error:#}");
    }
}

/// The objects of the accepted offer of `line`, which leave the role's
/// store now.
pub fn taken(state: &Path, game: GameKey, network: i32, now: u64, line: &Line) -> Vec<Hash> {
    let taken = update(state, game, |record| {
        let entries = entries(record, game, network, now);
        let entry = entries.iter().find(|entry| line.is(entry));
        entry
            .map(|entry| hashes(&std::mem::take(&mut record.found[entry.at].objects)))
            .unwrap_or_default()
    });
    taken.unwrap_or_default()
}

/// The offers of others the role gives away for `game` beside the own ones
/// (§7): those whose objects opening put into its store, in the order of
/// [`keep_first`].
pub fn given(state: &Path, game: GameKey, network: i32, now: u64) -> Vec<Vec<u8>> {
    let record = record(state, game);
    let kept: Vec<Entry> = (entries(&record, game, network, now).into_iter())
        .filter(|entry| !record.found[entry.at].objects.is_empty())
        .collect();
    let kept = keep_first(&record, kept, now);
    (kept.iter())
        .filter_map(|entry| hex::decode(&record.found[entry.at].offer).ok())
        .take(dodged_sdk_proto::change::MAX_OFFERS)
        .collect()
}

/// The records the book has offers of.
pub fn games(state: &Path) -> Vec<GameKey> {
    let _held = BOOK.lock().unwrap_or_else(PoisonError::into_inner);
    let book = read_book(state);
    (book.keys())
        .filter_map(|key| GameKey::from_hex(key))
        .collect()
}

/// The shelves of `game` as the book on this disk holds them now, against
/// the current release of a proven read; `known` numbers the releases
/// ([`super::history_view::named`]).
pub fn book(game: GameKey, known: &Named) -> Result<Shelves> {
    let state = dodged_core::Paths::state_dir()?;
    let network = ton_reads::family().network_id;
    let (current, free, authors) = record_now(game).unwrap_or((None, false, Vec::new()));
    let accepted_in = accepted_by(current, known);
    let now = crate::freshness::unix_now();
    Ok(shelves(
        &state,
        game,
        network,
        now,
        free,
        current.as_ref(),
        &authors,
        &accepted_in,
    ))
}

/// «Предложения»: the shelves of `game_key` as the book holds them; with
/// `search` the offers are looked for first (the window shows the book at
/// once and asks again with `search`).
#[tauri::command]
pub async fn change_offers(
    delivery: tauri::State<'_, Delivery>,
    game_key: GameKey,
    search: bool,
) -> Result<Shelves, String> {
    let delivery = delivery.inner().clone();
    crate::work::blocking(move || {
        if search {
            let gone = pass_now(&delivery, game_key)?;
            delivery.remove_objects(&gone);
        }
        book(game_key, &super::history_view::named(&delivery, game_key))
    })
    .await
}

/// «Скрыть», «Скрыть участника», «В участники» and back, on the offer of
/// `line` of `game_key`.
#[tauri::command]
pub async fn change_mark(
    delivery: tauri::State<'_, Delivery>,
    game_key: GameKey,
    line: Line,
    mark: Mark,
) -> Result<(), String> {
    let delivery = delivery.inner().clone();
    crate::work::blocking(move || {
        let state = dodged_core::Paths::state_dir()?;
        let network = ton_reads::family().network_id;
        let now = crate::freshness::unix_now();
        let gone = self::mark(&state, game_key, network, now, &line, mark)?;
        delivery.remove_objects(&gone);
        Ok::<_, anyhow::Error>(())
    })
    .await
}

#[cfg(test)]
mod tests;
