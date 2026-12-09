//! The history of sources as versions, and the diff of one version against
//! another — of the launcher's steps and of a game's releases alike.
//!
//! A version is named by its `manifestHash`; its parent is the version its
//! manifest names in `payload.parent`. The sources of a version are not
//! unpacked anywhere: they lie in the role's store as the sealed objects
//! its source listing names (packs and files outside packs), each under its
//! BLAKE3, shared between versions. A diff reads from there only the files
//! that differ and checks each against the listing. Nothing of the sources
//! is run, parsed as code or shown beyond the limits of `dodged_package::diff`.

use super::flags::{analyse, Flags, Watch};
use super::store::Store;
use anyhow::{bail, Context, Result};
use dodged_ipc::ObjectSize;
use dodged_net::tree::packed;
use dodged_package::diff::{diff_file, Tree, TreeDiff, MAX_TEXT_BYTES};
use dodged_package::{Content, Hash, Manifest, MAX_MANIFEST_BYTES};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, PoisonError};

/// The files of one diff that differ are read whole up to this many bytes
/// on both sides together; a bigger change is not taken apart.
pub const MAX_STEP_BYTES: u64 = 256 * 1024 * 1024;
/// Pairs of versions whose numbers are remembered.
pub const MAX_STATS: usize = 256;

/// A version as its root names it, with the listing of its sources.
pub struct Tip {
    pub manifest: Hash,
    pub parsed: Manifest,
    pub source: Content,
}

/// The numbers of one comparison.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    /// Files that differ.
    pub files: usize,
    pub added: u64,
    pub removed: u64,
    /// Flags of «Что проверить».
    pub flags: usize,
}

/// The diff of one version and its flags.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diff {
    pub manifest: String,
    pub parent: Option<String>,
    /// The version it is compared with: `manifestHash`, hex. None — with
    /// nothing: every file is shown as added.
    pub base: Option<String>,
    /// `parent`, `running`, `none`, or `base` — a working folder against its
    /// base.
    pub base_kind: &'static str,
    #[serde(flatten)]
    pub tree: TreeDiff,
    pub flags: Flags,
}

/// A diff made: the files that differ, kept to answer for one of them
/// without reading the store again.
pub struct Opened {
    pub old: Tree,
    pub new: Tree,
    pub answer: Diff,
}

/// The diff opened last and the numbers of the comparisons made.
#[derive(Default)]
pub struct Diffs {
    opened: Mutex<Option<((Option<Hash>, Hash), Opened)>>,
    stats: Mutex<BTreeMap<(Hash, Hash), Option<Stats>>>,
}

/// The parents of `from` by `parents`, nearest first, at most `max`; a
/// cycle stops the chain.
pub fn chain(parents: impl Fn(&Hash) -> Option<Hash>, from: &Hash, max: usize) -> Vec<Hash> {
    let mut out = Vec::new();
    let mut at = *from;
    while let Some(parent) = parents(&at) {
        if out.len() >= max || out.contains(&parent) || parent == *from {
            break;
        }
        out.push(parent);
        at = parent;
    }
    out
}

/// The version `manifest`: its root and the listing of its sources, both
/// checked.
pub fn tip(store: &Store, manifest: &Hash) -> Result<Tip> {
    let bounded = ObjectSize::Bounded(MAX_MANIFEST_BYTES);
    store.have(manifest, bounded, manifest)?;
    let bytes = store
        .sealed_bytes(manifest, MAX_MANIFEST_BYTES)
        .context("корень версии не прошёл проверку BLAKE3")?;
    let parsed = Manifest::decode_verified(manifest, &bytes)?;
    let source = parsed.source().context("нет payload.source")?;
    store.have(&source.blake3, ObjectSize::Exact(source.size), manifest)?;
    let source = parsed.decode_source(&store.read_object(&source)?)?;
    Ok(Tip {
        manifest: *manifest,
        parsed,
        source,
    })
}

/// The files of two listings that differ by (path, size, BLAKE3), from the
/// listings alone.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct ListingChanges {
    /// Indexes in the old listing of its files the new one lacks or has
    /// other.
    pub old: Vec<usize>,
    /// Indexes in the new listing of its files the old one lacks or has
    /// other.
    pub new: Vec<usize>,
    /// What a diff reads of them, each file up to the text limit.
    pub bytes: u64,
}

/// [`ListingChanges`] of `new` against `old`; against none every file is
/// new.
pub fn listing_changes(old: Option<&Content>, new: &Content) -> ListingChanges {
    let empty = Content::default();
    let old = old.unwrap_or(&empty);
    fn by_path(listing: &Content) -> BTreeMap<&str, (u64, Hash)> {
        let files = listing.files.iter();
        files
            .map(|f| (f.path.as_str(), (f.size, f.blake3)))
            .collect()
    }
    let (before, after) = (by_path(old), by_path(new));
    let mut changes = ListingChanges::default();
    let mut differing = |of: &Content, other: &BTreeMap<&str, (u64, Hash)>| {
        let mut indexes = Vec::new();
        for (index, file) in of.files.iter().enumerate() {
            if other.get(file.path.as_str()) != Some(&(file.size, file.blake3)) {
                indexes.push(index);
                changes.bytes += file.size.min(MAX_TEXT_BYTES);
            }
        }
        indexes
    };
    let old_files = differing(old, &after);
    let new_files = differing(new, &before);
    (changes.old, changes.new) = (old_files, new_files);
    changes
}

