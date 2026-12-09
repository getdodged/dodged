//! The history of the launcher as steps, and the diff of one step.
//!
//! A step is a version named by its `manifestHash`; its parent is the
//! version its manifest names in `payload.parent`. The launcher knows the
//! running version, the versions kept in the install folder, the current
//! release of its own record, and the parents of all these as far as their
//! roots can be had.
//!
//! The versions, their sources and the diff are the common code of
//! `sources::history`; here are the launcher's own: the steps against the
//! running version, their facts, and the sources the updater keeps.

use super::fetch::{Want, PEEK_LIMIT};
use super::flags::LAUNCHER;
use super::install::{hash_of, Version};
use super::pass::Updater;
use super::view::VersionView;
use crate::sources::history::{self, chain, Diff, Diffs, Stats, Tip, MAX_STATS};
use anyhow::{ensure, Context, Result};
use dodged_net::tree::{packed, read_blob};
use dodged_package::{Hash, Kind, ObjectRef};
use dodged_sdk_proto::ids::GameKey;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// Parents followed from one step.
const MAX_CHAIN: usize = 64;
/// Parents outside the known versions whose roots one pass asks for.
const MAX_ANCESTORS: usize = 8;
/// The sources of one version: their files, and the objects that hold them
/// (policy §2: a release whose sources are bigger is not offered, of the
/// developer's path too).
pub(super) const MAX_SOURCES: u64 = 1 << 30;

/// The sources of `tip` take at most [`MAX_SOURCES`]: their files, and the
/// objects that hold them.
fn bounded(tip: &Tip) -> Result<()> {
    let sum = |sizes: &mut dyn Iterator<Item = u64>| sizes.fold(0u64, u64::saturating_add);
    let files = sum(&mut tip.source.files.iter().map(|f| f.size));
    let packs = sum(&mut tip.source.packs.iter().map(|p| p.size));
    ensure!(
        files.max(packs) <= MAX_SOURCES,
        "исходники версии больше {} МиБ",
        MAX_SOURCES >> 20
    );
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    /// The version that runs.
    Running,
    /// A version the running one is built upon, by the chain of parents.
    Earlier,
    /// Built upon the running version, by the chain of parents.
    Proposal,
    /// Not built upon the running version, or its parent is unknown.
    Other,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    /// `manifestHash`, hex.
    pub manifest: String,
    /// `payload.parent`, hex; none — unknown.
    pub parent: Option<String>,
    /// The launcher record whose current release this is, when it is one.
    pub record: Option<GameKey>,
    pub game_id: Option<u64>,
    pub release_id: Option<u32>,
    /// The publisher of the record at the first read of this release here,
    /// as an address: of the journal of installs for a release installed
    /// here, else of the read of the last pass. None for a version known
    /// only as a parent.
    pub author: Option<String>,
    /// `activationAt` of the release: block time, Unix seconds.
    pub published_at: Option<u32>,
    /// `manifest.version`, shown only.
    pub version: Option<String>,
    pub state: State,
    /// Against the running version; of the running version and of what it
    /// is built upon — against the parent. None while the sources of either
    /// are not on this disk.
    pub stats: Option<Stats>,
    /// «Собрано вами: совпало, дата»: the player's own latest build of it.
    pub built: Option<super::builds::OwnBuild>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct History {
    /// `manifestHash` of the running version; none for an installer build.
    pub running: Option<String>,
    pub steps: Vec<Step>,
    /// Every release of the own record a proven read named current once:
    /// `releaseId` by `manifestHash` (hex). The page names a root by it
    /// wherever it shows one, a step or not (the base of a working folder).
    pub releases: BTreeMap<String, u32>,
    /// Unix seconds of the pass that built it.
    pub checked_at: Option<u64>,
}

/// What a step is compared with.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Base {
    /// Its parent; the running version when it names none.
    Parent,
    /// The running version (the default); the parent for the running
    /// version itself and for a copy from the installer.
    Running,
}

