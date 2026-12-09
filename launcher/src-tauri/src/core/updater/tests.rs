//! Tests of the updater, by theme in `tests/`: the shared constants and
//! helpers are here. A [`Stand`] is an updater over a temporary install
//! folder whose proven reads and native windows the test sets; the rule
//! tests call `offer` directly on [`Facts`].

use super::builds::{compare, date, journal, own, record, FileState, MAX_BUILDS};
use super::flags::LAUNCHER;
use super::install::*;
use super::offer::*;
use super::pass::*;
use super::steps::{states, Base, Known, State};
use super::support::{self, Developer};
use super::view::*;
use crate::authenticode::*;
use crate::freshness::{unix_now, LAUNCHER_PROOF};
use crate::releases::tests::record as game_record;
use crate::releases::Read;
use crate::sources::flags::{analyse, Flag, MAX_FLAGS};
use crate::sources::history::Stats;
use anyhow::{Context, Result};
use dodged_net::tree::object_path;
use dodged_package::diff::{Blob, Change, Tree};
use dodged_package::{Hash, Manifest, Package, PackageFile};
use dodged_sdk_proto::ids::GameKey;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

mod auto;
mod builds;
mod developer;
mod history;
mod install;
mod journal;
mod rule;
mod sources;
mod testnet;

/// The block time a release of the rule tests is published at.
const T0: u32 = 1_800_000_000;

/// The `manifestHash` of the current release of `R` in the rule tests.
const M: Hash = [7; 32];

/// Another `manifestHash`: an earlier or a later release of `R`.
const N: Hash = [8; 32];

/// The launcher record of the rule tests and the own record of `stand()`
/// (record №4).
const R: GameKey = GameKey([4; 32]);

const DAY: u32 = 24 * 3600;

/// The current release of record `R` in the rule tests.
const RELEASE: u32 = 2;

fn read(manifest: Hash, release_id: u32, activation: u32, at: u32) -> Read {
    Read {
        game_id: 4,
        record: game_record(manifest, release_id, activation),
        at,
    }
}

fn source(path: &str) -> PackageFile {
    PackageFile {
        path: path.to_owned(),
        size: 1,
        blake3: [1; 32],
    }
}

/// The facts of the rule for the own record with matching embedded developer
/// keys, matching support file, and all sources on disk.
fn own_facts<'a>(dev: &'a Developer, built: Option<bool>, now: u64) -> Facts<'a> {
    Facts {
        older: false,
        failed: false,
        built,
        own: true,
        developer: Some(dev),
        listing: &same_listing,
        sources_here: &all_here,
        now,
    }
}

fn same_listing() -> Option<bool> {
    Some(true)
}

fn other_listing() -> Option<bool> {
    Some(false)
}

fn no_listing() -> Option<bool> {
    None
}

fn all_here() -> bool {
    true
}

fn none_here() -> bool {
    false
}

const FIXTURE_EXE: &[u8] = include_bytes!("testnet/dodged.exe");

fn seal(objects: &Path, bytes: &[u8]) -> Hash {
    let hash = *blake3::hash(bytes).as_bytes();
    std::fs::create_dir_all(objects).unwrap();
    std::fs::write(object_path(objects, &hash), bytes).unwrap();
    hash
}

