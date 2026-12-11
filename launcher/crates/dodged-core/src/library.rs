//! Сетевые игры в библиотеке: паки по хешу и журнал установки (спецификация
//! сети §5, архитектура раздачи §7).
//!
//! `library/packs/<blake3>.pack` пишет только основной процесс: проверенный
//! пак переносится сюда rename-ом из кэша роли `net` на том же томе и
//! становится read-only. Раскладку игры описывает её манифест, поэтому общий
//! пак двух игр хранится один раз. Журнал `state/network-installs.json`
//! (атомарная запись, как у остального state) хранит цепочку релиза каждой
//! игры и паки, которые переносятся в эту минуту (`moving`). Ack роли не
//! ждётся: `InstallCommitted` для всех установленных паков повторяется при
//! каждом старте роли.
//!
//! Обновление установленной игры качается как отдельная цепочка `updates`;
//! игра остаётся на прежнем релизе, пока одна атомарная запись журнала не
//! переключит её, когда все паки нового релиза проверены и лежат в
//! библиотеке. Паки, на которые журнал перестал ссылаться, затем удаляются;
//! файлы, о которых журнал не знает, не трогаются.
//!
//! Игры журнала называются GameKey (протокол §2): так их называют IPC с ролью,
//! команды и интерфейс; `gameId` записи — только для показа и «Новинок».

mod byoa;
mod releases;
mod verified_pack;

pub use verified_pack::{verify_and_move, VerifiedPack};

use crate::{atomic_json, paths, Paths};
use crate::{game::GameIdentity, originals::SourceBinding};
use anyhow::{bail, ensure, Context, Result};
use dodged_sdk_proto::ids::GameKey;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub type PackHash = [u8; 32];

/// A test GameKey.
#[cfg(test)]
fn g(n: u8) -> GameKey {
    GameKey([n; 32])
}

/// Last verified catalogue description of a game retained by the library.
/// Display hints only: prices and releases still require fresh TON reads.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct GameMetadata {
    pub title: String,
    pub genre: String,
    pub price: String,
    /// A price in dollars, micro-USD₮ (`price` is then its GRAM at the
    /// rate of the read); none for a price in GRAM only.
    #[serde(default)]
    pub price_usd: Option<String>,
    #[serde(default)]
    pub asset_notice: Option<dodged_package::AssetNotice>,
    /// The release names its sources: the mark «Open source».
    #[serde(default)]
    pub open_source: bool,
    /// Library Capsule (2:3) of the installed release so Library renders cover art offline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<dodged_package::ObjectRef>,
}

/// Release chain of one TON game: `manifestHash` → required packs.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Release {
    pub manifest: PackHash,
    /// `releaseId` in TON; only a larger one replaces the chain.
    #[serde(default)]
    pub release_id: u32,
    /// Required packs `(hash, size)`; empty until the manifest is verified.
    pub packs: Vec<(PackHash, u64)>,
    /// The packs lie in the library and the release is prepared.
    pub installed: bool,
    /// The key of the finished local preparation: a release is installed
    /// only with it. (Journals of earlier builds also hold `managed` here;
    /// it is not read.)
    #[serde(default)]
    pub preparation: Option<String>,
    #[serde(default)]
    pub bindings: BTreeMap<String, SourceBinding>,
}

#[derive(Clone, Default, Deserialize, Eq, PartialEq, Serialize)]
struct Journal {
    schema_version: u32,
    releases: BTreeMap<GameKey, Release>,
    /// Newer release of an installed game while it downloads (§7.3).
    #[serde(default)]
    updates: BTreeMap<GameKey, Release>,
    /// Earlier builds kept the generation an update replaced here; `open`
    /// retires its packs (owner's decision 11.11: no previous version).
    #[serde(default, skip_serializing)]
    previous: BTreeMap<GameKey, Release>,
    /// Packs between `begin_move` and `finish_move` (the rename itself).
    moving: BTreeSet<PackHash>,
    /// Packs the journal stopped referencing; `prune` deletes only these.
    #[serde(default)]
    orphaned: BTreeSet<PackHash>,
    /// Packs of releases this launcher published ([`PackLibrary::keep`]).
    #[serde(default)]
    kept: BTreeSet<PackHash>,
    /// Games whose download the player cancelled ([`PackLibrary::set_cancelled`]).
    #[serde(default)]
    cancelled: BTreeSet<GameKey>,
    #[serde(default)]
    metadata: BTreeMap<GameKey, GameMetadata>,
    #[serde(default)]
    identities: BTreeMap<GameKey, GameIdentity>,
    /// Local native generations awaiting removal; retry after crashes/locks.
    #[serde(default)]
    retired_games: Vec<GameIdentity>,
    /// The folders `<library>\common\<game folder>` of the games installed
    /// with the library layout, by [`GameIdentity::key`]; a folder stays
    /// until its game is cleaned up ([`Paths::game_folders`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    folders: BTreeMap<String, PathBuf>,
}

