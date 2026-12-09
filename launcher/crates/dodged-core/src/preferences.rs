//! Durable local presentation preferences, independent of wallet and WebView storage.
use crate::{atomic_json, paths};
use anyhow::{ensure, Context, Result};
use dodged_sdk_proto::permissions::Permissions;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{File, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
};

const MAX_GAMES: usize = 4096;
/// Room for [`MAX_GAMES`] of favorites, of marks and of consents at once.
const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
/// DHT nodes the user may name in the settings.
const MAX_DHT_NODES: usize = 16;
/// Relays the user may name in the settings.
const MAX_OWN_RELAYS: usize = 8;
/// How long an operation waits for the one in progress: 2 s in all.
const LOCK_TRIES: u32 = 200;
const LOCK_PAUSE: std::time::Duration = std::time::Duration::from_millis(10);

/// Minimum non-zero upload limit (10 MiB/s) so seeding cannot be throttled down
/// to a trickle when a game requires seeding. `0` still means unlimited.
pub const MIN_UPLOAD_BYTES_PER_SECOND: u64 = 10 * 1024 * 1024;

/// Normalizes an upload limit: `0` stays unlimited, any smaller positive value
/// is raised to [`MIN_UPLOAD_BYTES_PER_SECOND`].
pub fn clamp_upload_limit(upload: u64) -> u64 {
    if upload == 0 {
        0
    } else {
        upload.max(MIN_UPLOAD_BYTES_PER_SECOND)
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Preferences {
    pub favorites: BTreeSet<String>,
    /// Games the user marked «flagged», by GameKey: with the
    /// favorites they are the curator's list the user may publish.
    pub unacceptable: BTreeSet<String>,
    /// Games launched on (or published from) this computer, by GameKey:
    /// required before a favorite enters a curator's published picks.
    pub launched: BTreeSet<String>,
    /// Network limits in bytes per second; 0 means unlimited.
    pub download_bytes_per_second: u64,
    pub upload_bytes_per_second: u64,
    /// The «Раздавать» switch; `None` until enabled by the user or by a game
    /// requiring seeding (sharing is off by default).
    pub sharing: Option<bool>,
    /// The user's own DHT bootstrap nodes, `host:port` or `ip:port`; the
    /// network role gets them at its start, before the public names.
    pub dht_nodes: Vec<String>,
    /// The user's own relays, `https://host[:port]`; the network role gets
    /// them at its start, before the relays of the build.
    pub relays: Vec<String>,
    /// «Обновлять лаунчер автоматически»; on by default (can be disabled in Settings).
    pub launcher_auto_update: bool,
    /// «Папки библиотек»: the libraries the user added, after the default
    /// one ([`crate::libraries`]).
    pub libraries: Vec<PathBuf>,
    /// «Ставить новые игры в»: one of `libraries`; none is the default library.
    pub install_library: Option<PathBuf>,
}

/// The player's consent to the permission flags of a game (policy §1), kept
/// per game: the flags of the release it was given for. A release that asks
/// for no flag beyond them launches without a new question.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Consent {
    /// `manifestHash` of that release, 64 hex digits.
    pub manifest: String,
    pub permissions: Permissions,
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredPreferences {
    schema_version: u8,
    favorites: BTreeSet<String>,
    /// By GameKey, 64 lowercase hex digits; absent in older files.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    unacceptable: BTreeSet<String>,
    /// Games launched on (or published from) this computer; absent in older files.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    launched: BTreeSet<String>,
    #[serde(default)]
    download_bytes_per_second: u64,
    #[serde(default)]
    upload_bytes_per_second: u64,
    /// Absent in older files: never switched, so off.
    #[serde(default)]
    sharing: Option<bool>,
    /// Absent in older files.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    dht_nodes: Vec<String>,
    /// Absent in older files.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    relays: Vec<String>,
    /// Older files keep here the curators a game's author advised: nothing
    /// reads them, and the next save drops the key.
    #[serde(rename = "advised", default, skip_serializing)]
    _advised: serde::de::IgnoredAny,
    /// By GameKey, 64 lowercase hex digits; absent in older files.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    consents: BTreeMap<String, Consent>,
    /// Legacy hint names and explorer confirmation; ignored on read and
    /// dropped on the next save.
    #[serde(rename = "hiddenHints", default, skip_serializing)]
    _hidden_hints: serde::de::IgnoredAny,
    #[serde(rename = "explorerAgreed", default, skip_serializing)]
    _explorer_agreed: serde::de::IgnoredAny,
    /// Older files stored the inverted `launcherManual` flag; ignored on read
    /// and dropped on next save.
    #[serde(rename = "launcherManual", default, skip_serializing)]
    _launcher_manual: serde::de::IgnoredAny,
    /// «Обновлять лаунчер автоматически»; absent (true) by default.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    launcher_auto_update: bool,
    /// Absent in older files and while only the default library is there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    libraries: Vec<PathBuf>,
    /// Absent in older files and while new games go to the default library.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    install_library: Option<PathBuf>,
}

impl Default for StoredPreferences {
    fn default() -> Self {
        Self {
            schema_version: 0,
            favorites: BTreeSet::new(),
            unacceptable: BTreeSet::new(),
            launched: BTreeSet::new(),
            download_bytes_per_second: 0,
            upload_bytes_per_second: 0,
            sharing: None,
            dht_nodes: Vec::new(),
            relays: Vec::new(),
            _advised: Default::default(),
            consents: BTreeMap::new(),
            _hidden_hints: Default::default(),
            _explorer_agreed: Default::default(),
            _launcher_manual: Default::default(),
            launcher_auto_update: true,
            libraries: Vec::new(),
            install_library: None,
        }
    }
}

/// What a missing file reads as.
impl Default for Preferences {
    fn default() -> Self {
        StoredPreferences::default().into()
    }
}

impl From<StoredPreferences> for Preferences {
    fn from(stored: StoredPreferences) -> Self {
        Self {
            favorites: stored.favorites,
            unacceptable: stored.unacceptable,
            launched: stored.launched,
            download_bytes_per_second: stored.download_bytes_per_second,
            upload_bytes_per_second: clamp_upload_limit(stored.upload_bytes_per_second),
            sharing: stored.sharing,
            dht_nodes: stored.dht_nodes,
            relays: stored.relays,
            launcher_auto_update: stored.launcher_auto_update,
            libraries: stored.libraries,
            install_library: stored.install_library,
        }
    }
}

pub struct PreferencesService {
    state_directory: PathBuf,
}

impl PreferencesService {
    /// The launcher chooses the root; IPC callers cannot supply filesystem paths.
    pub fn new(app_data: &Path) -> Result<Self> {
        ensure!(app_data.is_absolute(), "Preferences root must be absolute");
        let state_directory = app_data.join("state");
        paths::ensure_dir(&state_directory)?;
        Ok(Self { state_directory })
    }

    pub fn status(&self) -> Result<Preferences> {
        let _lock = self.lock()?;
        Ok(self.read()?.into())
    }

    /// An explicit value makes retries idempotent. Read-modify-write under a lock
    /// preserves other favorites even when multiple launcher processes are open.
    pub fn set_favorite(&self, game_id: &str, enabled: bool) -> Result<Preferences> {
        ensure!(valid_game_id(game_id), "Invalid game identifier");
        self.update(|stored| {
            if enabled {
                stored.favorites.insert(game_id.to_owned())
            } else {
                stored.favorites.remove(game_id)
            }
        })
    }

    /// The mark «flagged» on the record `game_key`, set or
    /// taken back; idempotent like a favorite.
    pub fn set_unacceptable(&self, game_key: &str, enabled: bool) -> Result<Preferences> {
        self.update(|stored| {
            if enabled {
                stored.unacceptable.insert(game_key.to_owned())
            } else {
                stored.unacceptable.remove(game_key)
            }
        })
    }

    /// Records that `game_key` (64 lowercase hex digits) was launched on (or
    /// published from) this computer so a curator may include it in picks.
    /// Returns `true` when newly added.
    pub fn record_launched(&self, game_key: &str) -> Result<bool> {
        ensure!(
            crate::is_hex64(game_key),
            "Запуск учитывается только для записи TON (нужен GameKey)"
        );
        let mut added = false;
        self.update(|stored| {
            added = stored.launched.insert(game_key.to_owned());
            added
        })?;
        Ok(added)
    }

    /// The favorites `favorites` and the marks `marks` leave together, in
    /// one write: the showcase found their games gone (policy §6).
    pub fn forget(&self, favorites: &[String], marks: &[String]) -> Result<Preferences> {
        self.update(|stored| {
            let mut changed = false;
            for id in favorites {
                changed |= stored.favorites.remove(id);
            }
            for id in marks {
                changed |= stored.unacceptable.remove(id);
            }
            changed
        })
    }

    /// Download and upload limits for the network role, bytes per second.
    /// A positive upload limit below [`MIN_UPLOAD_BYTES_PER_SECOND`] is refused.
    pub fn set_network_limits(&self, download: u64, upload: u64) -> Result<Preferences> {
        ensure!(
            upload == 0 || upload >= MIN_UPLOAD_BYTES_PER_SECOND,
            "Скорость раздачи нельзя опустить ниже 10 МиБ/с"
        );
        self.update(|stored| {
            let previous = (
                stored.download_bytes_per_second,
                stored.upload_bytes_per_second,
            );
            stored.download_bytes_per_second = download;
            stored.upload_bytes_per_second = upload;
            previous != (download, upload)
        })
    }

    /// The user's sharing choice; the launcher raises the role in Public mode
    /// at start while it is on.
    pub fn set_sharing(&self, enabled: bool) -> Result<Preferences> {
        self.update(|stored| stored.sharing.replace(enabled) != Some(enabled))
    }

    /// «Обновлять лаунчер автоматически».
    pub fn set_launcher_auto_update(&self, enabled: bool) -> Result<Preferences> {
        self.update(|stored| std::mem::replace(&mut stored.launcher_auto_update, enabled) != enabled)
    }

    /// The user's own DHT nodes: the lines of the settings field without
    /// the blank ones, in lower case, each once. At most [`MAX_DHT_NODES`]
    /// entries, each a node the role accepts (`dodged_ipc::is_dht_node`);
    /// otherwise nothing is saved.
    pub fn set_dht_nodes(&self, lines: &[String]) -> Result<Preferences> {
        let nodes = entries(lines);
        self.update(|stored| std::mem::replace(&mut stored.dht_nodes, nodes.clone()) != nodes)
    }

    /// The user's own relays, read like the DHT nodes. At most
    /// [`MAX_OWN_RELAYS`] entries, each `https://host[:port]` as the role
    /// accepts a relay (`dodged_ipc::is_relay_url`); otherwise nothing is
    /// saved.
    pub fn set_relays(&self, lines: &[String]) -> Result<Preferences> {
        let relays = entries(lines);
        self.update(|stored| std::mem::replace(&mut stored.relays, relays.clone()) != relays)
    }

    /// «Добавить папку…»: the library `root` (from
    /// [`crate::libraries::library_root`]) joins the list; one that is there
    /// already, or the default one, changes nothing.
    pub fn add_library(&self, root: &Path, default: &Path) -> Result<Preferences> {
        use crate::libraries::{inside, same_folder};
        ensure!(
            root.is_absolute(),
            "Папка библиотеки должна быть на локальном диске"
        );
        let saved = self.status()?;
        let added = saved.libraries.iter().map(PathBuf::as_path);
        let libraries = std::iter::once(default).chain(added);
        let mut others = Vec::new();
        for library in libraries {
            if same_folder(library, root) {
                return Ok(saved);
            }
            others.push(library);
        }
        // One library inside another would count its games twice.
        ensure!(
            !others.iter().any(|other| inside(root, other) || inside(other, root)),
            "Папка библиотеки не может лежать внутри другой библиотеки"
        );
        self.update(|stored| {
            if stored.libraries.iter().any(|library| same_folder(library, root)) {
                return false;
            }
            stored.libraries.push(root.to_path_buf());
            true
        })
    }

    /// Removes the library `root` from the list (the caller checked it
    /// holds no game); new games go to the default library if they went there.
    pub fn remove_library(&self, root: &Path) -> Result<Preferences> {
        use crate::libraries::same_folder;
        self.update(|stored| {
            let before = stored.libraries.len();
            stored.libraries.retain(|library| !same_folder(library, root));
            if stored
                .install_library
                .as_deref()
                .is_some_and(|chosen| same_folder(chosen, root))
            {
                stored.install_library = None;
            }
            stored.libraries.len() != before
        })
    }

    /// «Ставить новые игры в»: one of the added libraries, or none for the
    /// default one.
    pub fn set_install_library(&self, root: Option<&Path>) -> Result<Preferences> {
        use crate::libraries::same_folder;
        self.update(|stored| {
            let chosen = root.and_then(|root| {
                stored.libraries.iter().find(|library| same_folder(library, root)).cloned()
            });
            std::mem::replace(&mut stored.install_library, chosen.clone()) != chosen
        })
    }

    /// Whether launching a release of `game_key` that asks for `wanted` must
    /// first ask the player: on the first launch, and when the release asks
    /// for a flag the player has not agreed to.
    pub fn needs_consent(&self, game_key: &str, wanted: &Permissions) -> Result<bool> {
        let _lock = self.lock()?;
        let consent = self.read()?.consents.remove(game_key);
        Ok(!consent.is_some_and(|consent| wanted.within(&consent.permissions)))
    }

    /// The player agreed to `permissions` of the release `manifest`.
    pub fn set_consent(
        &self,
        game_key: &str,
        manifest: &str,
        permissions: Permissions,
    ) -> Result<Preferences> {
        let consent = Consent {
            manifest: manifest.to_owned(),
            permissions,
        };
        self.update(|stored| {
            stored.consents.insert(game_key.to_owned(), consent.clone()) != Some(consent)
        })
    }

    /// The player has agreed to some release of `game_key`.
    pub fn has_consent(&self, game_key: &str) -> Result<bool> {
        let _lock = self.lock()?;
        Ok(self.read()?.consents.contains_key(game_key))
    }

    /// The player takes the consent back: the next preparation or launch of
    /// `game_key` asks again. False — there was none.
    pub fn withdraw_consent(&self, game_key: &str) -> Result<bool> {
        let mut withdrawn = false;
        self.update(|stored| {
            withdrawn = stored.consents.remove(game_key).is_some();
            withdrawn
        })?;
        Ok(withdrawn)
    }

    /// Read-modify-write under the lock; the file is written only on change.
    fn update(&self, change: impl FnOnce(&mut StoredPreferences) -> bool) -> Result<Preferences> {
        let _lock = self.lock()?;
        let mut stored = self.read()?;
        if change(&mut stored) {
            validate(&stored)?;
            ensure!(
                serde_json::to_vec(&stored)?.len() < MAX_FILE_BYTES,
                "Local preferences exceed the storage limit"
            );
            self.check_paths()?;
            atomic_json(&self.state_directory.join("preferences.json"), &stored)?;
        }
        Ok(stored.into())
    }

    fn check_paths(&self) -> Result<()> {
        for path in self.state_directory.ancestors() {
            paths::reject_link(path)?;
        }
        ensure!(
            self.state_directory.is_dir(),
            "Preferences directory is unavailable"
        );
        Ok(())
    }

    fn lock(&self) -> Result<File> {
        self.check_paths()?;
        let path = self.state_directory.join("preferences.lock");
        paths::reject_link(&path)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        let file = options
            .open(&path)
            .context("Cannot open preferences operation lock")?;
        check_handle(&file)?;
        // An operation is short, and two of them meet in earnest: a page
        // asks for the status of a game while its launch checks the consent.
        // The later one waits for the earlier instead of failing.
        let mut tries = 0;
        while let Err(busy) = file.try_lock_exclusive() {
            tries += 1;
            if tries == LOCK_TRIES {
                return Err(busy).context("Another preferences operation is in progress");
            }
            std::thread::sleep(LOCK_PAUSE);
        }
        paths::reject_link(&path)?;
        Ok(file)
    }

    fn read(&self) -> Result<StoredPreferences> {
        self.check_paths()?;
        let path = self.state_directory.join("preferences.json");
        paths::reject_link(&path)?;
        let mut options = OpenOptions::new();
        options.read(true);
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x00200000).share_mode(1); // No follow; FILE_SHARE_READ.
        }
        let file = match options.open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(StoredPreferences {
                    schema_version: 1,
                    ..Default::default()
                });
            }
            Err(error) => return Err(error).context("Cannot read local preferences"),
        };
        check_handle(&file)?;
        ensure!(
            file.metadata()?.len() <= MAX_FILE_BYTES as u64,
            "Local preferences exceed the storage limit"
        );
        let mut bytes = Vec::new();
        file.take((MAX_FILE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= MAX_FILE_BYTES,
            "Local preferences exceed the storage limit"
        );
        let stored: StoredPreferences = serde_json::from_slice(&bytes)
            .context("Local preferences are damaged or unsupported; the file was not changed")?;
        validate(&stored)?;
        Ok(stored)
    }
}