#[derive(Default)]
pub(super) struct Steps {
    pub history: Mutex<History>,
    /// The step opened last and the numbers of the steps.
    diffs: Diffs,
    /// Versions whose sources were got and checked file by file.
    sourced: Mutex<BTreeSet<Hash>>,
    /// Versions whose sources a diff or a fetch reads now: the cleaning of a
    /// pass leaves their objects (`share`).
    using: Mutex<Vec<Hash>>,
}

/// Versions [`Steps::using`] names until it is dropped.
pub(super) struct Using<'a> {
    steps: &'a Steps,
    held: Vec<Hash>,
}

impl Using<'_> {
    pub(super) fn add(&mut self, manifest: Hash) {
        self.held.push(manifest);
        let using = self.steps.using.lock();
        using.unwrap_or_else(PoisonError::into_inner).push(manifest);
    }

    pub(super) fn extend(&mut self, manifests: impl IntoIterator<Item = Hash>) {
        for manifest in manifests {
            self.add(manifest);
        }
    }
}

impl Drop for Using<'_> {
    fn drop(&mut self) {
        let using = self.steps.using.lock();
        let mut using = using.unwrap_or_else(PoisonError::into_inner);
        for manifest in &self.held {
            if let Some(at) = using.iter().position(|m| m == manifest) {
                using.swap_remove(at);
            }
        }
    }
}

/// A version the history knows.
#[derive(Clone, Debug, Default)]
pub(super) struct Known {
    pub parent: Option<Hash>,
    pub record: Option<GameKey>,
    pub game_id: Option<u64>,
    pub release_id: Option<u32>,
    pub author: Option<String>,
    pub time: Option<u32>,
    pub version: Option<String>,
}

/// The state of every known version and its distance from the running one
/// along the parents. With no running version to compare with (an installer
/// build) nothing can be called «not built upon it».
pub(super) fn states(
    known: &BTreeMap<Hash, Known>,
    running: Option<Hash>,
) -> BTreeMap<Hash, (State, usize)> {
    let parents = |at: &Hash| known.get(at).and_then(|k| k.parent);
    let earlier = running.map(|r| chain(parents, &r, MAX_CHAIN));
    let earlier = earlier.unwrap_or_default();
    known
        .iter()
        .map(|(manifest, _)| {
            let state = match running {
                Some(running) if running == *manifest => (State::Running, 0),
                None => (State::Proposal, 0),
                Some(running) => {
                    let back = earlier.iter().position(|e| e == manifest);
                    let up = chain(parents, manifest, MAX_CHAIN);
                    let up = up.iter().position(|p| *p == running);
                    match (back, up) {
                        (Some(depth), _) => (State::Earlier, depth + 1),
                        (_, Some(depth)) => (State::Proposal, depth + 1),
                        _ => (State::Other, 0),
                    }
                }
            };
            (*manifest, state)
        })
        .collect()
}

impl Steps {
    /// The versions whose sources were got and checked in this session.
    pub(super) fn sourced(&self) -> BTreeSet<Hash> {
        self.sourced.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// Names `manifests` as read now until the guard is dropped.
    pub(super) fn using(&self, manifests: &[Hash]) -> Using<'_> {
        let mut using = Using {
            steps: self,
            held: Vec::new(),
        };
        using.extend(manifests.iter().copied());
        using
    }

    /// The versions read now.
    pub(super) fn in_use(&self) -> BTreeSet<Hash> {
        let using = self.using.lock();
        using
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .copied()
            .collect()
    }
}

/// The root, the source listing, the packs and the files outside packs of
/// the sources of `tip`.
fn objects_of(tip: &Tip, packed: &BTreeMap<usize, (ObjectRef, u64)>) -> Result<BTreeSet<Hash>> {
    let listing = tip.parsed.source().context("нет payload.source")?.blake3;
    let mut objects = BTreeSet::from([tip.manifest, listing]);
    for (index, file) in tip.source.files.iter().enumerate() {
        if file.size > 0 {
            let pack = packed.get(&index).map(|(pack, _)| pack.blake3);
            objects.insert(pack.unwrap_or(file.blake3));
        }
    }
    Ok(objects)
}

