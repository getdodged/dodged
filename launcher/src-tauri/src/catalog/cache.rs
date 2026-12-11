//! Self-cleaning of the showcase cache (policy §7), one rule: the objects the
//! showcase downloaded stay in the role's cache up to [`CAP`]; over it the
//! least recently used go first, until the total is under it. Never removed:
//! what the showcase shows now ([`Catalog::needed`]), what delivery holds
//! (a game's object, a running download, a shared list), what `main` holds
//! from above ([`Showcase::hold`]: the bases of working folders). When these alone
//! exceed the cap, nothing more goes.
//!
//! The journal `state/showcase-cache.json` keeps the size of each such object
//! and when the showcase used it last. It knows only what the showcase itself
//! downloaded, and the objects of sources the page of a game fetched
//! ([`Showcase::cache_used`], entered after their files were read or
//! written): an object that lay in the cache already (a game's, the
//! publisher's, the updater's) is never entered, so never removed here. A
//! damaged journal is kept as `.bad` and starts empty: what the cache holds
//! by then is no longer tracked and stays.
//!
//! The journal is written at once when the showcase downloaded an object, so
//! that no object is in the cache untracked after the launcher closes. Times
//! of use are written when a refresh ends, after the sweep, and otherwise at
//! most once in [`WRITE_EVERY`]; a crash loses the last times of use.
//!
//! The sweep waits for the showcase to settle: while objects are still
//! awaited nothing is removed, since what arrives may show a card whose cover
//! is not asked for yet.

use super::{Catalog, Showcase};
use dodged_package::Hash;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The objects the showcase downloaded take at most this much.
const CAP: u64 = 256 * 1024 * 1024;

/// Between refreshes the times of use are written at most this often.
const WRITE_EVERY: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Entry {
    size: u64,
    /// Unix seconds of the last use.
    used: u64,
}

#[derive(Default)]
pub(super) struct Journal {
    path: Option<PathBuf>,
    objects: BTreeMap<Hash, Entry>,
    unsaved: bool,
    saved_at: Option<Instant>,
}

impl Journal {
    pub(super) fn open(path: PathBuf) -> Self {
        let saved: BTreeMap<String, Entry> = dodged_core::load_json(&path).unwrap_or_default();
        let objects = saved.into_iter().filter_map(|(hash, entry)| {
            let hash = hex::decode(hash).ok()?.try_into().ok()?;
            Some((hash, entry))
        });
        Self {
            objects: objects.collect(),
            path: Some(path),
            unsaved: false,
            saved_at: Some(Instant::now()),
        }
    }

    /// The showcase downloaded `hash`: from now on it is tracked, and the
    /// journal says so at once.
    pub(super) fn fetched(&mut self, hash: Hash, size: u64, now: u64) {
        self.objects.insert(hash, Entry { size, used: now });
        self.unsaved = true;
        self.save(true);
    }

    /// `hash` left the cache: it is tracked no more.
    pub(super) fn forget(&mut self, hash: &Hash) {
        if self.objects.remove(hash).is_some() {
            self.unsaved = true;
            self.save(true);
        }
    }

    /// The showcase read `hash` from the cache.
    pub(super) fn used(&mut self, hash: &Hash, now: u64) {
        if let Some(entry) = self.objects.get_mut(hash).filter(|e| e.used != now) {
            entry.used = now;
            self.unsaved = true;
        }
        self.save(false);
    }

    /// Writes what changed: `now`, or when the last write is old enough.
    pub(super) fn save(&mut self, now: bool) {
        let due = now || self.saved_at.is_none_or(|at| at.elapsed() >= WRITE_EVERY);
        let (true, true, Some(path)) = (self.unsaved, due, &self.path) else {
            return;
        };
        let objects = self.objects.iter();
        let saved: BTreeMap<String, &Entry> = objects.map(|(h, e)| (hex::encode(h), e)).collect();
        match dodged_core::atomic_json(path, &saved) {
            Ok(()) => self.unsaved = false,
            Err(error) => eprintln!("showcase cache journal: {error:#}"),
        }
        self.saved_at = Some(Instant::now());
    }
}