/// The lines of a settings field without the blank ones, in lower case,
/// each once.
fn entries(lines: &[String]) -> Vec<String> {
    let mut entries = Vec::new();
    for line in lines {
        let entry = line.trim().to_ascii_lowercase();
        if !entry.is_empty() && !entries.contains(&entry) {
            entries.push(entry);
        }
    }
    entries
}

/// The added libraries of the settings file under `app_data`, for
/// [`crate::Paths::discover`]; none when it cannot be read.
pub(crate) fn saved_libraries(app_data: &Path) -> Vec<PathBuf> {
    PreferencesService::new(app_data)
        .and_then(|service| service.status())
        .map(|saved| saved.libraries)
        .unwrap_or_default()
}

fn check_handle(file: &File) -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file(),
        "Preferences state must be a regular file"
    );
    ensure!(
        metadata.file_attributes() & 0x400 == 0,
        "Preferences state cannot be a reparse point"
    );
    Ok(())
}

fn valid_game_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
}

fn validate(stored: &StoredPreferences) -> Result<()> {
    ensure!(
        stored.schema_version == 1,
        "Unsupported local preferences format"
    );
    ensure!(stored.favorites.len() <= MAX_GAMES, "Too many favorites");
    ensure!(
        stored.favorites.iter().all(|id| valid_game_id(id)),
        "Invalid favorite identifier"
    );
    ensure!(stored.unacceptable.len() <= MAX_GAMES, "Too many marks");
    ensure!(
        stored.unacceptable.iter().all(|game| crate::is_hex64(game)),
        "Метка ставится на запись TON: нужен её GameKey"
    );
    ensure!(stored.launched.len() <= MAX_GAMES, "Too many launched games");
    ensure!(
        stored.launched.iter().all(|game| crate::is_hex64(game)),
        "Запущенная игра хранится по GameKey"
    );
    ensure!(
        stored.dht_nodes.len() <= MAX_DHT_NODES,
        "Своих узлов DHT может быть не больше {MAX_DHT_NODES}"
    );
    if let Some(node) = (stored.dht_nodes.iter()).find(|node| !dodged_ipc::is_dht_node(node)) {
        anyhow::bail!("Узел DHT записывается как хост:порт или IP:порт, а не «{node}»");
    }
    ensure!(
        stored.relays.len() <= MAX_OWN_RELAYS,
        "Своих relay может быть не больше {MAX_OWN_RELAYS}"
    );
    let is_relay = |url: &String| url.starts_with("https://") && dodged_ipc::is_relay_url(url);
    if let Some(url) = stored.relays.iter().find(|url| !is_relay(url)) {
        anyhow::bail!("Relay записывается как https://хост или https://хост:порт, а не «{url}»");
    }
    ensure!(
        stored.libraries.len() <= crate::libraries::MAX_LIBRARIES,
        "Папок библиотек может быть не больше {}",
        crate::libraries::MAX_LIBRARIES
    );
    ensure!(
        stored.libraries.iter().all(|root| root.is_absolute()),
        "Папка библиотеки должна быть на локальном диске"
    );
    ensure!(
        stored.install_library.as_ref().is_none_or(|chosen| stored.libraries.contains(chosen)),
        "Новые игры ставятся в одну из папок библиотек"
    );
    ensure!(stored.consents.len() <= MAX_GAMES, "Too many consents");
    ensure!(
        stored
            .consents
            .iter()
            .all(|(game, consent)| crate::is_hex64(game) && crate::is_hex64(&consent.manifest)),
        "Invalid consent"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page asks for a game's consent while its launch checks it: the
    /// later operation waits for the earlier one.
    #[test]
    fn operations_that_meet_wait_for_each_other() {
        let root = tempfile::tempdir().unwrap();
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let path = root.path().to_path_buf();
                std::thread::spawn(move || {
                    let service = PreferencesService::new(&path).unwrap();
                    for _ in 0..200 {
                        service.has_consent(&"0".repeat(64)).unwrap();
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
    }

    #[test]
    fn favorites_survive_a_service_restart_and_removal() {
        let root = tempfile::tempdir().unwrap();
        let service = PreferencesService::new(root.path()).unwrap();
        assert_eq!(service.status().unwrap(), Preferences::default());
        assert!(!root.path().join("state/preferences.json").exists());
        service.set_favorite("first-contact", true).unwrap();
        service.set_favorite("another-game", true).unwrap();
        drop(service);
        let restarted = PreferencesService::new(root.path()).unwrap();
        assert_eq!(restarted.status().unwrap().favorites.len(), 2);
        restarted.set_favorite("first-contact", false).unwrap();
        drop(restarted);
        assert_eq!(
            PreferencesService::new(root.path())
                .unwrap()
                .status()
                .unwrap()
                .favorites,
            BTreeSet::from(["another-game".to_owned()])
        );
    }

    #[test]
    fn marks_are_kept_by_game_key_next_to_favorites() {
        let root = tempfile::tempdir().unwrap();
        let service = PreferencesService::new(root.path()).unwrap();
        let (game, other) = ("ab".repeat(32), "cd".repeat(32));
        service.set_favorite(&game, true).unwrap();
        service.set_unacceptable(&game, true).unwrap();
        service.set_unacceptable(&other, true).unwrap();
        service.set_unacceptable(&other, true).unwrap();
        // A mark is of a TON record: a mock-up name or a link is refused, and
        // a refused mark changes nothing.
        for refused in ["first-contact", "AB", &game.to_uppercase(), ""] {
            assert!(
                service.set_unacceptable(refused, true).is_err(),
                "{refused}"
            );
        }
        drop(service);
        let service = PreferencesService::new(root.path()).unwrap();
        let kept = service.status().unwrap();
        assert_eq!(
            kept.unacceptable,
            BTreeSet::from([game.clone(), other.clone()])
        );
        assert_eq!(kept.favorites, BTreeSet::from([game.clone()]));
        // Taken back: the key leaves the file with the last mark.
        service.set_unacceptable(&game, false).unwrap();
        let last = service.set_unacceptable(&other, false).unwrap();
        assert!(last.unacceptable.is_empty() && last.favorites.len() == 1);
        let file = std::fs::read_to_string(root.path().join("state/preferences.json")).unwrap();
        assert!(!file.contains("unacceptable"), "{file}");
        // A file edited by hand is not trusted either.
        let edited = file.replacen('{', r#"{"unacceptable":["not a key"],"#, 1);
        std::fs::write(root.path().join("state/preferences.json"), edited).unwrap();
        assert!(service.status().is_err());
    }

    /// The limit of a kind is 4096 games, and a full set of favorites and
    /// one of marks fit the file together. Forgetting takes off only what it
    /// names and writes nothing when nothing is there.
    #[test]
    fn full_favorites_and_marks_fit_and_forgetting_takes_only_what_it_names() {
        let root = tempfile::tempdir().unwrap();
        let service = PreferencesService::new(root.path()).unwrap();
        let key = |n: usize| format!("{n:064x}");
        let all: Vec<String> = (0..MAX_GAMES).map(key).collect();
        let file = serde_json::json!({
            "schemaVersion": 1, "favorites": all, "unacceptable": all,
        });
        let path = root.path().join("state/preferences.json");
        std::fs::write(&path, file.to_string()).unwrap();
        // A change writes the full file back within the limit.
        service.set_favorite(&key(0), false).unwrap();
        service.set_favorite(&key(0), true).unwrap();
        assert!(service.set_favorite(&key(MAX_GAMES), true).is_err());
        assert!(service.set_unacceptable(&key(MAX_GAMES), true).is_err());
        let full = service.status().unwrap();
        assert_eq!((full.favorites.len(), full.unacceptable.len()), (MAX_GAMES, MAX_GAMES));
        let left = service.forget(&[key(1), key(2)], &[key(3)]).unwrap();
        assert!(!left.favorites.contains(&key(1)) && !left.favorites.contains(&key(2)));
        assert!(left.unacceptable.contains(&key(1)) && !left.unacceptable.contains(&key(3)));
        assert_eq!(left.favorites.len() + left.unacceptable.len(), 2 * MAX_GAMES - 3);
        let written = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert_eq!(service.forget(&[key(1)], &["absent".into()]).unwrap(), left);
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), written);
    }

    /// A file of an older launcher names the curators a game's author
    /// advised: it is read, and the next save drops the key.
    #[test]
    fn the_advised_curators_of_an_older_file_are_read_and_dropped() {
        let root = tempfile::tempdir().unwrap();
        let service = PreferencesService::new(root.path()).unwrap();
        let path = root.path().join("state/preferences.json");
        let old = format!(
            r#"{{"schemaVersion":1,"favorites":[],"advised":["{}"]}}"#,
            "c0".repeat(32)
        );
        std::fs::write(&path, old).unwrap();
        service.set_favorite("first-game", true).unwrap();
        let kept = std::fs::read_to_string(&path).unwrap();
        assert!(kept.contains("first-game") && !kept.contains("advised"));
    }

    #[test]
    fn legacy_hidden_hints_and_explorer_fields_are_ignored_and_dropped() {
        let root = tempfile::tempdir().unwrap();
        let service = PreferencesService::new(root.path()).unwrap();
        let path = root.path().join("state/preferences.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"schemaVersion":1,"favorites":[],"hiddenHints":["Not A Name","wallet-balance"],"explorerAgreed":true}"#,
        )
        .unwrap();
        assert!(service.status().unwrap().favorites.is_empty());
        service.set_favorite("first-game", true).unwrap();
        let kept = std::fs::read_to_string(&path).unwrap();
        assert!(kept.contains("first-game"));
        assert!(!kept.contains("hiddenHints") && !kept.contains("explorerAgreed"));
    }

    #[test]
    fn library_folders_and_the_install_choice_survive_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let default = root.path().join("app").join("library");
        let (games, more) = (root.path().join("Games"), root.path().join("More"));
        let service = PreferencesService::new(root.path()).unwrap();
        let fresh = service.status().unwrap();
        assert!(fresh.libraries.is_empty() && fresh.install_library.is_none());
        service.add_library(&games, &default).unwrap();
        // The same folder in another case, and the default one, change nothing.
        let upper = PathBuf::from(games.to_string_lossy().to_uppercase());
        assert_eq!(service.add_library(&upper, &default).unwrap().libraries, [games.clone()]);
        service.add_library(&default, &default).unwrap();
        // One library inside another is refused.
        assert!(service.add_library(&games.join("inner"), &default).is_err());
        assert!(service.add_library(&default.join("inner"), &default).is_err());
        service.add_library(&more, &default).unwrap();
        // Only a listed library can take the new games.
        service.set_install_library(Some(&root.path().join("Other"))).unwrap();
        assert_eq!(service.status().unwrap().install_library, None);
        service.set_install_library(Some(&more)).unwrap();
        drop(service);
        let restarted = PreferencesService::new(root.path()).unwrap();
        let saved = restarted.status().unwrap();
        assert_eq!(saved.libraries, [games.clone(), more.clone()]);
        assert_eq!(saved.install_library, Some(more.clone()));
        assert_eq!(saved_libraries(root.path()), [games.clone(), more.clone()]);
        // Removing the chosen library sends new games to the default one.
        let saved = restarted.remove_library(&more).unwrap();
        assert_eq!((saved.libraries, saved.install_library), (vec![games], None));
        // A file that names a library not in its list is not taken.
        let path = root.path().join("state/preferences.json");
        std::fs::write(&path, r#"{"schemaVersion":1,"favorites":[],"installLibrary":"D:\\X"}"#)
            .unwrap();
        assert!(restarted.status().is_err());
    }

    #[test]
    fn network_limits_survive_a_restart_next_to_favorites() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("state/preferences.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // A file written before the limits existed still reads as unlimited.
        std::fs::write(&path, r#"{"schemaVersion":1,"favorites":["first-game"]}"#).unwrap();
        let service = PreferencesService::new(root.path()).unwrap();
        assert_eq!(service.status().unwrap().download_bytes_per_second, 0);
        assert_eq!(service.status().unwrap().sharing, None, "never switched");
        assert!(service.status().unwrap().launcher_auto_update, "on by default");
        assert!(service.set_network_limits(5 << 20, 5 << 20).is_err());
        service.set_network_limits(5 << 20, 10 << 20).unwrap();
        service.set_sharing(true).unwrap();
        service.set_launcher_auto_update(false).unwrap();
        drop(service);
        let restarted = PreferencesService::new(root.path())
            .unwrap()
            .status()
            .unwrap();
        assert_eq!(restarted.download_bytes_per_second, 5 << 20);
        assert_eq!(restarted.upload_bytes_per_second, 10 << 20);
        assert_eq!(restarted.favorites.len(), 1);
        assert_eq!(restarted.sharing, Some(true));
        assert!(!restarted.launcher_auto_update);
        let service = PreferencesService::new(root.path()).unwrap();
        service.set_launcher_auto_update(true).unwrap();
        assert!(service.status().unwrap().launcher_auto_update);
        service.set_sharing(false).unwrap();
        assert_eq!(service.status().unwrap().sharing, Some(false));
    }

    #[test]
    fn own_dht_nodes_are_validated_bounded_and_survive_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let service = PreferencesService::new(root.path()).unwrap();
        let lines = |lines: &[&str]| {
            lines
                .iter()
                .map(|line| line.to_string())
                .collect::<Vec<_>>()
        };
        assert!(service.status().unwrap().dht_nodes.is_empty());
        let saved = service
            .set_dht_nodes(&lines(&[
                " Router.Example:6881 ",
                "",
                "192.0.2.7:6881",
                "[2001:DB8::7]:6881",
                "router.example:6881",
            ]))
            .unwrap();
        let nodes = lines(&[
            "router.example:6881",
            "192.0.2.7:6881",
            "[2001:db8::7]:6881",
        ]);
        assert_eq!(saved.dht_nodes, nodes);
        for refused in [
            "router.example",
            "router.example:0",
            "router.example:65536",
            "udp://router.example:6881",
            "router example:6881",
            "2001:db8::7:6881",
            "user@router.example:6881",
            "router.example:6881/path",
            "[2001:db8::7]",
        ] {
            let error = service.set_dht_nodes(&lines(&["192.0.2.8:1", refused]));
            assert!(error.is_err(), "{refused:?}");
        }
        let long = format!("{}.example:6881", "a".repeat(64));
        assert!(service.set_dht_nodes(&[long]).is_err());
        let many = |count: usize| {
            (0..count)
                .map(|n| format!("192.0.2.{n}:6881"))
                .collect::<Vec<_>>()
        };
        assert!(service.set_dht_nodes(&many(MAX_DHT_NODES + 1)).is_err());
        // A refused list changes nothing.
        assert_eq!(service.status().unwrap().dht_nodes, nodes);
        drop(service);
        let service = PreferencesService::new(root.path()).unwrap();
        assert_eq!(service.status().unwrap().dht_nodes, nodes);
        service.set_favorite("first-game", true).unwrap();
        let full = service.set_dht_nodes(&many(MAX_DHT_NODES)).unwrap();
        assert_eq!(full.dht_nodes.len(), MAX_DHT_NODES);
        assert_eq!(full.favorites.len(), 1);
        // An empty field removes the nodes, and the key from the file.
        assert!(service.set_dht_nodes(&[]).unwrap().dht_nodes.is_empty());
        let file = std::fs::read_to_string(root.path().join("state/preferences.json")).unwrap();
        assert!(!file.contains("dhtNodes"), "{file}");
        // A file edited by hand is not trusted either.
        let edited = file.replacen('{', r#"{"dhtNodes":["not a node"],"#, 1);
        std::fs::write(root.path().join("state/preferences.json"), edited).unwrap();
        assert!(service.status().is_err());
    }

    #[test]
    fn own_relays_are_validated_bounded_and_survive_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let service = PreferencesService::new(root.path()).unwrap();
        let lines = |lines: &[&str]| {
            lines
                .iter()
                .map(|line| line.to_string())
                .collect::<Vec<_>>()
        };
        assert!(service.status().unwrap().relays.is_empty());
        let saved = service
            .set_relays(&lines(&[
                " https://Relay.Example ",
                "",
                "https://relay.example:8443/",
                "https://192.0.2.7",
                "https://relay.example",
            ]))
            .unwrap();
        let relays = lines(&[
            "https://relay.example",
            "https://relay.example:8443/",
            "https://192.0.2.7",
        ]);
        assert_eq!(saved.relays, relays);
        for refused in [
            "relay.example",
            "http://relay.example",
            "wss://relay.example",
            "https://",
            "https://relay example",
            "https://relay.example/path",
            "https://user@relay.example",
            "https://relay.example:0",
        ] {
            let error = service.set_relays(&lines(&["https://192.0.2.8", refused]));
            assert!(error.is_err(), "{refused:?}");
        }
        let many = |count: usize| {
            (0..count)
                .map(|n| format!("https://relay{n}.example"))
                .collect::<Vec<_>>()
        };
        assert!(service.set_relays(&many(MAX_OWN_RELAYS + 1)).is_err());
        // A refused list changes nothing.
        assert_eq!(service.status().unwrap().relays, relays);
        drop(service);
        let service = PreferencesService::new(root.path()).unwrap();
        assert_eq!(service.status().unwrap().relays, relays);
        // The DHT nodes and the relays do not touch each other.
        service.set_dht_nodes(&lines(&["192.0.2.7:6881"])).unwrap();
        let full = service.set_relays(&many(MAX_OWN_RELAYS)).unwrap();
        assert_eq!(full.relays.len(), MAX_OWN_RELAYS);
        assert_eq!(full.dht_nodes.len(), 1);
        // Every saved relay is one the role accepts at its start.
        let network = dodged_ipc::NetworkOptions {
            relays: full.relays,
            ..Default::default()
        };
        network.validate().unwrap();
        // An empty field removes the relays, and the key from the file.
        assert!(service.set_relays(&[]).unwrap().relays.is_empty());
        let file = std::fs::read_to_string(root.path().join("state/preferences.json")).unwrap();
        assert!(!file.contains("relays"), "{file}");
        // A file edited by hand is not trusted either.
        let edited = file.replacen('{', r#"{"relays":["http://relay.example"],"#, 1);
        std::fs::write(root.path().join("state/preferences.json"), edited).unwrap();
        assert!(service.status().is_err());
    }

    #[test]
    fn separate_instances_preserve_other_entries_and_retries_are_idempotent() {
        let root = tempfile::tempdir().unwrap();
        let first = PreferencesService::new(root.path()).unwrap();
        let second = PreferencesService::new(root.path()).unwrap();
        first.set_favorite("first-game", true).unwrap();
        second.set_favorite("second-game", true).unwrap();
        first.set_favorite("first-game", true).unwrap();
        assert_eq!(second.status().unwrap().favorites.len(), 2);
        second.set_favorite("second-game", false).unwrap();
        second.set_favorite("second-game", false).unwrap();
        assert_eq!(
            first.status().unwrap().favorites,
            BTreeSet::from(["first-game".to_owned()])
        );
    }

    #[test]
    fn consent_is_asked_once_and_again_only_for_a_wider_release() {
        let root = tempfile::tempdir().unwrap();
        let service = PreferencesService::new(root.path()).unwrap();
        let game = "ab".repeat(32);
        let internet = Permissions {
            internet: true,
            ..Permissions::default()
        };
        let none = Permissions::default();
        // The first launch asks, even without flags (the sandbox warning).
        assert!(service.needs_consent(&game, &none).unwrap());
        service
            .set_consent(&game, &"01".repeat(32), internet)
            .unwrap();
        drop(service);
        let service = PreferencesService::new(root.path()).unwrap();
        assert!(!service.needs_consent(&game, &internet).unwrap());
        // A release that narrows its rights launches without a question...
        assert!(!service.needs_consent(&game, &none).unwrap());
        // ...one that widens them waits for a new consent.
        let wider = Permissions {
            clipboard: true,
            ..internet
        };
        assert!(service.needs_consent(&game, &wider).unwrap());
        assert!(service.needs_consent(&"cd".repeat(32), &none).unwrap());
        service.set_consent(&game, &"02".repeat(32), wider).unwrap();
        assert!(!service.needs_consent(&game, &wider).unwrap());
        // Favorites and consents share the file without losing each other.
        service.set_favorite("first-game", true).unwrap();
        assert!(!service.needs_consent(&game, &internet).unwrap());
        // Withdrawn: the same release asks again; the favorites stay.
        assert!(service.has_consent(&game).unwrap());
        assert!(service.withdraw_consent(&game).unwrap());
        assert!(!service.has_consent(&game).unwrap());
        assert!(service.needs_consent(&game, &none).unwrap());
        assert!(!service.withdraw_consent(&game).unwrap());
        assert_eq!(service.status().unwrap().favorites.len(), 1);
        assert!(service
            .set_consent("../game", &"02".repeat(32), none)
            .is_err());
    }

    #[test]
    fn unreadable_or_unsupported_preferences_are_never_replaced_with_defaults() {
        let root = tempfile::tempdir().unwrap();
        let service = PreferencesService::new(root.path()).unwrap();
        let path = root.path().join("state/preferences.json");
        for content in [
            "broken",
            r#"{"schemaVersion":2,"favorites":[]}"#,
            r#"{"schemaVersion":1,"favorites":["../invalid"]}"#,
        ] {
            std::fs::write(&path, content).unwrap();
            assert!(service.status().is_err());
            assert!(service.set_favorite("new-game", true).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
        }
    }

    #[test]
    fn launched_games_persist_idempotently_and_reject_invalid_keys() {
        let root = tempfile::tempdir().unwrap();
        let service = PreferencesService::new(root.path()).unwrap();
        let game = "ab".repeat(32);
        assert!(service.record_launched(&game).unwrap());
        assert!(!service.record_launched(&game).unwrap());
        assert!(service.record_launched("not-hex").is_err());
        assert!(service.status().unwrap().launched.contains(&game));
        // Forgetting a favorite or mark keeps the durable launch record intact.
        service.set_favorite(&game, true).unwrap();
        service.forget(&[game.clone()], &[]).unwrap();
        assert!(service.status().unwrap().launched.contains(&game));
    }
}