impl Updater {
    /// The version `manifest`: its root — a `launcher` manifest — and the
    /// listing of its sources, both checked. Without `limit` only what
    /// lies on the disk is read.
    pub(super) fn tip(&self, manifest: &Hash, limit: Option<Duration>) -> Result<Tip> {
        let tip = history::tip(&self.store(limit), manifest)?;
        ensure!(
            tip.parsed.kind == Kind::Launcher,
            "корень — не манифест вида launcher"
        );
        Ok(tip)
    }

    /// The sources of version `manifest` are got: every object is fetched
    /// within `limit` each and stays in the store, every file is checked
    /// against its BLAKE3 in the listing, at most [`MAX_SOURCES`] in all.
    /// The next step is compared with them without the network.
    pub(super) fn keep_sources(&self, manifest: &Hash, limit: Duration) -> Result<()> {
        if self.sources_here(manifest).is_ok() {
            return Ok(());
        }
        let _using = self.steps.using(&[*manifest]);
        let tip = self.tip(manifest, Some(limit))?;
        bounded(&tip)?;
        let all: Vec<usize> = (0..tip.source.files.len()).collect();
        crate::sources::folder::fetch(&self.store(Some(limit)), (&tip).into(), &all)
            .and_then(|()| self.sources_here(manifest))
            .context("исходники версии не получены")?;
        Ok(())
    }

    /// The objects of the sources of version `manifest` — its root, its
    /// source listing, the packs and the files outside packs — when all lie
    /// in the store and every file was checked against its BLAKE3 in the
    /// listing (now, or once before: a version checked once is only looked
    /// for on the disk again). Nothing is fetched.
    pub(super) fn sources_here(&self, manifest: &Hash) -> Result<BTreeSet<Hash>> {
        let tip = self.tip(manifest, None)?;
        let all: Vec<usize> = (0..tip.source.files.len()).collect();
        crate::sources::folder::fetch(&self.store(None), (&tip).into(), &all)?;
        let checked = self
            .steps
            .sourced
            .lock()
            .is_ok_and(|s| s.contains(manifest));
        let packed = packed(&tip.source)?;
        if !checked {
            bounded(&tip)?;
            for &index in &all {
                read_blob(&self.source.objects, &tip.source, &packed, index)?;
            }
            if let Ok(mut sourced) = self.steps.sourced.lock() {
                if sourced.len() >= MAX_STATS {
                    sourced.clear();
                }
                sourced.insert(*manifest);
            }
        }
        objects_of(&tip, &packed)
    }

    /// The objects the sources of version `manifest` lie in, by its root
    /// and listing on the disk, whether they are all here or not; without
    /// them, the root alone.
    pub(super) fn objects_named(&self, manifest: &Hash) -> BTreeSet<Hash> {
        let tip = self.tip(manifest, None);
        let objects = tip.and_then(|tip| objects_of(&tip, &packed(&tip.source)?));
        objects.unwrap_or_else(|_| BTreeSet::from([*manifest]))
    }

    /// `manifestHash` of the running version; none for an installer build.
    /// A launcher published from this copy names it as its parent.
    pub fn running(&self) -> Option<Hash> {
        let place = self.source.install.as_ref()?;
        let install = super::install::Install::open(&place.dir, &place.exe).ok()?;
        hash_of(&install.current().manifest)
    }

    /// The numbers of `manifest` against `base`, from what lies on this
    /// disk; remembered, also that they cannot be had, until the next pass.
    fn stats(&self, base: &Hash, manifest: &Hash) -> Option<Stats> {
        self.steps.diffs.stats((*base, *manifest), || {
            let (old, new) = (self.tip(base, None).ok()?, self.tip(manifest, None).ok()?);
            history::stats_of(&self.store(None), &LAUNCHER, &old, &new).ok()
        })
    }