/// What a release did to a path against its parent.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Added,
    Changed,
    Removed,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Added => "added",
            Kind::Changed => "changed",
            Kind::Removed => "removed",
        }
    }
}

/// The paths of `new` that differ from `old` by (size, BLAKE3), sorted, from
/// the listings alone; against none every path is added. A move is a path
/// removed and another added.
pub fn paths_changed(old: Option<&Content>, new: &Content) -> Vec<(String, Kind)> {
    let changes = listing_changes(old, new);
    let mut out: BTreeMap<String, Kind> = BTreeMap::new();
    for &at in &changes.new {
        out.insert(new.files[at].path.clone(), Kind::Added);
    }
    if let Some(old) = old {
        for &at in &changes.old {
            let kind = out.get(&old.files[at].path).map(|_| Kind::Changed);
            out.insert(old.files[at].path.clone(), kind.unwrap_or(Kind::Removed));
        }
    }
    out.into_iter().collect()
}

/// A release of a history with the paths it changed against its parent.
pub struct Step {
    pub manifest: Hash,
    pub parsed: Manifest,
    pub changed: Vec<(String, Kind)>,
}

/// Why a history ends: [`steps`] (First, Missing, Depth) or «История»
/// (`history_view::page`, which also tells NoSources).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum End {
    /// The last release names no parent with sources.
    First,
    /// The root or the listing of the next parent did not come.
    Missing,
    /// `max` releases were gone through.
    Depth,
    /// The parent of the last release has no sources: only
    /// `history_view::page` tells it apart from [`End::First`]; [`steps`]
    /// never ends so.
    NoSources,
}

impl End {
    /// As «История» names it (`history_view::page`).
    pub fn word(self) -> &'static str {
        match self {
            End::First => "first",
            End::Missing => "missing",
            End::Depth => "depth",
            End::NoSources => "noSources",
        }
    }
}

/// The releases from `from` down `payload.parent`, newest first, at most
/// `max`, each with [`paths_changed`] against its parent; `read` gives a
/// release with its listing (none — it has no sources). A release whose
/// parent did not come is left out: what it changed is not known.
pub fn steps(
    read: impl Fn(&Hash) -> Result<Option<Tip>>,
    from: &Hash,
    max: usize,
) -> (Vec<Step>, End) {
    let mut out: Vec<Step> = Vec::new();
    let mut at = match read(from) {
        Ok(Some(tip)) => tip,
        Ok(None) => return (out, End::First),
        Err(_) => return (out, End::Missing),
    };
    loop {
        if out.len() >= max {
            return (out, End::Depth);
        }
        let seen = |hash: &Hash| *hash == at.manifest || out.iter().any(|s| s.manifest == *hash);
        let parent = at.parsed.parent().filter(|p| !seen(p));
        let next = match parent.map(|p| read(&p)) {
            None | Some(Ok(None)) => None,
            Some(Ok(Some(next))) => Some(next),
            Some(Err(_)) => return (out, End::Missing),
        };
        out.push(Step {
            manifest: at.manifest,
            changed: paths_changed(next.as_ref().map(|n| &n.source), &at.source),
            parsed: at.parsed,
        });
        match next {
            Some(next) => at = next,
            None => return (out, End::First),
        }
    }
}

/// For each path of `listing`, the index in `steps` (newest first) of the
/// newest release that added or changed it, in one pass over their lists; a
/// path none of them touched is left out: it is older than the last one.
pub fn last_changes(steps: &[Step], listing: &Content) -> HashMap<String, usize> {
    let wanted: HashSet<&str> = listing.files.iter().map(|f| f.path.as_str()).collect();
    let mut out = HashMap::new();
    for (at, step) in steps.iter().enumerate() {
        if out.len() == wanted.len() {
            break;
        }
        for (path, kind) in &step.changed {
            if *kind != Kind::Removed && wanted.contains(path.as_str()) {
                out.entry(path.clone()).or_insert(at);
            }
        }
    }
    out
}

/// The files that differ between the sources of `old` and `new`, each read
/// from the store and checked.
pub fn trees(store: &Store, old: Option<&Tip>, new: &Tip) -> Result<(Tree, Tree)> {
    let changes = listing_changes(old.map(|tip| &tip.source), &new.source);
    anyhow::ensure!(
        changes.bytes <= MAX_STEP_BYTES,
        "изменённых файлов больше {} МиБ: изменение не разбирается",
        MAX_STEP_BYTES >> 20
    );
    let load = |tip: &Tip, indexes: &[usize]| -> Result<Tree> {
        super::folder::fetch(store, tip.into(), indexes)?;
        let packed = packed(&tip.source)?;
        let blob = |&index: &usize| {
            let blob = store.read_blob(&tip.source, &packed, index)?;
            Ok((tip.source.files[index].path.clone(), blob))
        };
        indexes.iter().map(blob).collect()
    };
    let old = match old {
        Some(old) => load(old, &changes.old)?,
        None => Tree::new(),
    };
    Ok((old, load(new, &changes.new)?))
}