/// `content.json` of files `(path, bytes)`, sealed with its files.
fn tree(objects: &Path, files: &[(&str, &[u8])]) -> (Hash, usize) {
    let listed: Vec<String> = files
        .iter()
        .map(|(path, bytes)| {
            let hash = seal(objects, bytes);
            format!(
                r#"{{"path":"{path}","size":{},"blake3":"{}"}}"#,
                bytes.len(),
                hex::encode(hash)
            )
        })
        .collect();
    let content = format!(r#"{{"files":[{}],"packs":[]}}"#, listed.join(","));
    (seal(objects, content.as_bytes()), content.len())
}

/// A launcher release of one EXE and its sources (including the build's
/// `support.json`) for `key`, sealed in `objects` the way the role leaves
/// fetched objects: its manifestHash.
fn release(objects: &Path, key: GameKey, exe: &[u8], version: &str, kind: &str) -> Hash {
    release_of(objects, key, &[("bin/dodged.exe", exe)], version, kind)
}

/// The same of all the `files` of the release, `bin/dodged.exe` among
/// them.
fn release_of(
    objects: &Path,
    key: GameKey,
    files: &[(&str, &[u8])],
    version: &str,
    kind: &str,
) -> Hash {
    let sources: &[(&str, &[u8])] = &[
        ("Cargo.toml", b"[package]".as_slice()),
        ("src/main.rs", version.as_bytes()),
        (support::PATH, support::BYTES),
    ];
    release_sourced(objects, key, files, sources, version, kind)
}

/// The same with the sources `sources`.
fn release_sourced(
    objects: &Path,
    key: GameKey,
    files: &[(&str, &[u8])],
    sources: &[(&str, &[u8])],
    version: &str,
    kind: &str,
) -> Hash {
    let (content, content_size) = tree(objects, files);
    let (source, source_size) = tree(objects, sources);
    let manifest = format!(
        r#"{{"format":3,"kind":"{kind}","gameKey":"{}","version":"{version}","requires":["native-windows-x64/1"],"permissions":{{}},"page":{{"title":"Официальный DODGED"}},"payload":{{"entrypoint":"bin/dodged.exe","content":{{"blake3":"{}","size":{content_size}}},"source":{{"blake3":"{}","size":{source_size}}}}}}}"#,
        key.to_hex(),
        hex::encode(content),
        hex::encode(source),
    );
    seal(objects, manifest.as_bytes())
}

type Shared<T> = Arc<Mutex<T>>;

/// A stand: an [`Updater`] over a temporary install folder and object
/// store, whose proven reads the test sets.
struct Stand {
    updater: Updater,
    dir: tempfile::TempDir,
    records: Shared<BTreeMap<GameKey, Read>>,
    /// What the last pass shared: roots and objects.
    shared: Shared<(BTreeSet<Hash>, BTreeSet<Hash>)>,
    /// The objects the passes asked the role to remove.
    removed: Shared<Vec<Hash>>,
    /// Where the passes put the current release of the own record.
    showcase: crate::catalog::Showcase,
}

/// A stand whose build's own record is `R` (record №4) with the canonical
/// developer keys of the test records (`developer()`).
fn stand() -> Stand {
    stand_with(Some(R), Some(developer()))
}

/// A stand whose build's own record is `own` with the developer keys
/// `developer`.
fn stand_with(own: Option<GameKey>, developer: Option<Developer>) -> Stand {
    let dir = tempfile::tempdir().unwrap();
    let install = dir.path().join("DODGED");
    std::fs::create_dir_all(&install).unwrap();
    std::fs::write(install.join("dodged.exe"), b"the running launcher").unwrap();
    let records: Shared<BTreeMap<GameKey, Read>> = Arc::default();
    let shared: Shared<(BTreeSet<Hash>, BTreeSet<Hash>)> = Arc::default();
    let removed: Shared<Vec<Hash>> = Arc::default();
    let r = records.clone();
    let (sh, rm) = (shared.clone(), removed.clone());
    let showcase = crate::catalog::Showcase::new(crate::delivery::Delivery::default());
    let shown = showcase.clone();
    let book: Shared<BTreeMap<GameKey, crate::releases::Named>> = Arc::default();
    let noted = book.clone();
    let updater = Updater::new(Source {
        own,
        developer,
        shown: Box::new(move |record, root, manifest| {
            shown.launcher_release(record, root, manifest)
        }),
        // The book of releases, as `Updater::launcher` notes each read.
        reads: Box::new(move |key| {
            let read = r
                .lock()
                .unwrap()
                .get(&key)
                .cloned()
                .context("no such record")?;
            let mut book = noted.lock().unwrap();
            book.entry(key).or_default().extend(read.named());
            Ok(read)
        }),
        named: Box::new(move |key| book.lock().unwrap().get(&key).cloned().unwrap_or_default()),
        objects: dir.path().join("objects"),
        fetch: Box::new(|_, _, _, _| Err("no network in tests".into())),
        seed: Box::new(move |roots, objects| *sh.lock().unwrap() = (roots, objects)),
        remove: Box::new(move |objects| {
            rm.lock().unwrap().extend(objects);
            objects.to_vec()
        }),
        sources: dir.path().join("launcher-sources.json"),
        install: Some(InstallPlace {
            dir: install,
            exe: "dodged.exe".into(),
        }),
        journal: dir.path().join("state"),
        version: "0.0.0",
        builds: dir.path().join("builds.json"),
    });
    Stand {
        updater,
        dir,
        records,
        shared,
        removed,
        showcase,
    }
}

impl Stand {
    fn objects(&self) -> PathBuf {
        self.dir.path().join("objects")
    }

    /// Record `key` (number `game_id`) names `manifest` as release
    /// `release_id`, published `age` seconds before a fresh proof block.
    fn publish(&self, key: GameKey, game_id: u64, manifest: Hash, release_id: u32, age: u32) {
        let at = unix_now() as u32;
        self.records.lock().unwrap().insert(
            key,
            Read {
                game_id,
                record: game_record(manifest, release_id, at - age),
                at,
            },
        );
    }

    fn freeze(&self, key: GameKey, frozen: bool) {
        self.records
            .lock()
            .unwrap()
            .get_mut(&key)
            .unwrap()
            .record
            .frozen = frozen;
    }

    fn install(&self) -> Install {
        self.updater.install().unwrap().unwrap()
    }
}

/// Launcher record №7 of U1 (`contracts/.deploy/open-1-testnet.json`,
/// `launcherFixture`; U2 — `launcherFixtureU2`): its release of U2 is a
/// small test EXE with its one-file source tree, not a launcher.
const TESTNET_RECORD: &str = "9342a7940bba8922582ed872336060d4b4ec3d785994a0efce9463678178f4a2";

fn blobs(files: &[(&str, &[u8])]) -> Tree {
    files
        .iter()
        .map(|(path, bytes)| (path.to_string(), Blob::whole(bytes.to_vec())))
        .collect()
}

/// One flag as (fact, name, was, now).
type FlagFact<'a> = (&'a str, Option<&'a str>, Option<&'a str>, Option<&'a str>);

/// The flags of kind `kind` as [`FlagFact`]s.
fn facts_of<'a>(flags: &'a [Flag], kind: &str) -> Vec<FlagFact<'a>> {
    flags
        .iter()
        .filter(|flag| flag.kind == kind)
        .map(|f| {
            (
                f.fact,
                f.name.as_deref(),
                f.was.as_deref(),
                f.now.as_deref(),
            )
        })
        .collect()
}