    /// The history of one pass: the versions of the install folder, the
    /// current releases of the launcher records (`views`) and their
    /// parents. The publisher of a release installed here is the one of the
    /// journal of installs; a parent gets none from its child.
    pub(super) fn history_of(&self, installed: &[&Version], views: &[VersionView]) -> History {
        let mut known: BTreeMap<Hash, Known> = BTreeMap::new();
        let journal = self.journal().and_then(Result::ok).unwrap_or_default();
        let journaled = |manifest: &str| Some(journal.entry(manifest)?.publisher.clone());
        let own = self.source.own;
        // What was not on the disk a pass ago may be there now.
        self.steps.diffs.retry_missing();
        let on_disk = |manifest: &Hash| self.tip(manifest, None).ok();
        for version in installed {
            let Some(manifest) = hash_of(&version.manifest) else {
                continue;
            };
            let named = version.parent.as_deref().and_then(hash_of);
            let facts = known.entry(manifest).or_default();
            facts.parent = named.or_else(|| on_disk(&manifest)?.parsed.parent());
            (facts.record, facts.game_id) = (version.record, version.game_id);
            facts.release_id = Some(version.release_id);
            facts.author = journaled(&version.manifest).or(version.author.clone());
            facts.time = version.activation_at;
            facts.version = Some(version.version.clone());
        }
        for view in views {
            let Some(manifest) = view.manifest.as_deref().and_then(hash_of) else {
                continue;
            };
            let tip = on_disk(&manifest);
            let facts = known.entry(manifest).or_default();
            facts.parent = facts.parent.or_else(|| tip.as_ref()?.parsed.parent());
            (facts.record, facts.game_id) = (Some(view.record), view.game_id);
            facts.release_id = view.release_id;
            let first = facts
                .author
                .take()
                .or_else(|| journaled(&hex::encode(manifest)));
            facts.author = first.or(view.author.clone());
            facts.time = view.activation_at.or(facts.time);
            let version = view.version.clone().or(facts.version.take());
            facts.version = version.or_else(|| Some(tip?.parsed.version));
        }
        // Parents that are none of these: their roots are asked for.
        let mut asked = 0;
        loop {
            let missing = known
                .values()
                .filter_map(|facts| facts.parent)
                .find(|parent| !known.contains_key(parent));
            let Some(parent) = missing else { break };
            let mut facts = Known::default();
            asked += 1;
            // From the disk only: the pass holds `busy`. A missing root is
            // fetched after the pass and shows in the next one (22.11).
            match self.tip(&parent, None) {
                Ok(tip) => {
                    let record = GameKey(tip.parsed.game_key);
                    facts.parent = tip.parsed.parent();
                    facts.record = Some(record);
                    facts.game_id = views
                        .iter()
                        .find(|v| v.record == record)
                        .and_then(|v| v.game_id)
                        .or_else(|| {
                            installed
                                .iter()
                                .find(|v| v.record == Some(record))
                                .and_then(|v| v.game_id)
                        });
                    facts.version = Some(tip.parsed.version);
                }
                Err(_) if asked <= MAX_ANCESTORS => self.want(parent, Want::Parent),
                Err(_) => {}
            }
            known.insert(parent, facts);
            if known.len() > 4 * MAX_CHAIN {
                break;
            }
        }
        // A release of the own record a proven read named current once has
        // its number and date from the book of releases, as in «История» of
        // a game; one it never saw current keeps none.
        let named = own.map(|own| (self.source.named)(own)).unwrap_or_default();
        for (manifest, facts) in known.iter_mut() {
            if let (None, Some(&(id, at))) = (facts.release_id, named.get(&hex::encode(manifest))) {
                (facts.release_id, facts.time) = (Some(id), facts.time.or(Some(at)));
            }
        }
        let running = self.running();
        let states = states(&known, running);
        let builds = self.builds();
        let mut steps: Vec<(usize, Step)> = known
            .iter()
            // A parent nothing is known of but its hash is no step.
            .filter(|(_, facts)| facts.record.is_some() || facts.version.is_some())
            .map(|(manifest, facts)| {
                let (state, depth) = states[manifest];
                let accepted = matches!(state, State::Running | State::Earlier);
                let stats = match running.filter(|_| !accepted) {
                    Some(running) => self.stats(&running, manifest),
                    None => facts
                        .parent
                        .and_then(|parent| self.stats(&parent, manifest)),
                };
                let step = Step {
                    manifest: hex::encode(manifest),
                    parent: facts.parent.map(hex::encode),
                    record: facts.record,
                    game_id: facts.game_id,
                    release_id: facts.release_id,
                    author: facts.author.clone(),
                    published_at: facts.time,
                    version: facts.version.clone(),
                    state,
                    stats,
                    built: super::builds::own(&builds, &hex::encode(manifest)),
                };
                (depth, step)
            })
            .collect();
        // Top to bottom: the steps upon the running version, far ones
        // first; the running version; what it is built upon; the rest.
        steps.sort_by_key(|(depth, step)| {
            let depth = *depth as i64;
            let row = match step.state {
                State::Proposal => (0, -depth),
                State::Running => (1, 0),
                State::Earlier => (2, depth),
                State::Other => (3, 0),
            };
            (
                row,
                std::cmp::Reverse(step.published_at),
                step.manifest.clone(),
            )
        });
        History {
            running: running.map(hex::encode),
            steps: steps.into_iter().map(|(_, step)| step).collect(),
            releases: named
                .into_iter()
                .map(|(root, (id, _))| (root, id))
                .collect(),
            checked_at: Some(crate::freshness::unix_now()),
        }
    }