/// What leaves the cache: nothing while `objects` take at most `cap`; over
/// it the least recently used that are not in `keep`, until the rest fits.
fn evict(objects: &BTreeMap<Hash, Entry>, keep: &BTreeSet<Hash>, cap: u64) -> Vec<Hash> {
    let mut total: u128 = objects.values().map(|e| u128::from(e.size)).sum();
    let mut oldest: Vec<_> = objects.iter().filter(|(h, _)| !keep.contains(*h)).collect();
    // A stable sort: objects used at the same second go in the order of hashes.
    oldest.sort_by_key(|(_, entry)| entry.used);
    let mut removed = Vec::new();
    for (hash, entry) in oldest {
        if total <= u128::from(cap) {
            break;
        }
        total -= u128::from(entry.size);
        removed.push(*hash);
    }
    removed
}

impl Catalog {
    /// What the showcase shows now or is about to: the downloads it waits
    /// for; of each subscribed curator the root it showed last (a restart
    /// reads it), the root of its record, its shown root with the `list.json`
    /// and the covers of the picks; of each card its page and its cover.
    pub(super) fn needed(&self) -> BTreeSet<Hash> {
        let mut needed: BTreeSet<Hash> = self.fetches.values().map(|f| f.hash).collect();
        let keys = self.subscribed();
        for key in &keys {
            needed.extend(self.saved.shown(key));
            let Some(curator) = self.curators.get(key) else {
                continue;
            };
            let current = curator.read.as_ref().and_then(|read| read.current());
            needed.extend(current.map(|(root, _)| root));
            if let Some((root, manifest)) = &curator.pending {
                needed.insert(*root);
                needed.extend(manifest.list().map(|l| l.list.blake3));
            }
            needed.extend(curator.record.root);
            let manifest = curator.record.manifest.as_ref();
            needed.extend(manifest.and_then(|m| m.list()).map(|l| l.list.blake3));
            if let Some((root, list)) = &curator.list {
                needed.insert(*root);
                let covers = list.picks.iter().filter_map(|pick| pick.cover);
                needed.extend(covers.map(|cover| cover.blake3));
            }
        }
        for (&key, curator) in &self.curators {
            if !keys.contains(&key) {
                needed.extend(curator.record.root);
                if let Some(manifest) = curator.record.manifest.as_ref() {
                    needed.extend(manifest.list().map(|l| l.list.blake3));
                }
                if let Some((root, list)) = &curator.list {
                    needed.insert(*root);
                    let covers = list
                        .picks
                        .iter()
                        .take(super::BOARD_COVERS)
                        .filter_map(|pick| pick.cover);
                    needed.extend(covers.map(|cover| cover.blake3));
                }
            }
        }
        for (&key, card) in &self.cards {
            needed.extend(card.root);
            if let Some(page) = card.manifest.as_ref().map(|m| &m.page) {
                needed.extend(page.cover.map(|cover| cover.blake3));
                needed.extend(page.header.map(|header| header.blake3));
                if self.opened_pages.contains(&key) {
                    needed.extend(page.hero.map(|hero| hero.blake3));
                    needed.extend(
                        page.screenshots
                            .iter()
                            .take(super::PAGE_SCREENSHOTS)
                            .map(|shot| shot.blake3),
                    );
                }
            }
            // The game of a pick (policy §6) is read once per release.
            let game = card.manifest.as_ref().and_then(|m| m.game());
            needed.extend(game.and_then(|g| g.original_assets).map(|o| o.blake3));
        }
        needed
    }

    /// The shown lists of the subscriptions, as delivery shares them: their
    /// roots, and of each its `list.json`, its objects (the covers of its
    /// cards) and the pictures of its page.
    pub(super) fn shared_lists(&self) -> (BTreeSet<Hash>, BTreeSet<Hash>) {
        let (mut roots, mut objects) = (BTreeSet::new(), BTreeSet::new());
        for key in self.subscribed() {
            let Some(curator) = self.curators.get(&key) else {
                continue;
            };
            let shown = curator.list.as_ref().map(|(root, _)| *root);
            let (Some(root), Some(manifest)) = (shown, &curator.record.manifest) else {
                continue;
            };
            roots.insert(root);
            objects.extend(manifest.page.images().map(|image| image.blake3));
            if let Some(list) = manifest.list() {
                objects.insert(list.list.blake3);
                objects.extend(list.objects.iter().map(|object| object.blake3));
            }
        }
        (roots, objects)
    }
}