/// The listing of a source tree, sealed: the first file is an object of its
/// own, the others lie in one pack (paths in order).
fn source_tree(objects: &Path, files: &[(&str, &[u8])]) -> (Hash, usize) {
    let mut pack = Vec::new();
    let listed: Vec<String> = files
        .iter()
        .enumerate()
        .map(|(index, (path, bytes))| {
            let in_pack = if index == 0 {
                seal(objects, bytes);
                ""
            } else {
                pack.extend_from_slice(bytes);
                r#","pack":0"#
            };
            format!(
                r#"{{"path":"{path}","size":{},"blake3":"{}"{in_pack}}}"#,
                bytes.len(),
                blake3::hash(bytes).to_hex()
            )
        })
        .collect();
    let packs = if pack.is_empty() {
        String::new()
    } else {
        let hash = seal(objects, &pack);
        format!(
            r#"{{"size":{},"blake3":"{}"}}"#,
            pack.len(),
            hex::encode(hash)
        )
    };
    let content = format!(r#"{{"files":[{}],"packs":[{packs}]}}"#, listed.join(","));
    (seal(objects, content.as_bytes()), content.len())
}

/// A launcher release of the fixture EXE with `sources`, a step upon
/// `parent`: its manifestHash.
fn step_release(
    objects: &Path,
    key: GameKey,
    version: &str,
    parent: Option<Hash>,
    sources: &[(&str, &[u8])],
) -> Hash {
    let (content, content_size) = tree(objects, &[("bin/dodged.exe", FIXTURE_EXE)]);
    let (source, source_size) = source_tree(objects, sources);
    let parent = parent.map_or(String::new(), |parent| {
        format!(r#","parent":"{}""#, hex::encode(parent))
    });
    let manifest = format!(
        r#"{{"format":3,"kind":"launcher","gameKey":"{}","version":"{version}","requires":["native-windows-x64/1"],"permissions":{{}},"page":{{"title":"DODGED"}},"payload":{{"entrypoint":"bin/dodged.exe","content":{{"blake3":"{}","size":{content_size}}},"source":{{"blake3":"{}","size":{source_size}}}{parent}}}}}"#,
        key.to_hex(),
        hex::encode(content),
        hex::encode(source),
    );
    seal(objects, manifest.as_bytes())
}

const SOURCES_1: &[(&str, &[u8])] = &[
    ("README.md", b"hello\n"),
    ("launcher/src/a.rs", b"one\ntwo\nthree\n"),
    ("launcher/src/b.rs", b"kept\n"),
    (support::PATH, support::BYTES),
];

const SOURCES_2: &[(&str, &[u8])] = &[
    ("README.md", b"hello\n"),
    ("launcher/crates/dodged-wallet/src/lib.rs", b"fn key() {}\n"),
    ("launcher/src/a.rs", b"one\n2\nthree\nfour\n"),
    ("launcher/src/b.rs", b"kept\n"),
    (support::PATH, support::BYTES),
];

impl Stand {
    /// Release `release_id` of record `key` is `manifest`, past its hold;
    /// installed and switched to.
    fn run(&self, key: GameKey, manifest: Hash, release_id: u32) -> Result<()> {
        self.publish(key, 4, manifest, release_id, HOLD);
        self.updater.install_checked(key)?;
        self.updater.restart_checked()?;
        Ok(())
    }
}

/// A folder with `files` in it.
fn folder(dir: &Path, files: &[(&str, &[u8])]) -> PathBuf {
    for (path, bytes) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    dir.to_owned()
}

fn listed(path: &str, bytes: &[u8]) -> PackageFile {
    PackageFile {
        size: bytes.len() as u64,
        blake3: *blake3::hash(bytes).as_bytes(),
        ..source(path)
    }
}

fn key_of(n: u8) -> tonlib_core::TonAddress {
    tonlib_core::TonAddress::new(0, tonlib_core::TonHash::from([n; 32]))
}

/// The embedded developer keys matching the test records (`releases::tests::record`:
/// publisher 1, guardian 2).
fn developer() -> Developer {
    Developer {
        publisher: key_of(1),
        guardian: key_of(2),
    }
}

/// A release of `R` with custom `sources`.
fn dev_release(s: &Stand, sources: &[(&str, &[u8])]) -> Hash {
    let files: &[(&str, &[u8])] = &[("bin/dodged.exe", FIXTURE_EXE)];
    release_sourced(&s.objects(), R, files, sources, "dev", "launcher")
}