    /// The fact about the parent of a step, for its flags.
    fn parent_fact(&self, tip: &Tip, running: Option<Hash>) -> Option<(&'static str, String)> {
        let short = |hash: &Hash| hex::encode(&hash[..4]);
        match (tip.parsed.parent(), running) {
            (None, _) => Some((
                "unknown",
                "Родитель не назван: по манифесту это отдельная программа, а не шаг поверх вашей версии"
                    .to_owned(),
            )),
            (Some(_), None) => Some((
                "noRunning",
                "У работающей копии нет записи о версии (она из установщика): сверить родителя не с чем"
                    .to_owned(),
            )),
            (Some(parent), Some(running)) if parent != running && tip.manifest != running => {
                // The parents of the step down to the running version.
                let mut between = Some(0);
                let mut at = parent;
                while at != running {
                    let next = self.tip(&at, None).ok().and_then(|t| t.parsed.parent());
                    between = between.map(|n| n + 1).filter(|n| *n < MAX_CHAIN);
                    match next.filter(|_| between.is_some()) {
                        Some(next) => at = next,
                        None => {
                            between = None;
                            break;
                        }
                    }
                }
                let chain = match between {
                    Some(steps) => format!("между ними шагов: {steps}"),
                    None => "цепочка родителей до вашей версии не найдена".to_owned(),
                };
                Some((
                    "notRunning",
                    format!(
                        "Шаг основан не на вашей работающей версии: родитель {}, работает {}; {chain}",
                        short(&parent),
                        short(&running)
                    ),
                ))
            }
            _ => None,
        }
    }

    /// The diff of step `manifest` against `base`, with its flags; with
    /// `path` — the one file of it, whole. Objects that are not on the
    /// disk are fetched: the two roots, the two listings and the packs
    /// that hold the files that differ.
    pub(super) fn step_diff(&self, manifest: Hash, base: Base, path: Option<&str>) -> Result<Diff> {
        let running = self.running();
        let limit = Some(PEEK_LIMIT);
        // What the diff reads stays in the store while it reads.
        let mut using = self.steps.using(&[manifest]);
        using.extend(running);
        let tip = self.tip(&manifest, limit).context("версия не получена")?;
        let parent = tip.parsed.parent();
        let other = running.filter(|running| *running != manifest);
        let (against, base_kind) = match (base, parent, other) {
            (Base::Running, _, Some(running)) => (Some(running), "running"),
            (_, Some(parent), _) => (Some(parent), "parent"),
            (_, None, Some(running)) => (Some(running), "running"),
            (_, None, None) => (None, "none"),
        };
        using.extend(against);
        let open = || {
            let what = match base_kind {
                "parent" => "родитель шага не получен",
                _ => "исходники работающей версии не получены",
            };
            let old = against.map(|against| self.tip(&against, limit).context(what));
            let old = old.transpose()?;
            let store = self.store(limit);
            let mut opened = history::open(&store, &LAUNCHER, old.as_ref(), &tip, base_kind)?;
            if let Some((fact, text)) = self.parent_fact(&tip, running) {
                opened.answer.flags.parent(fact, text);
            }
            Ok(opened)
        };
        self.steps.diffs.diff((against, manifest), open, path)
    }
}