impl Showcase {
    /// The page of a game read object `hash` of `size` bytes of its sources:
    /// `fetched` — it came now and from now on is tracked like the
    /// showcase's own; otherwise only its use counts, when it is tracked.
    pub(crate) fn cache_used(&self, hash: Hash, size: u64, fetched: bool) {
        let now = crate::freshness::unix_now();
        let mut catalog = self.locked();
        match fetched {
            true => catalog.cache.fetched(hash, size, now),
            false => catalog.cache.used(&hash, now),
        }
    }

    /// `main`: the sweep also keeps what `keep` names when it sweeps (the
    /// bases of the working folders of sources).
    pub fn hold(&self, keep: impl Fn() -> BTreeSet<Hash> + Send + Sync + 'static) {
        self.locked().held = Some(std::sync::Arc::new(keep));
    }
}

/// After a refresh: asks delivery to remove what [`evict`] chose and writes
/// the journal. An object delivery refused or could not ask the role for
/// stays in the journal for the next sweep. Nothing is chosen while the
/// showcase still awaits objects: the next refresh sweeps.
pub(super) fn sweep(state: &Showcase) {
    let above = state.locked().held.clone();
    let above = above.map(|keep| keep()).unwrap_or_default();
    let held = state.delivery.held_objects();
    let chosen = match (held, state.catalog.lock()) {
        (Some(mut keep), Ok(catalog)) if catalog.fetches.is_empty() => {
            keep.extend(above);
            keep.extend(catalog.needed());
            evict(&catalog.cache.objects, &keep, CAP)
        }
        _ => Vec::new(),
    };
    let removed = state.delivery.remove_objects(&chosen);
    if let Ok(mut catalog) = state.catalog.lock() {
        for hash in removed {
            if catalog.cache.objects.remove(&hash).is_some() {
                catalog.cache.unsaved = true;
            }
        }
        catalog.cache.save(true);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    /// A tracked object of `mib` MiB used last at `used`, as if an earlier
    /// session had downloaded it.
    pub(in super::super) fn track(catalog: &mut Catalog, hash: Hash, mib: u64, used: u64) {
        let size = mib * MIB;
        catalog.cache.objects.insert(hash, Entry { size, used });
    }

    pub(in super::super) fn tracked(catalog: &Catalog) -> Vec<Hash> {
        catalog.cache.objects.keys().copied().collect()
    }

    /// When the showcase last used tracked object `hash`.
    pub(in super::super) fn used_at(catalog: &Catalog, hash: &Hash) -> Option<u64> {
        catalog.cache.objects.get(hash).map(|entry| entry.used)
    }

    fn objects(entries: &[(u8, u64, u64)]) -> BTreeMap<Hash, Entry> {
        let entry = |&(n, size, used)| ([n; 32], Entry { size, used });
        entries.iter().map(entry).collect()
    }

    fn keep(hashes: &[u8]) -> BTreeSet<Hash> {
        hashes.iter().map(|n| [*n; 32]).collect()
    }

    /// The one rule: nothing under the cap; over it the oldest first until
    /// the rest fits; what is kept stays even when it is the oldest.
    #[test]
    fn the_least_recently_used_go_first_until_the_rest_fits() {
        let all = objects(&[(1, 40, 30), (2, 40, 10), (3, 40, 20), (4, 40, 40)]);
        // At the cap and under it: nothing.
        assert!(evict(&all, &keep(&[]), 160).is_empty());
        assert!(evict(&all, &keep(&[]), 1000).is_empty());
        // One byte over: the oldest alone is enough.
        assert_eq!(evict(&all, &keep(&[]), 159), vec![[2; 32]]);
        // Further over: the next oldest, in the order of use.
        assert_eq!(evict(&all, &keep(&[]), 50), vec![[2; 32], [3; 32], [1; 32]]);
        // The oldest is kept: the next ones go instead.
        assert_eq!(evict(&all, &keep(&[2]), 159), vec![[3; 32]]);
        assert_eq!(evict(&all, &keep(&[2, 3]), 100), vec![[1; 32], [4; 32]]);
        // What is kept alone exceeds the cap: nothing goes, nothing fails.
        assert!(evict(&all, &keep(&[1, 2, 3, 4]), 10).is_empty());
        // ... and with it over the cap everything else goes, no more.
        assert_eq!(evict(&all, &keep(&[1, 2, 3]), 10), vec![[4; 32]]);
        // Used at the same second: in the order of hashes, every time.
        let ties = objects(&[(9, 40, 5), (7, 40, 5), (8, 40, 5)]);
        assert_eq!(evict(&ties, &keep(&[]), 50), vec![[7; 32], [8; 32]]);
        // An empty journal, also with a cap of nothing.
        assert!(evict(&BTreeMap::new(), &keep(&[1]), 0).is_empty());
        // Sizes that do not fit a u64 together do not overflow.
        let huge = objects(&[(1, u64::MAX, 1), (2, u64::MAX, 2)]);
        assert_eq!(evict(&huge, &keep(&[]), 1), vec![[1; 32], [2; 32]]);
    }

    /// Sizes and times of use survive a restart; a use of an object the
    /// showcase did not download enters nothing.
    #[test]
    fn the_journal_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("showcase-cache.json");
        let mut journal = Journal::open(path.clone());
        journal.fetched([1; 32], 100, 10);
        journal.fetched([2; 32], 200, 10);
        journal.used(&[1; 32], 50);
        journal.used(&[3; 32], 60);
        journal.save(true);
        let journal = Journal::open(path);
        assert_eq!(journal.objects, objects(&[(1, 100, 50), (2, 200, 10)]));
    }

    /// A damaged journal is kept as `.bad`; the showcase starts from an
    /// empty one and writes over it.
    #[test]
    fn a_damaged_journal_is_kept_and_starts_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("showcase-cache.json");
        std::fs::write(&path, b"{\"11\": {\"size\": ").unwrap();
        let mut journal = Journal::open(path.clone());
        assert!(journal.objects.is_empty());
        let bad = dir.path().join("showcase-cache.json.bad");
        assert_eq!(std::fs::read(bad).unwrap(), b"{\"11\": {\"size\": ");
        journal.fetched([1; 32], 100, 10);
        journal.save(true);
        assert_eq!(Journal::open(path).objects, objects(&[(1, 100, 10)]));
    }

    /// An object the showcase downloaded is in the journal on disk at once:
    /// closing the launcher right after leaves nothing untracked.
    #[test]
    fn a_fetched_object_is_recorded_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("showcase-cache.json");
        let mut journal = Journal::open(path.clone());
        journal.fetched([1; 32], 100, 10);
        assert_eq!(
            Journal::open(path.clone()).objects,
            objects(&[(1, 100, 10)])
        );
        journal.used(&[1; 32], 50);
        journal.fetched([2; 32], 200, 60);
        let saved = Journal::open(path).objects;
        assert_eq!(saved, objects(&[(1, 100, 50), (2, 200, 60)]));
    }

    /// Uses do not write the journal one by one: a write when a refresh ends
    /// (`save(true)`) and one more only when the last is [`WRITE_EVERY`] old.
    #[test]
    fn journal_writes_are_batched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("showcase-cache.json");
        let mut journal = Journal::open(path.clone());
        // A write is counted by the file it leaves.
        let mut writes = 0;
        let mut count = || {
            writes += usize::from(std::fs::remove_file(&path).is_ok());
            writes
        };
        for n in 0..100u8 {
            journal.objects.insert([n; 32], Entry { size: 1, used: 1 });
            journal.used(&[n; 32], 2 + u64::from(n));
        }
        assert_eq!(count(), 0, "100 uses, no write yet");
        journal.save(true);
        assert_eq!(count(), 1, "the end of a refresh");
        journal.save(true);
        assert_eq!(count(), 1, "nothing changed since");
        // The last write is old enough: the next change is written, and the
        // ones after it wait again.
        journal.saved_at = None;
        journal.used(&[1; 32], 500);
        assert_eq!(count(), 2);
        for n in 0..100u8 {
            journal.used(&[n; 32], 600);
        }
        assert_eq!(count(), 2);
        journal.save(true);
        assert_eq!(count(), 3);
    }
}
