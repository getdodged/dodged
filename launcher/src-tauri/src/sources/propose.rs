//! «Предложить изменение» on the side of the sources
//! (docs/source-changes-design.md §3, §7, §9а): the working folder packed
//! by the packer of a release — its text, without the paths of its
//! `.gitignore` — checked against the limits every receiver keeps, and the
//! objects the base does not hold laid out in the role's store. The window,
//! the signature and the journal of own offers are `core/propose.rs`; this
//! layer sees neither the key nor the wallet.

use super::commands::{store_of, OBJECT_LIMIT};
use super::folder;
use super::history::{listing_changes, paths_changed, Kind};
use crate::catalog::Showcase;
use crate::delivery::Delivery;
use anyhow::{ensure, Context, Result};
use dodged_net::{tree, PackStore};
use dodged_package::diff::MAX_DIFF_FILES;
use dodged_package::{Content, Hash};
use dodged_sdk_proto::change::Source;
use dodged_sdk_proto::ids::GameKey;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// New bytes of an offer: what a receiver opens at most (§9а.5).
pub const MAX_NEW_BYTES: u64 = 64 << 20;
/// What a folder over the limits most likely holds (§7).
const BUILD_FILES: &str = "в папке, похоже, файлы сборки: добавьте их в .gitignore";

/// An offer made from a working folder, before its window.
pub struct Prepared {
    pub folder: PathBuf,
    /// True when the base release is a launcher (`Kind::Launcher`).
    pub launcher: bool,
    /// The base release: its `manifestHash`.
    pub parent: Hash,
    /// The listing of the proposed tree, as the offer names it.
    pub source: Source,
    pub changed: usize,
    pub added: Vec<String>,
    pub removed: usize,
    listing: Content,
    bytes: Vec<u8>,
    /// The objects of the base: whoever seeds it gives them.
    base: BTreeSet<Hash>,
}

/// The key of an offer: the BLAKE3 of its listing, 64 hex. A page shows
/// its first 8.
pub fn id(source: &Source) -> String {
    hex::encode(source.blake3)
}

/// The offer of the working folder of `game` against its base.
pub fn prepare(showcase: &Showcase, delivery: &Delivery, game: GameKey) -> Result<Prepared> {
    let state = dodged_core::Paths::state_dir()?;
    let (path, named) = folder::working(&state, game).context("рабочей папки нет")?;
    named.resolved(&path)?;
    let base = named.base()?;
    let base = store_of(showcase, delivery, None, OBJECT_LIMIT, |store| {
        folder::tip(store, &base)
    })?;
    let launcher = base.parsed.kind == dodged_package::Kind::Launcher;
    prepare_in(&path, &base.source, base.manifest, launcher)
}

/// [`prepare`] of `folder` against the listing `base` of release `parent`.
pub fn prepare_in(folder: &Path, base: &Content, parent: Hash, launcher: bool) -> Result<Prepared> {
    let bytes = if launcher {
        dodged_net::package::author_launcher_sources(folder)?.content
    } else {
        dodged_net::package::author_game_sources(folder)?
            .authored
            .content
    };
    let listing = Content::decode(&bytes)?;
    let changed = paths_changed(Some(base), &listing);
    ensure!(!changed.is_empty(), "изменений нет: предлагать нечего");
    let packed = tree::packed(base)?;
    let base_objects: BTreeSet<Hash> = (0..base.files.len())
        .filter_map(|index| tree::holder(base, &packed, index))
        .map(|(object, _)| object.blake3)
        .collect();
    let (files, new_bytes) = size(base, &listing, |hash| base_objects.contains(hash))?;
    ensure!(
        files <= MAX_DIFF_FILES,
        "изменено файлов: {files}, больше {MAX_DIFF_FILES} — {BUILD_FILES}"
    );
    ensure!(
        new_bytes <= MAX_NEW_BYTES,
        "новых данных больше {} МиБ — {BUILD_FILES}",
        MAX_NEW_BYTES >> 20
    );
    let count = |kind| changed.iter().filter(|(_, k)| *k == kind).count();
    Ok(Prepared {
        folder: folder.to_owned(),
        launcher,
        parent,
        source: Source {
            blake3: *blake3::hash(&bytes).as_bytes(),
            size: bytes.len() as u64,
        },
        changed: count(Kind::Changed),
        added: (changed.iter())
            .filter(|(_, kind)| *kind == Kind::Added)
            .map(|(path, _)| path.clone())
            .collect(),
        removed: count(Kind::Removed),
        listing,
        bytes,
        base: base_objects,
    })
}

