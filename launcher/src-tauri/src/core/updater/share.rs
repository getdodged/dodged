//! What the updater shares and what it cleans after a pass (policy §2): the
//! roots and objects of the kept versions' sources go to delivery
//! (`Delivery::share_launcher`); the sources of other versions this updater
//! got leave the store. What is read now stays (`Steps::using`). The journal
//! `state/launcher-sources.json` keeps the objects of sources this updater
//! got, so that they are removed after a restart too.

use super::install::{hash_of, Version};
use super::pass::Updater;
use super::view::VersionView;
use dodged_package::Hash;
use std::collections::BTreeSet;
use std::path::Path;

fn load(path: &Path) -> BTreeSet<Hash> {
    let saved: Vec<String> = dodged_core::load_json(path).unwrap_or_default();
    saved.iter().filter_map(|h| hash_of(h)).collect()
}

fn save(path: &Path, objects: &BTreeSet<Hash>) {
    let saved: Vec<String> = objects.iter().map(hex::encode).collect();
    if let Err(error) = dodged_core::atomic_json(path, &saved) {
        eprintln!("launcher sources journal: {error:#}");
    }
}

impl Updater {
    /// Shares the sources of `kept` and of the own record's current release
    /// in `versions`; removes the sources of other versions.
    pub(super) fn share(&self, kept: &[&Version], versions: &[VersionView]) {
        let own = versions
            .iter()
            .filter(|v| Some(v.record) == self.source.own);
        let manifests = kept.iter().map(|v| v.manifest.as_str());
        let manifests = manifests.chain(own.filter_map(|v| v.manifest.as_deref()));
        let manifests: BTreeSet<Hash> = manifests.filter_map(hash_of).collect();
        let mut roots = BTreeSet::new();
        let mut objects = BTreeSet::new();
        for manifest in manifests {
            if let Ok(sources) = self.sources_here(&manifest) {
                roots.insert(manifest);
                objects.extend(sources);
            }
        }
        (self.source.seed)(roots.clone(), objects.clone());
        // What was got earlier and is not named now: the sources of
        // versions checked in this session, and the journal's. A root
        // stays: it is small, and the history reads the parents by it.
        let journal = &self.source.sources;
        let initial = load(journal);
        let mut journal_objects = initial.clone();
        let checked_this_session = self.steps.sourced();
        for manifest in checked_this_session.difference(&roots) {
            let sources = self.sources_here(manifest).unwrap_or_default();
            journal_objects.extend(sources.into_iter().filter(|o| o != manifest));
        }
        journal_objects.extend(objects.difference(&roots));
        // An install, a diff, a save or a fetch of sources reads these now.
        let saving = crate::sources::folder::saving();
        let using = self.steps.in_use().into_iter().chain(saving);
        let held: BTreeSet<Hash> = using.flat_map(|m| self.objects_named(&m)).collect();
        let stale: Vec<Hash> = (journal_objects.difference(&objects))
            .filter(|o| !held.contains(*o))
            .copied()
            .collect();
        for removed in (self.source.remove)(&stale) {
            journal_objects.remove(&removed);
        }
        if journal_objects != initial {
            save(journal, &journal_objects);
        }
    }
}