impl Journal {
    /// Retire packs only after their release references were changed. A
    /// cancelled chain must not leave its handoff pinning an orphan forever.
    fn retire(&mut self, packs: impl IntoIterator<Item = PackHash>) {
        let used = self
            .releases
            .values()
            .chain(self.updates.values())
            .flat_map(|release| release.packs.iter().map(|(hash, _)| *hash))
            .collect::<BTreeSet<_>>();
        for hash in packs {
            if !used.contains(&hash) {
                self.moving.remove(&hash);
            }
            self.orphaned.insert(hash);
        }
    }
}

/// Schemas 1 and 2 named games by the `gameId` of the store's 4.1 family.
/// Each entry moves to the GameKey of its bound identity, so an old install
/// stays visible and removable; an entry without an identity cannot be named
/// and is dropped, its packs become orphans for `prune`.
fn by_game_key(mut saved: serde_json::Value) -> Result<Journal> {
    let mut keys = BTreeMap::new();
    for (id, identity) in saved["identities"].as_object().into_iter().flatten() {
        let identity = serde_json::from_value::<GameIdentity>(identity.clone());
        if let Ok(key) = identity
            .map_err(anyhow::Error::from)
            .and_then(|i| i.game_key())
        {
            keys.insert(id.clone(), GameKey(key));
        }
    }
    let mut dropped = Vec::new();
    for map in ["releases", "updates", "previous", "metadata", "identities"] {
        if let Some(entries) = saved.get_mut(map).and_then(|map| map.as_object_mut()) {
            *entries = std::mem::take(entries)
                .into_iter()
                .filter_map(|(id, entry)| match keys.get(&id) {
                    Some(key) => Some((key.to_hex(), entry)),
                    None => {
                        dropped.push(entry);
                        None
                    }
                })
                .collect();
        }
    }
    let mut journal: Journal = serde_json::from_value(saved)?;
    for release in dropped
        .into_iter()
        .filter_map(|e| serde_json::from_value::<Release>(e).ok())
    {
        journal.retire(release.packs.into_iter().map(|(hash, _)| hash));
    }
    Ok(journal)
}

/// The pack `hash` lies in one of the pack folders `dirs`, either as a
/// `.pack` file or as a `.slices` map into installed game files.
fn lies_in(dirs: &[PathBuf], hash: &PackHash) -> bool {
    let hex = hex::encode(hash);
    let pack = format!("{hex}.pack");
    let slices = format!("{hex}.slices");
    dirs.iter()
        .any(|dir| dir.join(&pack).is_file() || dir.join(&slices).is_file())
}

/// Removes a pack or slices file if present, clearing Windows read-only bits
/// first; returns `true` when a file was deleted.
pub(crate) fn remove_pack_file(path: &Path) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(error).with_context(|| format!("Не удалось прочитать {}", path.display()))
        }
    };
    ensure!(
        metadata.is_file() || metadata.file_type().is_symlink(),
        "Путь пака не является файлом: {}",
        path.display()
    );
    // A link goes as a link: what it points to keeps its attributes.
    if metadata.is_file() {
        let mut permissions = metadata.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions)?;
    }
    fs::remove_file(path).with_context(|| format!("Не удалось удалить {}", path.display()))?;
    Ok(true)
}

pub struct PackLibrary {
    /// With the game folders of the journal.
    paths: Paths,
    journal_path: PathBuf,
    journal: Journal,
    /// `update_base`: the manifest of the chain whose packs download now and
    /// the pieces of library packs for each of its missing packs.
    base: Option<(PackHash, BTreeMap<PackHash, Vec<dodged_ipc::BasePiece>>)>,
}