/// What a receiver counts against its limits (§9а.5), from the listings
/// alone: the paths `listing` changed against `parent`, of both sides, and
/// the new bytes — of its new files or of the objects of the changed files
/// of both sides `have` does not hold, whichever is more: a pack comes
/// whole for one file of it. The offerer counts against the objects of its
/// base, a receiver against its disk.
pub fn size(
    parent: &Content,
    listing: &Content,
    have: impl Fn(&Hash) -> bool,
) -> Result<(usize, u64)> {
    let changes = listing_changes(Some(parent), listing);
    let paths: BTreeSet<&str> = (changes.old.iter().map(|&i| &parent.files[i]))
        .chain(changes.new.iter().map(|&i| &listing.files[i]))
        .map(|file| file.path.as_str())
        .collect();
    let fresh: u64 = changes.new.iter().map(|&i| listing.files[i].size).sum();
    let (packed_parent, packed) = (tree::packed(parent)?, tree::packed(listing)?);
    let theirs = (changes.new.iter()).filter_map(|&i| tree::holder(listing, &packed, i));
    let base = (changes.old.iter()).filter_map(|&i| tree::holder(parent, &packed_parent, i));
    let objects: BTreeMap<Hash, u64> = (theirs.chain(base))
        .map(|(object, _)| object)
        .filter(|object| !have(&object.blake3))
        .map(|object| (object.blake3, object.size))
        .collect();
    Ok((paths.len(), fresh.max(objects.values().sum())))
}

impl Prepared {
    /// What the offer needs in the role's store: its listing and the
    /// objects of its tree the base does not hold.
    pub fn objects(&self) -> Result<BTreeSet<Hash>> {
        let packed = tree::packed(&self.listing)?;
        let mut objects: BTreeSet<Hash> = (0..self.listing.files.len())
            .filter_map(|index| tree::holder(&self.listing, &packed, index))
            .map(|(object, _)| object.blake3)
            .filter(|hash| !self.base.contains(hash))
            .collect();
        objects.insert(self.source.blake3);
        Ok(objects)
    }
}

/// [`Prepared::objects`] in the role's store: the role checks and serves
/// them. Answers them.
pub fn stage(delivery: &Delivery, prepared: &Prepared) -> Result<BTreeSet<Hash>, String> {
    let lay_out = |staging: &Path| lay_out(staging, prepared).map_err(crate::work::text);
    delivery.seed_release(lay_out, |_| {})
}

