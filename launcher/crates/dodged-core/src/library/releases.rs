//! Цепочка релизов игры в журнале: обновление рядом с установленным релизом,
//! план паков, фиксация одной записью, прежнее поколение и откат. Цепочку
//! заменяет только больший `releaseId`.

use anyhow::{ensure, Context, Result};
use dodged_ipc::BasePiece;
use dodged_package::{Block, Codec, Content, ObjectRef, Package};
use dodged_sdk_proto::ids::GameKey;
use std::collections::{BTreeMap, HashMap, HashSet};

use super::{PackHash, PackLibrary, Release};

/// The path of the file that holds the first byte of every block, and the
/// offset of that byte in the file.
fn starts(content: &Content) -> Vec<Option<(&str, u64)>> {
    let (mut file, mut at) = (0, 0u64);
    let start = |block: &Block| {
        while let Some(passed) = content.files.get(file).filter(|passed| at >= passed.size) {
            at -= passed.size;
            file += 1;
        }
        let start = content.files.get(file).map(|file| (file.path.as_str(), at));
        at += block.size;
        start
    };
    content.blocks.iter().map(start).collect()
}

impl PackLibrary {
    /// Updates being downloaded: GameKey → new release.
    pub fn updates(&self) -> &BTreeMap<GameKey, Release> {
        &self.journal.updates
    }

    /// Records the chain of the game's current release in TON. An installed
    /// game keeps its release; a newer `release_id` becomes its update, and
    /// TON back on the installed release rolls an unfinished update back. An
    /// older `release_id`, or the same one with another manifest, is refused.
    /// Returns `true` when this release is already installed.
    pub fn start_release(
        &mut self,
        game: GameKey,
        manifest: PackHash,
        release_id: u32,
    ) -> Result<bool> {
        let chain = Release {
            manifest,
            release_id,
            // A candidate starts with the current local choices; rebinding it
            // never changes the source handles of the active release.
            bindings: self.bindings(game, true),
            ..Release::default()
        };
        self.update_journal(|journal, _| {
            let known = journal.releases.get(&game).into_iter();
            for release in known.chain(journal.updates.get(&game)) {
                ensure!(
                    release.manifest == manifest || release_id > release.release_id,
                    "Релиз {release_id} игры {game} не новее известного релиза {}",
                    release.release_id
                );
            }
            let dropped = match journal.releases.get(&game) {
                Some(release) if release.manifest == manifest => {
                    let installed = release.installed;
                    // Publishers may reuse bytes in a later on-chain release.
                    // Retain that watermark so a late older read cannot revive
                    // a candidate that this publication superseded.
                    let release = journal.releases.get_mut(&game).unwrap();
                    release.release_id = release.release_id.max(release_id);
                    if let Some(update) = journal.updates.remove(&game) {
                        journal.retire(update.packs.into_iter().map(|(hash, _)| hash));
                    }
                    return Ok(installed);
                }
                // A missing active pack can clear `installed` during recovery.
                // Keep its baseline while replacing the existing candidate,
                // otherwise the stale update would still hide the new chain.
                Some(release) if release.installed || journal.updates.contains_key(&game) => {
                    if let Some(update) = journal
                        .updates
                        .get_mut(&game)
                        .filter(|update| update.manifest == manifest)
                    {
                        update.release_id = update.release_id.max(release_id);
                        return Ok(false);
                    }
                    journal.updates.insert(game, chain)
                }
                _ => journal.releases.insert(game, chain),
            };
            let dropped = dropped.into_iter().flat_map(|release| release.packs);
            journal.retire(dropped.map(|(hash, _)| hash));
            Ok(false)
        })
    }

    /// The chain a download of `game` fills: its update, else its release.
    pub fn chain(&self, game: GameKey) -> Option<&Release> {
        let journal = &self.journal;
        journal.updates.get(&game).or(journal.releases.get(&game))
    }

    /// Stores the verified pack list of a release. Another list than the
    /// one stored ends the preparation made for it: the release is installed
    /// again after `mark_prepared`.
    pub fn set_packs(&mut self, game: GameKey, packs: Vec<(PackHash, u64)>) -> Result<()> {
        self.update_journal(|journal, directory| {
            let release = match journal.updates.get_mut(&game) {
                Some(update) => update,
                None => journal
                    .releases
                    .get_mut(&game)
                    .context("Релиз игры не начат")?,
            };
            if release.packs != packs {
                release.preparation = None;
            }
            let dropped = std::mem::replace(&mut release.packs, packs);
            journal.retire(dropped.into_iter().map(|(hash, _)| hash));
            Self::refresh(journal, directory);
            Ok(())
        })
    }

    /// The pieces of library packs said to hold bytes of `pack`, a missing
    /// pack of the chain `game` downloads. The pieces of all its packs are
    /// made once, when its descriptors are read (from the libraries, or from
    /// their download caches while they are still downloaded), and kept
    /// until the chain is finished or dropped. No descriptors or nothing to
    /// reuse: no pieces.
    pub fn update_base(&mut self, game: GameKey, pack: &PackHash) -> Vec<BasePiece> {
        let Some(manifest) = self.chain(game).map(|chain| chain.manifest) else {
            return Vec::new();
        };
        if !matches!(&self.base, Some((made, _)) if *made == manifest) {
            let dirs = self.paths.object_dirs();
            let Ok(candidate) = crate::game::read_package(&dirs, &manifest) else {
                return Vec::new();
            };
            self.base = Some((manifest, self.update_pieces(game, &candidate)));
        }
        let pieces = self.base.as_ref().and_then(|(_, pieces)| pieces.get(pack));
        pieces.cloned().unwrap_or_default()
    }