/// The numbers of `new` against `old`.
pub fn stats_of(store: &Store, watch: &Watch, old: &Tip, new: &Tip) -> Result<Stats> {
    let (old, new) = trees(store, Some(old), new)?;
    let (tree, flags) = analyse(&old, &new, watch);
    Ok(Stats {
        files: tree.total,
        added: tree.added,
        removed: tree.removed,
        flags: flags.total(),
    })
}

/// The diff of `new` against `old` (of kind `base_kind`) with its flags by
/// `watch`; the objects not on the disk are fetched when the store allows.
pub fn open(
    store: &Store,
    watch: &Watch,
    old: Option<&Tip>,
    new: &Tip,
    base_kind: &'static str,
) -> Result<Opened> {
    let (old_tree, new_tree) = trees(store, old, new)?;
    let (tree, flags) = analyse(&old_tree, &new_tree, watch);
    Ok(Opened {
        old: old_tree,
        new: new_tree,
        answer: Diff {
            manifest: hex::encode(new.manifest),
            parent: new.parsed.parent().map(hex::encode),
            base: old.map(|old| hex::encode(old.manifest)),
            base_kind,
            tree,
            flags,
        },
    })
}

impl Diffs {
    /// The numbers of comparison `key` (base, version): remembered, also
    /// that they cannot be had, else counted by `count`.
    pub fn stats(&self, key: (Hash, Hash), count: impl FnOnce() -> Option<Stats>) -> Option<Stats> {
        if let Some(stats) = self.stats.lock().ok()?.get(&key) {
            return stats.clone();
        }
        let stats = count();
        let mut cache = self.stats.lock().ok()?;
        if cache.len() >= MAX_STATS {
            cache.clear();
        }
        cache.insert(key, stats.clone());
        stats
    }

    /// The numbers of comparison `key` when they were had: nothing is
    /// counted.
    pub fn known(&self, key: (Hash, Hash)) -> Option<Stats> {
        self.stats.lock().ok()?.get(&key).cloned().flatten()
    }

    /// Forgets the numbers that could not be had: what was not on the disk
    /// may be there now.
    pub fn retry_missing(&self) {
        if let Ok(mut stats) = self.stats.lock() {
            stats.retain(|_, stats| stats.is_some());
        }
    }

    /// The diff of comparison `key` (base, version), opened by `open` unless
    /// it was the last one; with `path` — the one file of it, whole.
    pub fn diff(
        &self,
        key: (Option<Hash>, Hash),
        open: impl FnOnce() -> Result<Opened>,
        path: Option<&str>,
    ) -> Result<Diff> {
        self.diff_then(key, open, path, |_| Ok(()))
    }

    /// [`Self::diff`], with `then` run on the diff opened or kept, under the
    /// same lock: each call, not only the one that opened it.
    pub fn diff_then(
        &self,
        key: (Option<Hash>, Hash),
        open: impl FnOnce() -> Result<Opened>,
        path: Option<&str>,
        then: impl FnOnce(&Opened) -> Result<()>,
    ) -> Result<Diff> {
        // A diff that panicked left the one opened before it, or none.
        let opened = self.opened.lock();
        let mut opened = opened.unwrap_or_else(PoisonError::into_inner);
        if opened.as_ref().is_none_or(|(at, _)| *at != key) {
            *opened = Some((key, open()?));
        }
        let (_, opened) = opened.as_ref().expect("just opened");
        then(opened)?;
        let mut answer = opened.answer.clone();
        if let Some(path) = path {
            let new = opened.new.get(path);
            // Where a moved file was: as the list says; for a file past
            // the list — the removed file with the same bytes.
            let listed = answer.tree.files.iter().find(|file| file.path == path);
            let from = match (listed, new) {
                (Some(file), _) => file.from.clone(),
                (None, Some(new)) if new.size > 0 && !opened.old.contains_key(path) => {
                    let mut gone = opened
                        .old
                        .iter()
                        .filter(|(p, _)| !opened.new.contains_key(*p));
                    gone.find(|(_, old)| (old.size, old.blake3) == (new.size, new.blake3))
                        .map(|(p, _)| p.clone())
                }
                _ => None,
            };
            let from = from.as_deref();
            let old = opened.old.get(from.unwrap_or(path));
            if old.is_none() && new.is_none() {
                bail!("в этом изменении нет изменённого файла с таким путём");
            }
            answer.tree.files = vec![diff_file(path, from, old, new)];
        }
        Ok(answer)
    }
}