/// [`Prepared::objects`] into the PackStore `staging`, from the files of the
/// folder, each checked against its BLAKE3.
fn lay_out(staging: &Path, prepared: &Prepared) -> Result<BTreeSet<Hash>> {
    let store = PackStore::open(staging)?;
    dodged_net::package::stage_tree(&store, &prepared.bytes, &prepared.folder, &prepared.base)
        .context("файлы папки не разложены для раздачи")?;
    prepared.objects()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder with `files` (path, text).
    fn folder(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = tree::join(dir.path(), path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    fn listing(dir: &Path) -> Content {
        let sources = dodged_net::package::author_game_sources(dir).unwrap();
        Content::decode(&sources.authored.content).unwrap()
    }

    const BASE: &[(&str, &str)] = &[
        ("src/main.rs", "fn main() {}\n"),
        ("src/old.rs", "// old\n"),
        ("README.md", "hello\n"),
        (".gitignore", "build/\n"),
    ];

    #[test]
    fn an_offer_counts_what_differs_from_its_base() {
        let base = folder(BASE);
        let work = folder(BASE);
        std::fs::write(work.path().join("src/main.rs"), "fn main() { go() }\n").unwrap();
        std::fs::remove_file(work.path().join("src/old.rs")).unwrap();
        std::fs::write(work.path().join("src/new.rs"), "fn go() {}\n").unwrap();
        std::fs::create_dir_all(work.path().join("build")).unwrap();
        std::fs::write(work.path().join("build/out.txt"), "ignored\n").unwrap();
        let made = prepare_in(work.path(), &listing(base.path()), [3; 32], false).unwrap();
        assert_eq!(
            (made.changed, made.added.as_slice(), made.removed),
            (1, ["src/new.rs".to_owned()].as_slice(), 1)
        );
        assert_eq!(made.parent, [3; 32]);
        assert_eq!(id(&made.source), hex::encode(made.source.blake3));

        // The same folder: nothing to offer.
        let same = prepare_in(base.path(), &listing(base.path()), [3; 32], false);
        assert!(same.err().unwrap().to_string().contains("изменений нет"));
    }

    /// What a merge left refuses an offer until the person resolves it:
    /// the markers gone, the file of `.dodged/theirs` removed.
    #[test]
    fn what_a_merge_left_refuses_an_offer() {
        let work = folder(BASE);
        let mut named = folder::Folder::new(-3, GameKey([1; 32]), &[3; 32]);
        named.conflicts = vec!["README.md".into()];
        named.theirs = vec!["scene.tscn".into()];
        std::fs::write(
            work.path().join("README.md"),
            "<<<<<<< mine\na\n=======\nb\n>>>>>>> release 7\n",
        )
        .unwrap();
        let aside = work.path().join(".dodged/theirs/scene.tscn");
        std::fs::create_dir_all(aside.parent().unwrap()).unwrap();
        std::fs::write(&aside, "theirs\n").unwrap();
        let checked =
            |named: &folder::Folder| named.resolved(work.path()).map_err(|e| e.to_string());
        assert!(checked(&named).unwrap_err().contains("метки конфликта"));
        std::fs::write(work.path().join("README.md"), "a\nb\n").unwrap();
        assert!(checked(&named).unwrap_err().contains(".dodged/theirs"));
        std::fs::remove_file(&aside).unwrap();
        assert!(checked(&named).is_ok());
    }

    /// One rule of source text: a large text file goes whole, a file that
    /// is not UTF-8 is left out as a binary one.
    #[test]
    fn the_limits_refuse_an_offer() {
        let base = folder(BASE);
        let base_listing = listing(base.path());
        let many = folder(BASE);
        for n in 0..=MAX_DIFF_FILES {
            std::fs::write(many.path().join(format!("gen{n}.txt")), "x\n").unwrap();
        }
        let refused = prepare_in(many.path(), &base_listing, [3; 32], false);
        assert!(refused.err().unwrap().to_string().contains(".gitignore"));

        let large = folder(BASE);
        let max = dodged_package::diff::MAX_TEXT_BYTES;
        let text = "x\n".repeat((max / 2 + 1) as usize);
        std::fs::write(large.path().join("big.txt"), text).unwrap();
        let made = prepare_in(large.path(), &base_listing, [3; 32], false).unwrap();
        assert_eq!(made.added, ["big.txt"]);

        let latin = folder(BASE);
        std::fs::write(latin.path().join("latin.txt"), b"caf\xe9\n").unwrap();
        let refused = prepare_in(latin.path(), &base_listing, [3; 32], false);
        assert!(refused.err().unwrap().to_string().contains("изменений нет"));
    }

    /// Only the listing and the objects the base lacks are laid out; an
    /// object the store beside the layout holds is not copied again.
    #[test]
    fn only_what_the_base_lacks_is_laid_out() {
        let base = folder(BASE);
        let work = folder(BASE);
        std::fs::write(work.path().join("src/new.rs"), "fn go() {}\n").unwrap();
        let made = prepare_in(work.path(), &listing(base.path()), [3; 32], false).unwrap();
        let store = tempfile::tempdir().unwrap();
        let staging = store.path().join(dodged_net::STAGING_DIR);
        let needed = lay_out(&staging, &made).unwrap();
        let laid: BTreeSet<Hash> = (std::fs::read_dir(&staging).unwrap())
            .filter_map(|entry| {
                let name = entry.ok()?.file_name().into_string().ok()?;
                hex::decode(name.strip_suffix(".pack")?)
                    .ok()?
                    .try_into()
                    .ok()
            })
            .collect();
        assert!(laid.contains(&made.source.blake3), "the listing");
        assert!(laid.len() > 1 && needed.is_disjoint(&made.base));
        assert_eq!(laid, needed);
        for hash in &laid {
            let bytes = std::fs::read(tree::object_path(&staging, hash)).unwrap();
            assert_eq!(blake3::hash(&bytes).as_bytes(), hash);
        }
    }

    /// Launcher offers keep binary assets (icons, fonts) from the working
    /// folder so accepting a PR never deletes untouched launcher binaries,
    /// while still honoring `.gitignore` for build output.
    #[test]
    fn launcher_offer_keeps_binary_assets_and_ignores_build_dir() {
        let base = folder(&[
            (".gitignore", "target/\n"),
            ("src/main.rs", "fn main() {}\n"),
        ]);
        std::fs::create_dir_all(base.path().join("icons")).unwrap();
        std::fs::write(base.path().join("icons/app.png"), b"\x89PNG\r\n\x1a\n\0icon").unwrap();
        let base_authored = dodged_net::package::author_launcher_sources(base.path()).unwrap();
        let base_listing = Content::decode(&base_authored.content).unwrap();

        let work = folder(&[
            (".gitignore", "target/\n"),
            ("src/main.rs", "fn main() { ok() }\n"),
        ]);
        std::fs::create_dir_all(work.path().join("icons")).unwrap();
        std::fs::write(work.path().join("icons/app.png"), b"\x89PNG\r\n\x1a\n\0icon").unwrap();
        std::fs::create_dir_all(work.path().join("target")).unwrap();
        std::fs::write(work.path().join("target/out.exe"), b"MZignored").unwrap();

        let made = prepare_in(work.path(), &base_listing, [3; 32], true).unwrap();
        assert!(made.launcher);
        assert_eq!((made.changed, made.added.len(), made.removed), (1, 0, 0));
        assert!(made.listing.files.iter().any(|f| f.path == "icons/app.png"));
        assert!(!made.listing.files.iter().any(|f| f.path.starts_with("target/")));
    }
}