impl PackLibrary {
    /// Opens the journal and recovers a crash between rename and ack: a pack
    /// already in the library counts as installed, nothing is downloaded again.
    pub fn open(paths: &Paths) -> Result<Self> {
        paths::ensure_dir(&paths.library_packs())?;
        let journal_path = paths.ensure_state()?.join("network-installs.json");
        let existed = journal_path.is_file();
        let mut journal = match fs::read(&journal_path) {
            Ok(bytes) => {
                let parsed = serde_json::from_slice::<serde_json::Value>(&bytes)
                    .map_err(anyhow::Error::from)
                    .and_then(|saved| match saved["schema_version"].as_u64() {
                        Some(3) => Ok(Some(serde_json::from_value(saved)?)),
                        Some(1 | 2) => Ok(Some(by_game_key(saved)?)),
                        Some(_) => Ok(None),
                        None => bail!("no schema_version"),
                    });
                match parsed {
                    Ok(Some(journal)) => journal,
                    // The journal of a newer build is not damage: it stays.
                    Ok(None) => bail!("Неподдерживаемый журнал установки"),
                    // A damaged journal must not lock the user out: its copy
                    // is kept and the library starts empty. Pack files stay
                    // (`prune` deletes only what a journal retired).
                    Err(error) => {
                        crate::keep_bad(&journal_path, &format!("{error:#}"));
                        Journal::default()
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Journal::default(),
            Err(error) => return Err(error).context("Не удалось прочитать журнал установки"),
        };
        let original = journal.clone();
        // Older launchers reject schema 3 instead of reading GameKeys as
        // gameIds (schema 2 did the same for BYOA downloads).
        journal.schema_version = 3;
        let kept = std::mem::take(&mut journal.previous).into_values();
        journal.retire(kept.flat_map(|release| release.packs).map(|(hash, _)| hash));
        let mut paths = paths.clone();
        paths.game_folders = journal.folders.clone();
        let mut library = Self {
            paths,
            journal_path,
            journal,
            base: None,
        };
        for hash in std::mem::take(&mut library.journal.moving) {
            let path = library.pack_path(&hash);
            if let Ok(meta) = fs::metadata(&path) {
                let mut permissions = meta.permissions();
                permissions.set_readonly(true);
                fs::set_permissions(&path, permissions)?;
            }
        }
        Self::refresh(&mut library.journal, &library.paths.pack_dirs());
        if !existed || library.journal != original {
            library.save()?;
        }
        // Removal may have committed its journal before a locked pack could
        // be deleted. Retry even when no releases remain to resume. A failed
        // cleanup stays journalled and must not prevent opening the library.
        if let Err(error) = library.prune() {
            eprintln!("pack library: unused packs not removed: {error:#}");
        }
        Ok(library)
    }

    /// The installed pack `hash` in the library that holds it, else its
    /// place in the default library ([`Paths::pack_file`]).
    pub fn pack_path(&self, hash: &PackHash) -> PathBuf {
        self.paths.pack_file(hash)
    }

    /// The managed paths with the libraries of the settings and the game
    /// folders of this journal.
    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    /// The libraries of the settings changed («Папки библиотек»).
    pub fn set_libraries(&mut self, libraries: Vec<PathBuf>) {
        self.paths.libraries = libraries;
    }

    /// The library of `game`: the one its folder lies in, else the default
    /// one (a game installed before library folders, or not yet assigned).
    pub fn game_library(&self, game: GameKey) -> PathBuf {
        self.journal
            .identities
            .get(&game)
            .and_then(|identity| identity.key().ok())
            .map(|key| self.paths.game_library(&key))
            .unwrap_or_else(|| self.paths.library.clone())
    }

    /// The installed game folder (`<library>/common/<Game>`) for `identity`, if any.
    pub fn game_folder(&self, identity: &GameIdentity) -> Option<PathBuf> {
        let key = identity.key().ok()?;
        self.journal.folders.get(&key).cloned()
    }

    /// Whether a game of the journal has its folder in the library `root`.
    pub fn library_has_games(&self, root: &Path) -> bool {
        let common = root.join(crate::libraries::COMMON);
        let mut parents = self.journal.folders.values().filter_map(|f| f.parent());
        parents.any(|parent| crate::libraries::same_folder(parent, &common))
    }

    /// A new install of `game` (its identity bound) goes to the library
    /// `root`: its folder `<root>\common\<title>` is named and journalled
    /// ([`crate::libraries::game_folder_name`]). A game that has a folder,
    /// or files of an earlier install in `local-games`, keeps them.
    pub fn assign_folder(
        &mut self,
        game: GameKey,
        root: &Path,
        title: &str,
        game_id: u64,
    ) -> Result<()> {
        let identity = self.journal.identities.get(&game);
        let key = identity.context("Не установлена идентичность игры")?.key()?;
        let earlier = self.paths.app_data.join("local-games").join(&key);
        if self.journal.folders.contains_key(&key) || earlier.try_exists()? {
            return Ok(());
        }
        let common = root.join(crate::libraries::COMMON);
        paths::ensure_dir(&common)?;
        let lower = |name: &std::ffi::OsStr| name.to_string_lossy().to_lowercase();
        let mut taken = BTreeSet::new();
        for entry in fs::read_dir(&common)? {
            taken.insert(lower(&entry?.file_name()));
        }
        for folder in self.journal.folders.values() {
            let parent = folder.parent().unwrap_or(folder);
            if let (true, Some(name)) = (
                crate::libraries::same_folder(parent, &common),
                folder.file_name(),
            ) {
                taken.insert(lower(name));
            }
        }
        let name = crate::libraries::game_folder_name(title, game_id, |name| taken.contains(name));
        let folder = common.join(name);
        self.update_journal(|journal, _| {
            journal.folders.insert(key, folder);
            Ok(())
        })
    }

    pub fn releases(&self) -> &BTreeMap<GameKey, Release> {
        &self.journal.releases
    }

    pub fn game_metadata(&self, game: GameKey) -> Option<&GameMetadata> {
        self.journal.metadata.get(&game)
    }

    /// Keep metadata only for games the install journal already owns.
    pub fn remember_game(&mut self, game: GameKey, metadata: GameMetadata) -> Result<()> {
        self.remember_games(std::iter::once((game, metadata)))
    }

    /// One catalogue refresh makes at most one journal write.
    pub fn remember_games(
        &mut self,
        games: impl IntoIterator<Item = (GameKey, GameMetadata)>,
    ) -> Result<()> {
        let updates: Vec<_> = games
            .into_iter()
            .filter(|(game, metadata)| {
                self.journal.releases.contains_key(game)
                    && self.journal.metadata.get(game) != Some(metadata)
            })
            .collect();
        if updates.is_empty() {
            return Ok(());
        }
        self.update_journal(|journal, _| {
            for (game, metadata) in updates {
                if journal.releases.contains_key(&game) {
                    journal.metadata.insert(game, metadata);
                }
            }
            Ok(())
        })
    }

    /// Backfills `cover` on an existing library metadata entry when absent.
    pub fn remember_cover(
        &mut self,
        game: GameKey,
        cover: dodged_package::ObjectRef,
    ) -> Result<()> {
        if self
            .journal
            .metadata
            .get(&game)
            .is_none_or(|meta| meta.cover == Some(cover))
        {
            return Ok(());
        }
        self.update_journal(|journal, _| {
            if let Some(meta) = journal.metadata.get_mut(&game) {
                meta.cover = Some(cover);
            }
            Ok(())
        })
    }

    /// Updates the stored effective price of a library game from a proven TON
    /// read, creating a minimal entry if no catalogue card was seen for it.
    pub fn remember_price(
        &mut self,
        game: GameKey,
        price: String,
        price_usd: Option<String>,
    ) -> Result<()> {
        if !self.journal.releases.contains_key(&game) {
            return Ok(());
        }
        if self
            .journal
            .metadata
            .get(&game)
            .is_some_and(|meta| meta.price == price && meta.price_usd == price_usd)
        {
            return Ok(());
        }
        self.update_journal(|journal, _| {
            if !journal.releases.contains_key(&game) {
                return Ok(());
            }
            match journal.metadata.get_mut(&game) {
                Some(meta) => {
                    meta.price = price;
                    meta.price_usd = price_usd;
                }
                None => {
                    let short = &game.to_hex()[..8];
                    journal.metadata.insert(
                        game,
                        GameMetadata {
                            title: format!("Игра {short}"),
                            genre: String::new(),
                            price,
                            price_usd,
                            asset_notice: None,
                            open_source: false,
                            cover: None,
                        },
                    );
                }
            }
            Ok(())
        })
    }

    /// Journals a pack before it is renamed and returns its destination.
    pub fn begin_move(&mut self, hash: &PackHash) -> Result<PathBuf> {
        self.update_journal(|journal, _| {
            journal.moving.insert(*hash);
            Ok(())
        })?;
        Ok(self.pack_path(hash))
    }

    /// Journals a batch of packs before they are renamed in a single journal write.
    pub fn begin_moves(&mut self, hashes: &[PackHash]) -> Result<()> {
        self.update_journal(|journal, _| {
            for hash in hashes {
                journal.moving.insert(*hash);
            }
            Ok(())
        })
    }

    /// Packs of a release this launcher published: they stay in the library
    /// when its game is removed or updated, and the role goes on sharing them.
    pub fn keep(&mut self, hashes: &[PackHash]) -> Result<()> {
        if hashes.iter().all(|hash| self.journal.kept.contains(hash)) {
            return Ok(());
        }
        self.update_journal(|journal, _| {
            journal.kept.extend(hashes);
            Ok(())
        })
    }

    /// The player cancelled the download of `game` (`true`) or pressed to
    /// download it again (`false`): a cancelled one is not resumed at start.
    pub fn set_cancelled(&mut self, game: GameKey, cancelled: bool) -> Result<()> {
        if self.journal.cancelled.contains(&game) == cancelled {
            return Ok(());
        }
        self.update_journal(|journal, _| {
            match cancelled {
                true => journal.cancelled.insert(game),
                false => journal.cancelled.remove(&game),
            };
            Ok(())
        })
    }

    pub fn is_cancelled(&self, game: GameKey) -> bool {
        self.journal.cancelled.contains(&game)
    }

    /// The rename is done (or failed): drop the record.
    pub fn finish_move(&mut self, hash: &PackHash) -> Result<()> {
        self.update_journal(|journal, directory| {
            journal.moving.remove(hash);
            Self::refresh(journal, directory);
            Ok(())
        })
    }

    /// Drops a batch of moving pack records and refreshes the journal once.
    pub fn finish_moves(&mut self, hashes: &[PackHash]) -> Result<()> {
        self.update_journal(|journal, directory| {
            for hash in hashes {
                journal.moving.remove(hash);
            }
            Self::refresh(journal, directory);
            Ok(())
        })
    }

    pub fn installed_games(&self) -> Vec<GameKey> {
        self.journal
            .releases
            .iter()
            .filter(|(_, release)| release.installed)
            .map(|(game, _)| *game)
            .collect()
    }

    /// Packs present in the library; the role serves them read-only.
    pub fn installed_packs(&self) -> BTreeSet<PackHash> {
        let journal = &self.journal;
        journal
            .releases
            .values()
            .chain(journal.updates.values())
            .flat_map(|release| &release.packs)
            .map(|(hash, _)| *hash)
            .chain(journal.kept.iter().copied())
            .filter(|hash| self.paths.has_pack(hash))
            .collect()
    }

    fn pinned_packs_for(&self, game: GameKey, pin_active: bool) -> BTreeSet<PackHash> {
        let mut pinned = self.journal.kept.clone();
        for (other, release) in self
            .journal
            .releases
            .iter()
            .chain(self.journal.updates.iter())
        {
            if *other != game {
                pinned.extend(release.packs.iter().map(|(hash, _)| *hash));
            }
        }
        if pin_active {
            if let Some(active) = self.journal.releases.get(&game) {
                pinned.extend(active.packs.iter().map(|(hash, _)| *hash));
            }
        }
        pinned
    }

    fn stream_release_pinned(&self, game: GameKey, manifest: &PackHash) -> Option<BTreeSet<PackHash>> {
        let key = self
            .journal
            .identities
            .get(&game)
            .and_then(|identity| identity.key().ok())?;
        if !self.journal.folders.contains_key(&key)
            || self.chain(game).is_none_or(|chain| chain.manifest != *manifest)
        {
            return None;
        }
        let is_update = self
            .journal
            .updates
            .get(&game)
            .is_some_and(|update| update.manifest == *manifest);
        Some(self.pinned_packs_for(game, is_update))
    }

    /// Fast live check (no disk I/O): whether pure-Raw pack `hash` is still
    /// unshared and safe to stream-delete for `game`'s `manifest` right now.
    pub fn can_release_pack_now(&self, game: GameKey, manifest: &PackHash, hash: &PackHash) -> bool {
        self.stream_release_pinned(game, manifest)
            .is_some_and(|pinned| !pinned.contains(hash))
    }

    /// Pure-Raw pack hashes in `content` (excluding any hash that also appears
    /// in a non-Raw pack entry).
    pub(crate) fn pure_raw_hashes(content: &dodged_package::Content) -> BTreeSet<PackHash> {
        let mut raw = BTreeSet::new();
        let mut non_raw = BTreeSet::new();
        for (index, pack) in content.packs.iter().enumerate() {
            if content.raw_pack_slices(index).is_some() {
                raw.insert(pack.blake3);
            } else {
                non_raw.insert(pack.blake3);
            }
        }
        raw.retain(|hash| !non_raw.contains(hash));
        raw
    }

    /// Variant of [`Self::releasable_raw_packs`] using already-loaded `content`.
    pub fn releasable_raw_packs_of(
        &self,
        game: GameKey,
        manifest: &PackHash,
        content: &dodged_package::Content,
    ) -> BTreeSet<PackHash> {
        let Some(pinned) = self.stream_release_pinned(game, manifest) else {
            return BTreeSet::new();
        };
        let mut releasable = Self::pure_raw_hashes(content);
        releasable.retain(|hash| !pinned.contains(hash));
        releasable
    }

    /// Pure-Raw packs of release `manifest` of `game` that may be deleted right
    /// after their last block is materialized into `<library>/common/<game>`,
    /// keeping peak disk usage to ~1× game size + 1 pack. Never includes kept
    /// (published) packs, packs shared with another game, or packs still needed
    /// by the active release during an update.
    pub fn releasable_raw_packs(&self, game: GameKey, manifest: &PackHash) -> BTreeSet<PackHash> {
        if self.stream_release_pinned(game, manifest).is_none() {
            return BTreeSet::new();
        }
        let Ok(package) = crate::game::read_package(&self.paths.pack_dirs(), manifest) else {
            return BTreeSet::new();
        };
        self.releasable_raw_packs_of(game, manifest, &package.content)
    }

    /// Maps every unshared pure-Raw pack of release `manifest` of `game` onto
    /// its materialized `<library>/common/<game>/releases/<manifest>/files`
    /// tree via `<library>/packs/<hash>.slices`. Also re-points any existing
    /// `.slices` whose base still points inside `game`'s folder (an older
    /// generation about to be pruned), even if another game also references it.
    pub fn compact_raw_packs(&self, game: GameKey, manifest: &PackHash) -> Result<Vec<PackHash>> {
        let Some(key) = self
            .journal
            .identities
            .get(&game)
            .and_then(|identity| identity.key().ok())
        else {
            return Ok(Vec::new());
        };
        let Some(folder) = self.journal.folders.get(&key) else {
            return Ok(Vec::new());
        };
        let code = folder
            .join("releases")
            .join(hex::encode(manifest))
            .join("files");
        if !code.is_dir() {
            return Ok(Vec::new());
        }
        let code = fs::canonicalize(&code)?;
        // Heal pre-existing generations moved from `runtime/work/` before
        // `inherit_parent_acl` was added, so `DODGED.Net` can read `.slices`.
        #[cfg(windows)]
        if let Some(generation) = code.parent() {
            let _ = dodged_roles::sandbox::inherit_parent_acl(generation);
        }
        let folder_canon = fs::canonicalize(folder).unwrap_or_else(|_| folder.clone());
        let package = crate::game::read_package(&self.paths.pack_dirs(), manifest)?;
        let pinned = self.pinned_packs_for(game, false);
        let packs_dir = self.paths.packs_of(&self.game_library(game));
        paths::ensure_dir(&packs_dir)?;
        let mut compacted = Vec::new();
        let mut seen = BTreeSet::new();
        for (index, pack) in package.content.packs.iter().enumerate() {
            if !seen.insert(pack.blake3) {
                continue;
            }
            // Even when another game shares `pack`, re-point an existing
            // `.slices` that currently lives inside *this* game's older release.
            let points_into_this_game = self
                .paths
                .slices_file(&pack.blake3)
                .is_file()
                .then(|| dodged_package::PackSlices::read_file(&self.paths.slices_file(&pack.blake3)).ok())
                .flatten()
                .is_some_and(|map| {
                    let base = fs::canonicalize(&map.base).unwrap_or(map.base);
                    crate::libraries::inside(&base, &folder_canon)
                });
            if pinned.contains(&pack.blake3) && !points_into_this_game {
                continue;
            }
            if crate::game::write_slices_file(&packs_dir, &code, &package.content, index)? {
                compacted.push(pack.blake3);
            }
        }
        Ok(compacted)
    }

    /// Before deleting `leaving_dir` (an uninstalled game folder or an old
    /// release directory), re-points every still-referenced `.slices` whose
    /// `base` lies inside `leaving_dir` onto another installed generation that
    /// holds the pack (returning it in `repointed`), or deletes the dangling
    /// `.slices` (returning it in `dropped`) so the network role forgets it.
    pub fn repoint_slices_leaving(
        &self,
        leaving_dir: &Path,
    ) -> Result<(Vec<PackHash>, Vec<PackHash>)> {
        let leaving = fs::canonicalize(leaving_dir).unwrap_or_else(|_| leaving_dir.to_path_buf());
        let referenced: BTreeSet<PackHash> = self
            .journal
            .releases
            .values()
            .chain(self.journal.updates.values())
            .flat_map(|r| r.packs.iter().map(|(h, _)| *h))
            .chain(self.journal.kept.iter().copied())
            .collect();
        let mut repointed = Vec::new();
        let mut dropped = Vec::new();
        let dirs = self.paths.pack_dirs();
        for dir in &dirs {
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("slices") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let mut hash = [0u8; 32];
                if hex::decode_to_slice(stem, &mut hash).is_err() {
                    continue;
                }
                let Ok(map) = dodged_package::PackSlices::read_file(&path) else {
                    continue;
                };
                let base = fs::canonicalize(&map.base).unwrap_or(map.base);
                if !crate::libraries::inside(&base, &leaving) {
                    continue;
                }
                if !referenced.contains(&hash) {
                    if matches!(remove_pack_file(&path), Ok(true)) {
                        dropped.push(hash);
                    }
                    continue;
                }
                if let Some((target_packs_dir, target_code, package, pack_idx)) =
                    self.find_other_slices_target(hash, &leaving)
                {
                    paths::ensure_dir(&target_packs_dir)?;
                    if crate::game::write_slices_file(
                        &target_packs_dir,
                        &target_code,
                        &package.content,
                        pack_idx,
                    )? {
                        if !crate::libraries::same_folder(&target_packs_dir, dir) {
                            let _ = remove_pack_file(&path);
                        }
                        repointed.push(hash);
                        continue;
                    }
                }
                if matches!(remove_pack_file(&path), Ok(true)) {
                    dropped.push(hash);
                }
            }
        }
        Ok((repointed, dropped))
    }

    fn find_other_slices_target(
        &self,
        hash: PackHash,
        excluding: &Path,
    ) -> Option<(PathBuf, PathBuf, dodged_package::Package, usize)> {
        for (game, release) in &self.journal.releases {
            if !release.packs.iter().any(|(h, _)| *h == hash) {
                continue;
            }
            let key = self.journal.identities.get(game)?.key().ok()?;
            let folder = self.journal.folders.get(&key)?;
            let code = folder
                .join("releases")
                .join(hex::encode(release.manifest))
                .join("files");
            if !code.is_dir() {
                continue;
            }
            let code_canon = fs::canonicalize(&code).ok()?;
            if crate::libraries::inside(&code_canon, excluding) {
                continue;
            }
            let package = crate::game::read_package(&self.paths.pack_dirs(), &release.manifest).ok()?;
            let pack_idx = package
                .content
                .packs
                .iter()
                .enumerate()
                .find(|(idx, pack)| {
                    pack.blake3 == hash && package.content.raw_pack_slices(*idx).is_some()
                })
                .map(|(idx, _)| idx)?;
            let packs_dir = self.paths.packs_of(&self.game_library(*game));
            return Some((packs_dir, code_canon, package, pack_idx));
        }
        None
    }

    /// Removes duplicate `.pack` files for packs that already have a `.slices`
    /// map in the library (call after notifying the network role with
    /// `InstallCommitted`).
    pub fn drop_compacted_packs(&self, hashes: &[PackHash]) {
        let dirs = self.paths.pack_dirs();
        for hash in hashes {
            if !self.paths.slices_file(hash).is_file() {
                continue;
            }
            let name = format!("{}.pack", hex::encode(hash));
            for dir in &dirs {
                let path = dir.join(&name);
                if let Err(error) = remove_pack_file(&path) {
                    eprintln!("pack library: compacted pack not removed {}: {error:#}", path.display());
                }
            }
        }
    }

    /// Removes a game and deletes its packs that no other game references.
    /// Repeating a partial removal continues cleanup even after its record
    /// was committed; an already absent game is a successful no-op.
    pub fn remove_release(&mut self, game: GameKey) -> Result<Vec<PackHash>> {
        // The record goes first: a crash leaves only unreferenced files.
        self.update_journal(|journal, _| {
            let chains = journal
                .releases
                .remove(&game)
                .into_iter()
                .chain(journal.updates.remove(&game));
            journal.metadata.remove(&game);
            journal.cancelled.remove(&game);
            if let Some(identity) = journal.identities.remove(&game) {
                if !journal.retired_games.contains(&identity) {
                    journal.retired_games.push(identity);
                }
            }
            let dropped = chains.flat_map(|release| release.packs);
            journal.retire(dropped.map(|(hash, _)| hash));
            Ok(())
        })?;
        self.prune()
    }

    /// Deletes the packs the journal stopped referencing when nothing else
    /// uses them and they are not kept. Files the journal never knew about stay.
    pub fn prune(&mut self) -> Result<Vec<PackHash>> {
        if self.journal.orphaned.is_empty() {
            return Ok(Vec::new());
        }
        let journal = &self.journal;
        let used = journal
            .releases
            .values()
            .chain(journal.updates.values())
            .flat_map(|release| release.packs.iter().map(|(hash, _)| *hash))
            .chain(journal.moving.iter().copied())
            .chain(journal.kept.iter().copied())
            .collect::<BTreeSet<_>>();
        let mut removed = Vec::new();
        // Keep the queue intact until the whole pass succeeds. On an error,
        // a later journal write must still retain every pending deletion;
        // already removed files are harmless on the next pass.
        let all_online = self.paths.all_libraries().iter().all(|root| root.is_dir());
        let dirs = self.paths.pack_dirs();
        let orphans: Vec<PackHash> = self
            .journal
            .orphaned
            .iter()
            .copied()
            .filter(|hash| !used.contains(hash))
            .collect();
        for hash in &orphans {
            let hex = hex::encode(hash);
            let pack = format!("{hex}.pack");
            let slices = format!("{hex}.slices");
            for dir in &dirs {
                for name in [&pack, &slices] {
                    if remove_pack_file(&dir.join(name))? && !removed.contains(hash) {
                        removed.push(*hash);
                    }
                }
            }
        }
        // Saved last: after a crash the rest is deleted next time. If any
        // configured library drive is currently offline, keep orphans that were
        // not found on mounted drives so they are cleaned when it reconnects.
        let removed_set: BTreeSet<PackHash> = removed.iter().copied().collect();
        self.update_journal(|journal, _| {
            if all_online {
                journal.orphaned.clear();
            } else {
                journal
                    .orphaned
                    .retain(|hash| !used.contains(hash) && !removed_set.contains(hash));
            }
            Ok(())
        })?;
        Ok(removed)
    }

    fn refresh(journal: &mut Journal, packs: &[PathBuf]) {
        for (game, release) in &mut journal.releases {
            let offline = journal
                .identities
                .get(game)
                .and_then(|id| id.key().ok())
                .and_then(|key| journal.folders.get(&key))
                .and_then(|folder| folder.parent()?.parent())
                .is_some_and(|root| !root.is_dir());
            if offline {
                continue;
            }
            release.installed = !release.packs.is_empty()
                && release.preparation.is_some()
                && release.packs.iter().all(|(hash, _)| lies_in(packs, hash));
        }
    }

    /// Expose a journal change only after its atomic write succeeds. File
    /// moves and cleanup stay outside this step, after the relevant commit.
    fn update_journal<T>(
        &mut self,
        change: impl FnOnce(&mut Journal, &[PathBuf]) -> Result<T>,
    ) -> Result<T> {
        let mut next = self.journal.clone();
        let result = change(&mut next, &self.paths.pack_dirs())?;
        if next != self.journal {
            atomic_json(&self.journal_path, &next)?;
            self.journal = next;
            self.paths.game_folders = self.journal.folders.clone();
        }
        Ok(result)
    }

    fn save(&self) -> Result<()> {
        atomic_json(&self.journal_path, &self.journal)
    }
}

#[cfg(test)]
impl PackLibrary {
    /// Tests: the pack list of a release whose preparation is taken as done,
    /// so the release is installed as soon as its packs lie in the library.
    /// The one short way to "the game is installed" in the tests of this
    /// crate; a real release is prepared by `mark_prepared`.
    fn set_packs_prepared(&mut self, game: GameKey, packs: Vec<(PackHash, u64)>) -> Result<()> {
        self.set_packs(game, packs)?;
        self.update_journal(|journal, directory| {
            let chain = journal.updates.get_mut(&game);
            let chain = chain.or_else(|| journal.releases.get_mut(&game));
            chain.context("Релиз игры не начат")?.preparation = Some("0".repeat(64));
            Self::refresh(journal, directory);
            Ok(())
        })
    }
}

#[cfg(test)]
mod byoa_tests;
#[cfg(test)]
mod tests;