    /// For every pack of `candidate` that is not in the library, the pieces of
    /// library packs that hold its blocks: a block lies where a block of the
    /// same decoded hash, codec and stored length lies in a pack of the
    /// installed release of `game` or of `candidate` itself; a block stored
    /// as it is that has no such twin lies where the installed release keeps
    /// the same place of the same file (a file changed in place keeps most of
    /// its 16 KiB groups). A pack counts only while its file of the right
    /// size is in the library. One block gives at most one piece, so pieces
    /// of a pack never overlap. They are hints: the role checks every group.
    pub fn update_pieces(
        &self,
        game: GameKey,
        candidate: &Package,
    ) -> BTreeMap<PackHash, Vec<BasePiece>> {
        let present = |pack: &ObjectRef| {
            let has_pack = std::fs::metadata(self.pack_path(&pack.blake3))
                .is_ok_and(|file| file.is_file() && file.len() == pack.size);
            if has_pack {
                return true;
            }
            let slices_path = self.paths.slices_file(&pack.blake3);
            dodged_package::PackSlices::read_file(&slices_path)
                .ok()
                .is_some_and(|map| map.total_len() == pack.size)
        };
        let new = &candidate.content;
        let Ok(offsets) = new.offsets() else {
            return BTreeMap::new();
        };
        // The installed release is another one only during an update.
        let installed = self
            .package(game, true)
            .ok()
            .filter(|installed| installed.content != *new);
        let mut twins = HashMap::new();
        let mut places = HashMap::new();
        let sources = installed.iter().map(|package| (true, &package.content));
        for (old, content) in sources.chain([(false, new)]) {
            let Ok(offsets) = content.offsets() else {
                continue;
            };
            let here: Vec<bool> = content.packs.iter().map(present).collect();
            let starts = starts(content);
            for ((block, from), start) in content.blocks.iter().zip(offsets).zip(starts) {
                if !here[block.pack as usize] {
                    continue;
                }
                let source = (content.packs[block.pack as usize].blake3, from);
                twins
                    .entry((block.blake3, block.codec, block.stored))
                    .or_insert(source);
                if let (true, Codec::Raw, Some(start)) = (old, block.codec, start) {
                    places.insert(start, (source, block.stored));
                }
            }
        }
        let mut first = HashSet::new();
        let wanted: Vec<bool> = new
            .packs
            .iter()
            .map(|pack| first.insert(pack.blake3) && !present(pack))
            .collect();
        let mut pieces: BTreeMap<PackHash, Vec<BasePiece>> = BTreeMap::new();
        for ((block, to), start) in new.blocks.iter().zip(offsets).zip(starts(new)) {
            if !wanted[block.pack as usize] {
                continue;
            }
            let twin = twins.get(&(block.blake3, block.codec, block.stored));
            let place = || {
                let (source, stored) = places.get(&start.filter(|_| block.codec == Codec::Raw)?)?;
                Some((*source, block.stored.min(*stored)))
            };
            let found = twin.map(|twin| (*twin, block.stored)).or_else(place);
            if let Some(((pack, from), len)) = found {
                let piece = BasePiece {
                    pack,
                    from,
                    to,
                    len,
                };
                pieces
                    .entry(new.packs[block.pack as usize].blake3)
                    .or_default()
                    .push(piece);
            }
        }
        for pieces in pieces.values_mut() {
            *pieces = BasePiece::plan(std::mem::take(pieces));
        }
        pieces
    }

    /// Finishes a ready release (or switches to its update) with one atomic
    /// journal write, then deletes packs nothing references. This also retries
    /// a handoff whose rename succeeded but `finish_move` could not save.
    pub fn commit_update(&mut self, game: GameKey) -> Result<Vec<PackHash>> {
        let ready = self.chain(game).is_some_and(|release| {
            !release.packs.is_empty()
                && release.preparation.is_some()
                && release
                    .packs
                    .iter()
                    .all(|(hash, _)| self.paths.has_pack(hash))
        });
        if ready {
            self.base = None;
            self.update_journal(|journal, directory| {
                if let Some(update) = journal.updates.remove(&game) {
                    // The replaced generation goes: no previous version is kept.
                    let dropped = journal.releases.insert(game, update);
                    let dropped = dropped.into_iter().flat_map(|release| release.packs);
                    journal.retire(dropped.map(|(hash, _)| hash));
                }
                for (hash, _) in &journal.releases[&game].packs {
                    journal.moving.remove(hash);
                }
                Self::refresh(journal, directory);
                Ok(())
            })?;
        } else if let Some(packs) = self.chain(game).map(|release| release.packs.clone()) {
            if packs
                .iter()
                .any(|(hash, _)| self.journal.moving.contains(hash))
            {
                self.update_journal(|journal, directory| {
                    for (hash, _) in &packs {
                        journal.moving.remove(hash);
                    }
                    Self::refresh(journal, directory);
                    Ok(())
                })?;
            }
        }
        self.prune()
    }

    /// Forgets the update of `game` that was started and not switched to: the
    /// installed release stays, the packs only the update used are deleted.
    /// The player cancelled it, or TON names another release now.
    pub fn drop_update(&mut self, game: GameKey) -> Result<Vec<PackHash>> {
        self.base = None;
        self.update_journal(|journal, _| {
            if let Some(update) = journal.updates.remove(&game) {
                journal.retire(update.packs.into_iter().map(|(hash, _)| hash));
            }
            Ok(())
        })?;
        self.prune()
    }

    /// Required packs of `game` that are not in the library yet.
    pub fn missing_packs(&self, game: GameKey) -> Vec<(PackHash, u64)> {
        self.chain(game)
            .map(|release| {
                release
                    .packs
                    .iter()
                    .filter(|(hash, _)| !self.paths.has_pack(hash))
                    .copied()
                    .collect()
            })
            .unwrap_or_default()
    }
}
