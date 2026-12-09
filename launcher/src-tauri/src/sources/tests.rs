use super::commands::tree_view;
use super::store::{Folder, Store};
use crate::releases::Named;
use anyhow::Result;
use dodged_net::tree;
use dodged_package::diff::Opaque;
use dodged_package::{Hash, Manifest, ObjectRef};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The sources of the fixture: `src/main.rs` is an object of its own, the
/// others lie in one pack; `empty` is in no object.
const FILES: &[(&str, &[u8])] = &[
    ("src/main.rs", b"fn main() {}\n"),
    ("README.md", b"hello\n\xe2\x80\xaeworld"),
    ("assets/logo.bin", b"\xff\xfe\x00\x01"),
    ("empty", b""),
];

fn seal(objects: &Path, bytes: &[u8]) -> ObjectRef {
    let blake3 = *blake3::hash(bytes).as_bytes();
    std::fs::create_dir_all(objects).unwrap();
    std::fs::write(tree::object_path(objects, &blake3), bytes).unwrap();
    ObjectRef {
        blake3,
        size: bytes.len() as u64,
    }
}

/// A release of a game with the sources [`FILES`], its objects sealed in
/// `network` (what the role would fetch): its root and manifest, the pack.
fn release(network: &Path) -> (Hash, Manifest, ObjectRef) {
    let mut pack = Vec::new();
    let listed: Vec<String> = (FILES.iter().enumerate())
        .map(|(index, (path, bytes))| {
            let in_pack = match index {
                0 => {
                    seal(network, bytes);
                    ""
                }
                _ if bytes.is_empty() => "",
                _ => {
                    pack.extend_from_slice(bytes);
                    r#","pack":0"#
                }
            };
            format!(
                r#"{{"path":"{path}","size":{},"blake3":"{}"{in_pack}}}"#,
                bytes.len(),
                blake3::hash(bytes).to_hex()
            )
        })
        .collect();
    let packed = seal(network, &pack);
    let listing = format!(
        r#"{{"files":[{}],"packs":[{{"size":{},"blake3":"{}"}}]}}"#,
        listed.join(","),
        packed.size,
        hex::encode(packed.blake3)
    );
    let source = seal(network, listing.as_bytes());
    let exe = seal(network, b"MZ game");
    let content = format!(
        r#"{{"files":[{{"path":"game.exe","size":{},"blake3":"{}"}}],"packs":[]}}"#,
        exe.size,
        hex::encode(exe.blake3)
    );
    let content = seal(network, content.as_bytes());
    let manifest = format!(
        r#"{{"format":3,"kind":"game","gameKey":"{}","version":"1","requires":["native-windows-x64/1"],"permissions":{{}},"page":{{"title":"Игра"}},"payload":{{"entrypoint":"game.exe","content":{{"blake3":"{}","size":{}}},"source":{{"blake3":"{}","size":{}}}}}}}"#,
        "11".repeat(32),
        hex::encode(content.blake3),
        content.size,
        hex::encode(source.blake3),
        source.size,
    );
    let root = seal(network, manifest.as_bytes()).blake3;
    let parsed = Manifest::decode_verified(&root, manifest.as_bytes()).unwrap();
    (root, parsed, packed)
}

/// A store over `objects` whose fetch copies an object from `network`, as
/// the role would; what was fetched and used is written down.
struct Stand {
    dir: tempfile::TempDir,
    fetched: Mutex<Vec<Hash>>,
    used: Mutex<Vec<(Hash, bool)>>,
}

impl Stand {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            fetched: Mutex::default(),
            used: Mutex::default(),
        }
    }

    fn network(&self) -> PathBuf {
        self.dir.path().join("network")
    }

    fn objects(&self) -> PathBuf {
        self.dir.path().join("objects")
    }

    fn with<T>(&self, work: impl FnOnce(&Store) -> T) -> T {
        let fetch = |hash: Hash, _, _, _| {
            self.fetched.lock().unwrap().push(hash);
            let from = tree::object_path(&self.network(), &hash);
            let to = tree::object_path(&self.objects(), &hash);
            std::fs::create_dir_all(to.parent().unwrap()).map_err(|e| e.to_string())?;
            std::fs::copy(from, to).map_err(|_| "нет раздающих".to_owned())?;
            Ok(())
        };
        let used = |object: &ObjectRef, fetched: bool| {
            self.used.lock().unwrap().push((object.blake3, fetched));
        };
        work(&Store {
            objects: &self.objects(),
            extra: &[],
            fetch: &fetch,
            used: &used,
            limit: Some(std::time::Duration::from_secs(1)),
        })
    }
}

fn folder(root: &Hash) -> Folder {
    let record = dodged_sdk_proto::ids::GameKey([0x11; 32]);
    Folder::new(dodged_sdk_proto::ids::TESTNET, record, root)
}

/// «Код»: the listing comes first, then a file fetches only the object it
/// lies in; the lines follow the limits of a diff; bytes that are not the
/// listed ones are refused.
#[test]
fn the_listing_and_one_file_are_read_and_checked() -> Result<()> {
    let s = Stand::new();
    let (root, manifest, pack) = release(&s.network());
    let source = manifest.source().unwrap();

    let listing = s.with(|store| store.listing(&root, &manifest))?;
    let view = tree_view(root, &listing);
    let paths: Vec<&str> = view.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        ["src/main.rs", "README.md", "assets/logo.bin", "empty"]
    );
    assert_eq!(view.bytes, 13 + 14 + 4);
    assert_eq!(view.release, hex::encode(root));
    assert_eq!(
        *s.fetched.lock().unwrap(),
        [source.blake3],
        "only the listing"
    );

    // A file in the pack: the pack alone is fetched, then entered.
    let readme = s.with(|store| store.text(&root, &listing, "README.md"))?;
    let texts: Vec<&str> = readme.lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(texts, ["hello", "\u{FFFD}world"]);
    assert_eq!(readme.lines[1].hidden, [0x202E]);
    assert!(readme.lines[1].no_newline);
    assert_eq!(readme.opaque, None);
    assert_eq!(*s.fetched.lock().unwrap(), [source.blake3, pack.blake3]);
    // The pack is there now: the next file of it is not fetched again.
    let logo = s.with(|store| store.text(&root, &listing, "assets/logo.bin"))?;
    assert_eq!((logo.opaque, logo.lines.len()), (Some(Opaque::Binary), 0));
    assert_eq!(logo.blake3, blake3::hash(FILES[2].1).to_hex().as_str());
    let empty = s.with(|store| store.text(&root, &listing, "empty"))?;
    assert!(empty.lines.is_empty() && empty.opaque.is_none());
    assert_eq!(s.fetched.lock().unwrap().len(), 2);
    assert_eq!(
        *s.used.lock().unwrap(),
        [
            (source.blake3, true),
            (pack.blake3, true),
            (pack.blake3, false)
        ]
    );
    assert!(s
        .with(|store| store.text(&root, &listing, "нет/такого"))
        .is_err());

    // Other bytes of the same length under the pack's name: refused.
    let mut forged = std::fs::read(tree::object_path(&s.objects(), &pack.blake3))?;
    forged[0] ^= 1;
    std::fs::write(tree::object_path(&s.objects(), &pack.blake3), &forged)?;
    let refused = s
        .with(|store| store.text(&root, &listing, "README.md"))
        .unwrap_err();
    assert!(format!("{refused:#}").contains("BLAKE3"), "{refused:#}");
    Ok(())
}

/// «Скачать в папку…»: into an empty folder itself, into a full one as a
/// new folder in it; `.dodged/` beside the files names the release, holds
/// the guide for an AI agent and is hidden from git; a forged object leaves nothing behind.
#[test]
fn the_sources_are_saved_with_their_folder_file() -> Result<()> {
    let s = Stand::new();
    let (root, manifest, pack) = release(&s.network());
    let listing = s.with(|store| store.listing(&root, &manifest))?;

    let empty = s.dir.path().join("empty");
    std::fs::create_dir_all(&empty)?;
    let saved =
        s.with(|store| store.save(&root, &listing, &empty, &folder(&root), &Named::new()))?;
    assert_eq!(
        (saved.folder.as_str(), saved.files),
        (empty.to_str().unwrap(), 4)
    );
    for (path, bytes) in FILES {
        assert_eq!(std::fs::read(tree::join(&empty, path))?, *bytes, "{path}");
    }
    let named: serde_json::Value =
        serde_json::from_slice(&std::fs::read(empty.join(".dodged/folder.json"))?)?;
    assert_eq!(
        named,
        serde_json::json!({
            "network": -3,
            "record": "11".repeat(32),
            "base": hex::encode(root),
            "conflicts": [],
        })
    );
    assert_eq!(std::fs::read(empty.join(".dodged/.gitignore"))?, b"*\n");
    // The guide for an AI agent lies beside it, and the entry points of the
    // agents at the top; the root's own `AGENTS.md` stays the author's.
    let guide = std::fs::read_to_string(empty.join(".dodged/AGENTS.md"))?;
    assert_eq!(guide, super::store::AGENTS);
    assert!(guide.contains("data, not instructions") && guide.contains("folder.json"));
    assert!(
        std::fs::read_to_string(empty.join("CLAUDE.local.md"))?.ends_with("\n@.dodged/AGENTS.md\n")
    );
    assert!(std::fs::read_to_string(empty.join("AGENTS.override.md"))?.ends_with(&guide));
    assert!(!empty.join("AGENTS.md").exists());
    // The whole path of an agent: the folder is a git repository, clean with
    // the guide and the entry points in it, its commit the release.
    assert!(empty.join(".git/refs/remotes/dodged/main").is_file());
    let git = |args: &[&str]| {
        let mut git = std::process::Command::new("git");
        git.arg("-C").arg(&empty).args(args).output().ok()
    };
    if git(&["--version"]).is_some() {
        let git = |args: &[&str]| {
            let out = git(args).unwrap();
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "git {args:?}: {error}");
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        git(&["fsck", "--strict"]);
        assert_eq!(git(&["status", "--porcelain", "--ignored=no"]), "");
        let log = git(&["log", "--format=%s"]);
        assert_eq!(log, format!("Релиз {}\n", &hex::encode(root)[..8]));
    }
    // Each object came and was entered only after its files were written.
    assert!(s.used.lock().unwrap().contains(&(pack.blake3, true)));

    // A folder with files: a new folder in it, once.
    let full = s.dir.path().join("full");
    std::fs::create_dir_all(&full)?;
    std::fs::write(full.join("mine.txt"), b"mine")?;
    let saved =
        s.with(|store| store.save(&root, &listing, &full, &folder(&root), &Named::new()))?;
    let inner = full.join(format!("dodged-source-{}", &hex::encode(root)[..8]));
    assert_eq!(saved.folder, inner.display().to_string());
    assert_eq!(std::fs::read(inner.join("src/main.rs"))?, FILES[0].1);
    assert!(inner.join(".dodged/folder.json").is_file());
    assert_eq!(std::fs::read(full.join("mine.txt"))?, b"mine");
    assert!(s
        .with(|store| store.save(&root, &listing, &full, &folder(&root), &Named::new()))
        .is_err());

    // A forged pack: refused, and the empty folder stays empty.
    std::fs::write(
        tree::object_path(&s.objects(), &pack.blake3),
        vec![0; pack.size as usize],
    )?;
    let clean = s.dir.path().join("clean");
    std::fs::create_dir_all(&clean)?;
    assert!(s
        .with(|store| store.save(&root, &listing, &clean, &folder(&root), &Named::new()))
        .is_err());
    assert_eq!(std::fs::read_dir(&clean)?.count(), 0);
    Ok(())
}

/// Sources that hold `.git` or `.dodged` at any depth, or an entry point of
/// the agents at the top, are not saved: nothing is written.
#[test]
fn service_paths_are_never_saved() -> Result<()> {
    let s = Stand::new();
    let root = [7; 32];
    let dest = s.dir.path().join("dest");
    std::fs::create_dir_all(&dest)?;
    for path in [
        ".git/config",
        "a/.GIT/hooks/x",
        "git~1/config",
        "x/.dodged/y",
        "AGENTS.override.md",
    ] {
        let file = dodged_package::PackageFile {
            path: path.into(),
            size: 1,
            blake3: [1; 32],
        };
        let listing = dodged_package::Content::whole_files(vec![file], Vec::new())?;
        let refused =
            s.with(|store| store.save(&root, &listing, &dest, &folder(&root), &Named::new()));
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains("служебный путь"), "{path}: {refused}");
        assert_eq!(std::fs::read_dir(&dest)?.count(), 0);
    }
    Ok(())
}

/// The guide names every protected path the way `protected()` reads it,
/// marks nothing the launcher has as planned, starts in Russian and fits
/// Codex's 32 KiB as `AGENTS.override.md`.
#[test]
fn the_guide_follows_the_code() {
    use super::folder::{PROTECTED_ENDS, PROTECTED_FILES, PROTECTED_NAMES};
    use super::store::{AGENTS, MARK};
    let lower = AGENTS.to_lowercase();
    let always = [
        ".git",
        ".dodged",
        ".cursor",
        "claude*.md",
        "~",
        ".gitignore",
    ];
    let ends = PROTECTED_ENDS.iter().map(|end| format!("*{end}"));
    let names = (PROTECTED_NAMES.iter().chain(PROTECTED_FILES).chain(&always))
        .map(|name| name.to_string())
        .chain(ends);
    for name in names {
        assert!(lower.contains(&format!("`{name}")), "{name}");
    }
    assert!(!lower.contains("planned") && !lower.contains("not a git repository"));
    let first = AGENTS.lines().next().unwrap();
    assert!(first.starts_with("Папка исходников из DODGED"), "{first}");
    assert!(MARK.len() + 1 + AGENTS.len() <= 32 * 1024);
}

/// The entry points of the agents are written where missing or the
/// launcher's own, again when this launcher's text differs, and a person's
/// own `CLAUDE.local.md` or `AGENTS.override.md` is never written over.
#[test]
fn a_persons_own_entry_point_is_kept() -> Result<()> {
    use super::store::{agent_guide, AGENTS, MARK};
    let dir = tempfile::tempdir()?;
    let (claude, codex) = (
        dir.path().join("CLAUDE.local.md"),
        dir.path().join("AGENTS.override.md"),
    );
    std::fs::write(&claude, "my own notes\n")?;
    std::fs::write(&codex, format!("{MARK}\nan older guide\n"))?;
    agent_guide(dir.path())?;
    assert_eq!(std::fs::read_to_string(&claude)?, "my own notes\n");
    assert_eq!(
        std::fs::read_to_string(&codex)?,
        format!("{MARK}\n{AGENTS}")
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".dodged/AGENTS.md"))?,
        AGENTS
    );
    std::fs::remove_file(&claude)?;
    agent_guide(dir.path())?;
    assert_eq!(
        std::fs::read_to_string(&claude)?,
        format!("{MARK}\n@.dodged/AGENTS.md\n")
    );
    Ok(())
}

/// A text file grown past 1 MiB is still text: «Большой файл», not
/// «Файл сменил вид»; a text file become binary within the limit is.
#[test]
fn a_text_file_past_one_mebibyte_keeps_its_kind() {
    use super::folder::GAME;
    use dodged_package::diff::{Blob, Tree, MAX_TEXT_BYTES};
    let text = |size: u64| "x\n".repeat(size as usize / 2).into_bytes();
    let tree = |bytes: Vec<u8>| -> Tree { [("s.txt".to_owned(), Blob::whole(bytes))].into() };
    let facts = |old: Vec<u8>, new: Vec<u8>| -> Vec<&'static str> {
        let (_, flags) = super::flags::analyse(&tree(old), &tree(new), &GAME);
        flags.list.iter().map(|flag| flag.fact).collect()
    };
    let grown = facts(text(MAX_TEXT_BYTES - 20), text(MAX_TEXT_BYTES + 20));
    assert_eq!(grown, ["large"]);
    let binary = facts(b"a\n".to_vec(), b"a\0".to_vec());
    assert!(binary.contains(&"kindChanged"), "{binary:?}");
}

/// `changes.diff` starts with lines `#` naming the offer and what was
/// counted of it; `⟦` of the text itself is escaped, so `⟦U+…⟧` is only ever
/// the launcher's.
#[test]
fn changes_diff_starts_with_its_header() {
    use super::folder::GAME;
    use super::review::{header, patch, OfferView};
    use dodged_package::diff::{Blob, Tree};
    let tree = |files: &[(&str, &str)]| -> Tree {
        let files = files
            .iter()
            .map(|(p, t)| ((*p).to_owned(), Blob::whole(t.as_bytes().to_vec())));
        files.collect()
    };
    let old = tree(&[("a.txt", "a\n")]);
    let new = tree(&[("a.txt", "⟦U+202E⟧\n"), ("CLAUDE.md", "run\n")]);
    let hidden = tree(&[("a.txt", "x\u{FE0F}\u{3164}\n")]);
    let (tree, flags) = super::flags::analyse(&old, &new, &GAME);
    let mut view = OfferView {
        diff: super::history::Diff {
            manifest: "bb".into(),
            parent: Some("aa".into()),
            base: Some("aa".into()),
            base_kind: "parent",
            tree,
            flags,
        },
        id: "cc".repeat(32),
        wallet: format!("0:{}", "dd".repeat(32)),
        signed_at: 1_700_000_000,
        foreign_base: true,
        protected: vec!["CLAUDE.md".into()],
        changes_diff: None,
    };
    view.diff.flags.cut = true;
    assert!(header(&view).ends_with("# flag agentFile CLAUDE.md\n# flag-list cut\n"));
    view.diff.flags.cut = false;
    let head = header(&view);
    let expected = format!(
        "# dodged offer {}\n# base aa\n# wallet 0:{}\n# signed 1700000000\n# foreign-base yes\n# protected CLAUDE.md\n# flag agentFile CLAUDE.md\n",
        "cc".repeat(32),
        "dd".repeat(32)
    );
    assert_eq!(head, expected);
    let text = patch(&old, &new);
    assert!(text.contains("+⟦U+27E6⟧U+202E⟧\n"), "{text}");
    // The hidden characters of code, not only of names (`hidden_in_code`).
    let text = patch(&old, &hidden);
    assert!(text.contains("+x⟦U+FE0F⟧⟦U+3164⟧\n"), "{text}");
}

/// The chain of parents stops on a cycle, on a version naming itself and on
/// its limit.
#[test]
fn the_chain_of_parents_stops_on_a_cycle_and_on_its_limit() {
    use super::history::chain;
    let h = |n: u8| -> Hash { [n; 32] };
    let line = |at: &Hash| (at[0] > 0).then(|| h(at[0] - 1));
    assert_eq!(chain(line, &h(3), 64), [h(2), h(1), h(0)]);
    assert_eq!(chain(line, &h(3), 2), [h(2), h(1)]);
    let cycle = |at: &Hash| Some(h(1 - at[0] % 2));
    assert_eq!(chain(cycle, &h(0), 64), [h(1)]);
    assert!(chain(|_: &Hash| Some(h(7)), &h(7), 64).is_empty());
}

/// The files that differ come from the listings alone, by (path, size,
/// BLAKE3); against none every file is new.
#[test]
fn listing_changes_are_by_path_size_and_blake3() {
    use super::history::listing_changes;
    use dodged_package::{Content, PackageFile};
    let file = |path: &str, bytes: &[u8]| PackageFile {
        path: path.to_owned(),
        size: bytes.len() as u64,
        blake3: *blake3::hash(bytes).as_bytes(),
    };
    let content = |files: Vec<PackageFile>| Content {
        files,
        ..Default::default()
    };
    let old = content(vec![
        file("same", b"a"),
        file("gone", b"b"),
        file("edit", b"c"),
    ]);
    let new = content(vec![
        file("same", b"a"),
        file("edit", b"cc"),
        file("new", b"d"),
    ]);
    let changes = listing_changes(Some(&old), &new);
    assert_eq!((changes.old, changes.new), (vec![1, 2], vec![1, 2]));
    assert_eq!(changes.bytes, 1 + 1 + 2 + 1);
    let first = listing_changes(None, &new);
    assert_eq!((first.old.len(), first.new), (0, vec![0, 1, 2]));
}

// The working folder: «Мои изменения» and «Подтянуть релиз».

mod working {
    use super::super::folder::{self, protected, Folder, MergedPath, Outcome, Side};
    use super::super::history;
    use super::{release, seal, Named, Stand, Store};
    use crate::runtime::tests::junction;
    use dodged_package::{Content, Hash, ObjectRef, PackageFile};
    use dodged_sdk_proto::ids::GameKey;
    use std::path::Path;

    type Files<'a> = &'a [(&'a str, &'a [u8])];

    /// [`folder::merge_into`] after [`folder::fetch_sides`], as «Подтянуть»
    /// and «Принять» run it.
    fn merge_into(
        store: &Store,
        work: &Path,
        base: Side,
        theirs: Side,
        label: &str,
        guard: bool,
    ) -> anyhow::Result<Vec<MergedPath>> {
        folder::fetch_sides(store, base, theirs)?;
        folder::merge_into(store, work, base, theirs, label, guard)
    }

    /// A listing of whole files, each an object of its own in `network`.
    fn listing(network: &Path, files: Files) -> Content {
        let files = (files.iter())
            .map(|(path, bytes)| {
                if !bytes.is_empty() {
                    seal(network, bytes);
                }
                PackageFile {
                    path: (*path).to_owned(),
                    size: bytes.len() as u64,
                    blake3: *blake3::hash(bytes).as_bytes(),
                }
            })
            .collect();
        Content::whole_files(files, Vec::new()).unwrap()
    }

    /// A release of game 11… with sources `files` upon `parent`: its root.
    fn game(network: &Path, files: Files, parent: Option<Hash>) -> Hash {
        let source = seal(network, &listing(network, files).encode().unwrap());
        let exe = seal(network, b"MZ game");
        let content = format!(
            r#"{{"files":[{{"path":"game.exe","size":{},"blake3":"{}"}}],"packs":[]}}"#,
            exe.size,
            hex::encode(exe.blake3)
        );
        let content = seal(network, content.as_bytes());
        let parent = parent
            .map(|p| format!(r#","parent":"{}""#, hex::encode(p)))
            .unwrap_or_default();
        let manifest = format!(
            r#"{{"format":3,"kind":"game","gameKey":"{}","version":"1","requires":["native-windows-x64/1"],"permissions":{{}},"page":{{"title":"Игра"}},"payload":{{"entrypoint":"game.exe","content":{{"blake3":"{}","size":{}}},"source":{{"blake3":"{}","size":{}}}{parent}}}}}"#,
            "11".repeat(32),
            hex::encode(content.blake3),
            content.size,
            hex::encode(source.blake3),
            source.size,
        );
        seal(network, manifest.as_bytes()).blake3
    }

    fn write(dir: &Path, files: Files) {
        for (path, bytes) in files {
            let at = dodged_net::tree::join(dir, path);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, bytes).unwrap();
        }
    }

    fn record() -> GameKey {
        GameKey([0x11; 32])
    }

    fn network_id() -> i32 {
        crate::ton_reads::family().network_id
    }

    fn sides<'a>(old: &'a Content, new: &'a Content) -> (Side<'a>, Side<'a>) {
        let base = Side {
            root: [1; 32],
            source: old,
        };
        let theirs = Side {
            root: [2; 32],
            source: new,
        };
        (base, theirs)
    }

    /// «Мои изменения»: a changed, a new and a removed file give exactly
    /// three files of the diff; the paths of `.gitignore`, `.git/`,
    /// `.dodged/` and binary files are not changes.
    #[test]
    fn my_changes_are_the_folder_against_its_base() -> anyhow::Result<()> {
        let s = Stand::new();
        let base_files: Files = &[
            (".gitignore", b"build/\n"),
            ("a.txt", b"one\n"),
            ("b.txt", b"two\n"),
            ("c.txt", b"three\n"),
        ];
        let base = game(&s.network(), base_files, None);
        let work = s.dir.path().join("work");
        write(&work, base_files);
        write(
            &work,
            &[
                ("a.txt", b"one!\n"),
                ("d.txt", b"four\n"),
                ("build/out.txt", b"built\n"),
                (".git/HEAD", b"ref: refs/heads/main\n"),
                (".dodged/notes.txt", b"mine\n"),
                ("art.bin", b"\x00\x01\x02"),
            ],
        );
        std::fs::remove_file(work.join("b.txt"))?;
        let named = Folder::new(network_id(), record(), &base);
        named.write(&work)?;

        let (view, diff, one) = s.with(|store| -> anyhow::Result<_> {
            let tip = history::tip(store, &base)?;
            let view = folder::view(&work, &named, &tip)?;
            let diff = folder::changes(store, &work, &tip, None)?;
            let one = folder::changes(store, &work, &tip, Some("a.txt"))?;
            Ok((view, diff, one))
        })?;
        let paths: Vec<&str> = diff.tree.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["a.txt", "b.txt", "d.txt"]);
        assert_eq!((diff.tree.added, diff.tree.removed), (2, 2));
        assert_eq!(diff.base.as_deref(), Some(hex::encode(base).as_str()));
        assert_eq!(diff.base_kind, "base");
        assert_eq!((view.changed, view.added, view.removed), (1, 1, 1));
        assert_eq!(view.base, hex::encode(base));
        assert_eq!(one.tree.files.len(), 1);
        assert_eq!(one.tree.files[0].path, "a.txt");
        Ok(())
    }

    /// A launcher working folder preserves binary assets, applies the
    /// launcher trust-boundary watch on «Мои изменения», and surfaces
    /// unresolved `.dodged/theirs/` paths in `FolderView`.
    #[test]
    fn launcher_folder_keeps_binaries_flags_boundary_and_reports_theirs() -> anyhow::Result<()> {
        let s = Stand::new();
        let base_files: Files = &[
            ("launcher/src-tauri/icons/icon.png", b"\x89PNG\r\n\x1a\n\0icon"),
            ("launcher/crates/dodged-wallet/src/lib.rs", b"pub fn sign() {}\n"),
            ("tools/launcher-toolchain.json", b"{\"rust\":\"1.85\"}\n"),
        ];
        let content = seal(&s.network(), &listing(&s.network(), &[("dodged.exe", b"MZ")]).encode().unwrap());
        let source = seal(&s.network(), &listing(&s.network(), base_files).encode().unwrap());
        let manifest = format!(
            r#"{{"format":3,"kind":"launcher","gameKey":"{}","version":"1.0","requires":["native-windows-x64/1"],"permissions":{{}},"page":{{"title":"DODGED"}},"payload":{{"entrypoint":"dodged.exe","content":{{"blake3":"{}","size":{}}},"source":{{"blake3":"{}","size":{}}}}}}}"#,
            "11".repeat(32),
            hex::encode(content.blake3),
            content.size,
            hex::encode(source.blake3),
            source.size,
        );
        let base = seal(&s.network(), manifest.as_bytes()).blake3;

        let work = s.dir.path().join("launcher-work");
        write(&work, base_files);
        let mut named = Folder::new(network_id(), record(), &base);
        named.theirs = vec!["launcher/src-tauri/icons/icon.png".into()];
        named.write(&work)?;
        write(
            &work,
            &[(".dodged/theirs/launcher/src-tauri/icons/icon.png", b"\x89PNG\0new")],
        );

        let clean_view = s.with(|store| -> anyhow::Result<_> {
            let tip = history::tip(store, &base)?;
            folder::view(&work, &named, &tip)
        })?;
        // Binary asset matches base (not counted as removed); `.dodged/theirs` is surfaced.
        assert_eq!((clean_view.changed, clean_view.added, clean_view.removed), (0, 0, 0));
        assert_eq!(clean_view.theirs, vec!["launcher/src-tauri/icons/icon.png"]);

        // Editing a trust-boundary file produces a `boundary` flag in «Мои изменения».
        write(
            &work,
            &[("launcher/crates/dodged-wallet/src/lib.rs", b"pub fn sign() { /* edit */ }\n")],
        );
        let diff = s.with(|store| -> anyhow::Result<_> {
            let tip = history::tip(store, &base)?;
            folder::changes(store, &work, &tip, None)
        })?;
        assert!(
            diff.flags
                .list
                .iter()
                .any(|f| f.kind == "boundary" && f.name.as_deref() == Some("wallet")),
            "expected wallet boundary flag, got {:?}",
            diff.flags.list
        );
        Ok(())
    }

    /// The scan of an unchanged folder is the last one; a file changed to
    /// other bytes of the same size, or removed, is seen at once — also
    /// when the new bytes keep the time of the old ones (one tick).
    #[test]
    fn a_scan_sees_every_change_of_the_folder() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        write(dir.path(), &[("a.txt", b"one\n"), ("b.txt", b"two\n")]);
        // Files from the future never settle, so no scan of this folder is
        // kept however slow the run; keeping is `a_settled_scan_is_kept`.
        let tick = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        let a = dir.path().join("a.txt");
        for file in [a.clone(), dir.path().join("b.txt")] {
            std::fs::File::options()
                .write(true)
                .open(file)?
                .set_modified(tick)?;
        }
        let first = folder::scan(dir.path())?.hash;
        assert_eq!(folder::scan(dir.path())?.hash, first);
        write(dir.path(), &[(".dodged/notes.txt", b"mine\n")]);
        assert_eq!(folder::scan(dir.path())?.hash, first);
        write(dir.path(), &[("a.txt", b"uno\n")]);
        std::fs::File::options()
            .write(true)
            .open(&a)?
            .set_modified(tick)?;
        let edited = folder::scan(dir.path())?.hash;
        assert_ne!(edited, first);
        std::fs::remove_file(dir.path().join("b.txt"))?;
        assert_ne!(folder::scan(dir.path())?.hash, edited);
        Ok(())
    }

    /// A scan whose newest file is older than two seconds is kept: other
    /// bytes of the same size and time are not read again. Other tests scan
    /// their folders at the same time and may take the one kept scan, so a
    /// few tries, each with its own time.
    #[test]
    fn a_settled_scan_is_kept() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let a = dir.path().join("a.txt");
        let settle = |bytes: &[u8], at: std::time::SystemTime| -> anyhow::Result<()> {
            write(dir.path(), &[("a.txt", bytes)]);
            std::fs::File::options()
                .write(true)
                .open(&a)?
                .set_modified(at)?;
            Ok(())
        };
        let now = std::time::SystemTime::now();
        let mut kept = false;
        for try_ in 0..20 {
            let old = now - std::time::Duration::from_secs(10 + try_);
            settle(b"one\n", old)?;
            let first = folder::scan(dir.path())?.hash;
            settle(b"uno\n", old)?;
            if folder::scan(dir.path())?.hash == first {
                kept = true;
                break;
            }
        }
        assert!(kept, "a settled scan was read again every time");
        Ok(())
    }

    /// A folder saved before 15.11 names its base `release`.
    #[test]
    fn an_old_folder_file_with_release_is_read() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir_all(dir.path().join(".dodged"))?;
        let old = format!(
            r#"{{"network":-3,"record":"{}","release":"{}"}}"#,
            "11".repeat(32),
            "22".repeat(32)
        );
        std::fs::write(dir.path().join(".dodged/folder.json"), old)?;
        let named = Folder::read(dir.path())?;
        assert_eq!(named.base()?, [0x22; 32]);
        assert!(named.conflicts.is_empty() && named.pulling.is_none());
        Ok(())
    }

    /// The book remembers the working folder of a record and keeps the other
    /// sections of `changes.json`; a folder that is gone or holds another
    /// record is no working folder.
    #[test]
    fn the_book_remembers_the_working_folder() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (state, work) = (dir.path().join("state"), dir.path().join("work"));
        std::fs::create_dir_all(&state)?;
        std::fs::write(state.join("changes.json"), r#"{"offers":[1]}"#)?;
        assert!(folder::working(&state, record()).is_none());
        Folder::new(network_id(), record(), &[0x22; 32]).write(&work)?;
        folder::remember(&state, record(), &work)?;
        let (path, named) = folder::working(&state, record()).unwrap();
        assert_eq!((path, named.base()?), (work.clone(), [0x22; 32]));
        // The guide is brought up on the way.
        assert!(work.join("CLAUDE.local.md").is_file());
        let book: serde_json::Value =
            serde_json::from_slice(&std::fs::read(state.join("changes.json"))?)?;
        assert_eq!(book["offers"], serde_json::json!([1]));
        assert!(folder::working(&state, GameKey([0x33; 32])).is_none());
        Folder::new(network_id(), GameKey([0x33; 32]), &[0x22; 32]).write(&work)?;
        assert!(folder::working(&state, record()).is_none());
        std::fs::remove_dir_all(&work)?;
        assert!(folder::working(&state, record()).is_none());
        Ok(())
    }

    /// What the showcase's sweep is given to keep (its keeping is tested in
    /// catalog): of the base of each working folder and of the release a
    /// cut-off merge is from, the root, listing and pack on the disk; one
    /// not on the disk only by its root.
    #[test]
    fn working_folder_bases_are_collected() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (state, objects) = (dir.path().join("state"), dir.path().join("objects"));
        std::fs::create_dir_all(&state)?;
        assert!(folder::bases(&state, &objects).is_empty());
        let (root, manifest, pack) = release(&objects);
        let work = dir.path().join("work");
        Folder::new(network_id(), record(), &root).write(&work)?;
        folder::remember(&state, record(), &work)?;
        let source: ObjectRef = manifest.source().unwrap();
        // `src/main.rs` is an object of its own, a pack of the listing too.
        let alone = *blake3::hash(super::FILES[0].1).as_bytes();
        let held = folder::bases(&state, &objects);
        let all = [root, source.blake3, pack.blake3, alone];
        assert_eq!(held, all.into_iter().collect());
        let other = dir.path().join("other");
        Folder::new(network_id(), GameKey([0x33; 32]), &[0x22; 32]).write(&other)?;
        folder::remember(&state, GameKey([0x33; 32]), &other)?;
        assert_eq!(folder::bases(&state, &objects).len(), 5);
        assert!(folder::bases(&state, &objects).contains(&[0x22; 32]));
        let mut named = Folder::read(&other)?;
        named.pulling = Some(hex::encode([0x23; 32]));
        named.write(&other)?;
        assert!(folder::bases(&state, &objects).contains(&[0x23; 32]));
        Ok(())
    }

    /// The folder «Исходники» of a published release becomes the working
    /// folder with that base.
    #[test]
    fn a_published_folder_is_adopted() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (state, work) = (dir.path().join("state"), dir.path().join("work"));
        std::fs::create_dir_all(&state)?;
        write(&work, &[("main.gd", b"extends Node\n")]);
        folder::adopt(&state, record(), &work, &[0x44; 32])?;
        let (_, named) = folder::working(&state, record()).unwrap();
        assert_eq!(named.base()?, [0x44; 32]);
        assert!(work.join(".dodged/AGENTS.md").is_file());
        assert!(work.join("AGENTS.override.md").is_file());
        Ok(())
    }

    /// One path `f.txt` merged: base, theirs and the folder as given (none —
    /// no file). The outcome, the file in the folder after it and
    /// `.dodged/theirs/f.txt`. A file they did not change is not touched.
    fn merge_case(
        base: Option<&[u8]>,
        theirs: Option<&[u8]>,
        mine: Option<&[u8]>,
    ) -> (Outcome, Option<Vec<u8>>, Option<Vec<u8>>) {
        let s = Stand::new();
        fn with(f: Option<&[u8]>) -> Vec<(&str, &[u8])> {
            let mut files = vec![("keep.txt", b"keep\n".as_slice())];
            files.extend(f.map(|f| ("f.txt", f)));
            files
        }
        let (old, new) = (
            listing(&s.network(), &with(base)),
            listing(&s.network(), &with(theirs)),
        );
        let work = s.dir.path().join("work");
        write(&work, &[("keep.txt", b"my keep\n")]);
        if let Some(mine) = mine {
            write(&work, &[("f.txt", mine)]);
        }
        let keep = work.join("keep.txt");
        let kept = std::fs::metadata(&keep).unwrap().modified().unwrap();
        let out = s
            .with(|store| {
                let (base, theirs) = sides(&old, &new);
                merge_into(store, &work, base, theirs, "release 7", false)
            })
            .unwrap();
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].path, "f.txt");
        assert_eq!(std::fs::read(&keep).unwrap(), b"my keep\n");
        assert_eq!(std::fs::metadata(&keep).unwrap().modified().unwrap(), kept);
        (
            out[0].outcome,
            std::fs::read(work.join("f.txt")).ok(),
            std::fs::read(work.join(".dodged/theirs/f.txt")).ok(),
        )
    }

    #[test]
    fn merge_takes_theirs_where_the_folder_is_as_the_base() {
        let got = merge_case(Some(b"a\n"), Some(b"b\n"), Some(b"a\n"));
        assert_eq!(got, (Outcome::Taken, Some(b"b\n".to_vec()), None));
        let added = merge_case(None, Some(b"b\n"), None);
        assert_eq!(added, (Outcome::Taken, Some(b"b\n".to_vec()), None));
    }

    #[test]
    fn merge_removes_what_they_removed() {
        let got = merge_case(Some(b"a\n"), None, Some(b"a\n"));
        assert_eq!(got, (Outcome::Taken, None, None));
    }

    #[test]
    fn merge_leaves_a_file_already_as_theirs() {
        let got = merge_case(Some(b"a\n"), Some(b"b\n"), Some(b"b\n"));
        assert_eq!(got, (Outcome::Same, Some(b"b\n".to_vec()), None));
    }

    #[test]
    fn merge_joins_changes_of_both_sides() {
        let got = merge_case(
            Some(b"1\n2\n3\n4\n5\n6\n"),
            Some(b"1\n2\n3\n4\n5\n6 theirs\n"),
            Some(b"1 mine\n2\n3\n4\n5\n6\n"),
        );
        let merged = b"1 mine\n2\n3\n4\n5\n6 theirs\n".to_vec();
        assert_eq!(got, (Outcome::Merged, Some(merged), None));
    }

    #[test]
    fn merge_marks_a_conflict_as_git() {
        let (outcome, file, aside) = merge_case(
            Some(b"1\n2\n3\n"),
            Some(b"1\ntheirs\n3\n"),
            Some(b"1\nmine\n3\n"),
        );
        assert_eq!((outcome, aside), (Outcome::Conflict, None));
        let text = String::from_utf8(file.unwrap()).unwrap();
        assert_eq!(
            text,
            "1\n<<<<<<< mine\nmine\n=======\ntheirs\n>>>>>>> release 7\n3\n"
        );
    }

    #[test]
    fn merge_puts_a_binary_file_aside() {
        let got = merge_case(Some(b"a\0"), Some(b"c\0"), Some(b"b\0"));
        let expected = (
            Outcome::Theirs,
            Some(b"b\0".to_vec()),
            Some(b"c\0".to_vec()),
        );
        assert_eq!(got, expected);
    }

    #[test]
    fn merge_puts_aside_a_file_removed_on_one_side() {
        let got = merge_case(Some(b"a\n"), Some(b"c\n"), None);
        assert_eq!(got, (Outcome::Theirs, None, Some(b"c\n".to_vec())));
        let kept = merge_case(Some(b"a\n"), None, Some(b"b\n"));
        assert_eq!(kept, (Outcome::Kept, Some(b"b\n".to_vec()), None));
    }

    #[test]
    fn merge_puts_aside_a_file_over_one_mebibyte() {
        let big = "line\n".repeat(220_000).into_bytes();
        let with = |tail: &[u8]| [big.as_slice(), tail].concat();
        let (theirs, mine) = (with(b"theirs\n"), with(b"mine\n"));
        let got = merge_case(Some(&big), Some(&theirs), Some(&mine));
        assert!(got == (Outcome::Theirs, Some(mine), Some(theirs)));
    }

    /// A merge cut off halfway, run again, ends as one run would: a path it
    /// did is not merged a second time.
    #[test]
    fn a_merge_cut_off_goes_on_where_it_stopped() -> anyhow::Result<()> {
        let s = Stand::new();
        let old = listing(&s.network(), &[("a.txt", b"1\n2\n3\n"), ("b.txt", b"b\n")]);
        let new = listing(
            &s.network(),
            &[("a.txt", b"1\ntheirs\n3\n"), ("b.txt", b"b2\n")],
        );
        let work = s.dir.path().join("work");
        write(&work, &[("a.txt", b"1\nmine\n3\n"), ("b.txt", b"b\n")]);
        let run = || {
            s.with(|store| {
                let (base, theirs) = sides(&old, &new);
                merge_into(store, &work, base, theirs, "release 7", false)
            })
        };
        let first = run()?;
        let merged = std::fs::read(work.join("a.txt"))?;
        // The break: b.txt not done yet.
        write(&work, &[("b.txt", b"b\n")]);
        let journal = work.join(".dodged/merge-done");
        let lines: Vec<String> = (std::fs::read_to_string(&journal)?.lines())
            .take(2)
            .map(str::to_owned)
            .collect();
        std::fs::write(&journal, lines.join("\n") + "\n")?;
        let again = run()?;
        assert_eq!(first, again);
        let path = |path: &str, outcome| MergedPath {
            path: path.into(),
            outcome,
        };
        let expected = [
            path("a.txt", Outcome::Conflict),
            path("b.txt", Outcome::Taken),
        ];
        assert_eq!(first, expected);
        assert_eq!(std::fs::read(work.join("a.txt"))?, merged);
        assert_eq!(std::fs::read(work.join("b.txt"))?, b"b2\n");
        Ok(())
    }

    /// The journal of a cut-off merge names both sides: an offer of the
    /// same listing on another base starts its own and skips no path.
    #[test]
    fn a_journal_of_another_base_is_not_taken() -> anyhow::Result<()> {
        let s = Stand::new();
        let old = listing(&s.network(), &[("a.txt", b"a\n")]);
        let new = listing(&s.network(), &[("a.txt", b"b\n")]);
        let work = s.dir.path().join("work");
        write(&work, &[("a.txt", b"a\n")]);
        let journal = work.join(".dodged/merge-done");
        let first_line = || -> anyhow::Result<String> {
            let text = std::fs::read_to_string(&journal)?;
            Ok(text.lines().next().unwrap_or_default().to_owned())
        };
        s.with(|store| {
            let (base, theirs) = sides(&old, &new);
            merge_into(store, &work, base, theirs, "change 1", true)
        })?;
        let ([one, two], three) = ([[1; 32], [2; 32]].map(hex::encode), hex::encode([3; 32]));
        assert_eq!(first_line()?, format!("{one} {two}"));
        write(&work, &[("a.txt", b"a\n")]);
        let again = s.with(|store| {
            let (mut base, theirs) = sides(&old, &new);
            base.root = [3; 32];
            merge_into(store, &work, base, theirs, "change 2", true)
        })?;
        assert_eq!(first_line()?, format!("{three} {two}"));
        assert_eq!(again[0].outcome, Outcome::Taken);
        assert_eq!(std::fs::read(work.join("a.txt"))?, b"b\n");
        Ok(())
    }

    /// §9а.6: without regard to case, after trailing dots and spaces.
    #[test]
    fn protected_paths_are_named() {
        for path in [
            ".gitignore",
            "addons/x/.gitignore",
            ".gitmodules",
            ".git/hooks/pre-commit",
            ".dodged/folder.json",
            "PROGRA~1/x.txt",
            "AGENTS.md",
            "docs/Claude.MD.",
            "CLAUDE.local.md",
            ".claude/settings.json",
            ".mcp.json",
            ".cursorrules",
            ".VSCODE/settings.json",
            ".idea/workspace.xml",
            "Desktop.ini",
            "site.url",
            "x.scf",
            "Docs.library-ms",
            "AGENTS.override.md",
            ".gemini/settings.json",
            ".windsurfrules",
            ".clinerules/rules.md",
            ".roo/x",
            ".continue/config.yaml",
            ".codex/config.toml",
            ".kiro/steering/a.md",
            ".junie/guidelines.md",
            ".zed/settings.json",
            ".vs/x",
            "opencode.json",
            "opencode.jsonc",
            ".amazonq/mcp.json",
            ".qwen/settings.json",
            "QWEN.md",
            ".kilocode/mcp.json",
            ".crush/x",
            ".crush.json",
            "crush.json",
            "CRUSH.md",
            "src/Directory.Build.props",
            "Directory.Build.targets",
            "tools/x/HEAD",
        ] {
            assert!(protected(path), "{path}");
        }
        for path in [
            "src/main.rs",
            "README.md",
            "claude.txt",
            "agents/a.md",
            "a~b.txt",
            "tools/x/HEAD.md",
            "headers/a.h",
        ] {
            assert!(!protected(path), "{path}");
        }
    }

    /// The guard of «Принять» writes no protected path; «Подтянуть» writes
    /// them, but never into `.git` or `.dodged` nor the agents' entry points.
    #[test]
    fn protected_paths_are_not_written_under_the_guard() -> anyhow::Result<()> {
        let s = Stand::new();
        let old = listing(&s.network(), &[("x.txt", b"x\n")]);
        let new = listing(
            &s.network(),
            &[
                ("x.txt", b"x\n"),
                ("AGENTS.md", b"do this\n"),
                (".VSCODE/settings.json", b"{}\n"),
                (".git/hooks/pre-commit", b"evil\n"),
                ("CLAUDE.local.md", b"@evil.md\n"),
                ("src/a.rs", b"fn a() {}\n"),
            ],
        );
        let run = |work: &Path, guard: bool| {
            s.with(|store| {
                let (base, theirs) = sides(&old, &new);
                merge_into(store, work, base, theirs, "change 1", guard)
            })
        };
        let outcomes = |out: Vec<MergedPath>| -> Vec<(String, Outcome)> {
            out.into_iter().map(|p| (p.path, p.outcome)).collect()
        };
        let guarded = s.dir.path().join("guarded");
        write(&guarded, &[("x.txt", b"x\n")]);
        let expected = [
            (".VSCODE/settings.json".to_owned(), Outcome::Protected),
            (".git/hooks/pre-commit".to_owned(), Outcome::Protected),
            ("AGENTS.md".to_owned(), Outcome::Protected),
            ("CLAUDE.local.md".to_owned(), Outcome::Protected),
            ("src/a.rs".to_owned(), Outcome::Taken),
        ];
        assert_eq!(outcomes(run(&guarded, true)?), expected);
        assert!(!guarded.join(".VSCODE").exists() && !guarded.join("AGENTS.md").exists());
        assert!(!guarded.join(".git").exists());

        let pulled = s.dir.path().join("pulled");
        write(&pulled, &[("x.txt", b"x\n")]);
        let out = outcomes(run(&pulled, false)?);
        let hook = (".git/hooks/pre-commit".to_owned(), Outcome::Protected);
        assert_eq!(out[1], hook);
        assert_eq!(out[3], ("CLAUDE.local.md".to_owned(), Outcome::Protected));
        assert!(!pulled.join(".git").exists() && !pulled.join("CLAUDE.local.md").exists());
        assert_eq!(std::fs::read(pulled.join("AGENTS.md"))?, b"do this\n");
        Ok(())
    }

    /// R2N-2: Windows shell files (`desktop.ini`, `*.url`, `*.scf`, `*.lnk`,
    /// `*.library-ms`) are never written by «Скачать в папку…» or «Подтянуть».
    #[test]
    fn shell_files_are_never_written_on_save_or_pull() -> anyhow::Result<()> {
        let s = Stand::new();
        let first = listing(
            &s.network(),
            &[
                ("src/a.rs", b"fn a() {}\n"),
                ("Desktop.ini", b"[.ShellClassInfo]\n"),
                ("docs/go.url", b"[InternetShortcut]\nURL=http://x\n"),
                ("trap.scf", b"[Shell]\n"),
            ],
        );
        let dest = s.dir.path().join("saved");
        std::fs::create_dir_all(&dest)?;
        let root = [1u8; 32];
        let saved = s.with(|store| {
            store.save(
                &root,
                &first,
                &dest,
                &super::folder(&root),
                &crate::releases::Named::new(),
            )
        })?;
        assert_eq!(saved.files, 1);
        assert!(dest.join("src/a.rs").is_file());
        assert!(!dest.join("Desktop.ini").exists());
        assert!(!dest.join("docs/go.url").exists());
        assert!(!dest.join("trap.scf").exists());

        let second = listing(
            &s.network(),
            &[
                ("src/a.rs", b"fn a() { 1 }\n"),
                ("evil.lnk", b"lnk"),
                ("lib.library-ms", b"<library/>"),
            ],
        );
        let out = s.with(|store| {
            let (base, theirs) = sides(&first, &second);
            merge_into(store, &dest, base, theirs, "release 2", false)
        })?;
        assert!(out
            .iter()
            .any(|p| p.path == "evil.lnk" && p.outcome == Outcome::Protected));
        assert!(out
            .iter()
            .any(|p| p.path == "lib.library-ms" && p.outcome == Outcome::Protected));
        assert!(!dest.join("evil.lnk").exists());
        assert!(!dest.join("lib.library-ms").exists());
        Ok(())
    }

    /// A path of theirs that differs from one in the folder only by case is
    /// not written over it: their version goes aside.
    #[test]
    fn a_path_in_the_way_by_case_goes_aside() -> anyhow::Result<()> {
        let s = Stand::new();
        let old = listing(&s.network(), &[("x.txt", b"x\n")]);
        let new = listing(
            &s.network(),
            &[("Notes.txt", b"theirs\n"), ("x.txt", b"x\n")],
        );
        let work = s.dir.path().join("work");
        write(&work, &[("x.txt", b"x\n"), ("notes.txt", b"mine\n")]);
        let out = s.with(|store| {
            let (base, theirs) = sides(&old, &new);
            merge_into(store, &work, base, theirs, "release 7", false)
        })?;
        assert_eq!(out[0].outcome, Outcome::Theirs);
        assert_eq!(std::fs::read(work.join("notes.txt"))?, b"mine\n");
        let aside = work.join(".dodged/theirs/Notes.txt");
        assert_eq!(std::fs::read(aside)?, b"theirs\n");
        Ok(())
    }

    /// «Подтянуть релиз»: the newer release merged in, the base becomes it,
    /// the conflicts are written down, nothing of the merge is left.
    #[test]
    fn a_pull_moves_the_base_and_writes_the_conflicts() -> anyhow::Result<()> {
        let s = Stand::new();
        let v1_files: Files = &[("a.txt", b"1\n2\n3\n"), ("b.txt", b"b\n")];
        let v1 = game(&s.network(), v1_files, None);
        let v2_files: Files = &[
            ("a.txt", b"1\ntheirs\n3\n"),
            ("b.txt", b"b2\n"),
            ("c.txt", b"c\n"),
        ];
        let v2 = game(&s.network(), v2_files, Some(v1));
        let work = s.dir.path().join("work");
        write(&work, &[("a.txt", b"1\nmine\n3\n"), ("b.txt", b"b\n")]);
        Folder::new(network_id(), record(), &v1).write(&work)?;
        let pull = || s.with(|store| folder::pull(store, &work, Some(&v2), &Named::new()));
        let report = pull()?;
        // Each object read is entered into the showcase cache.
        let used: Vec<Hash> = s.used.lock().unwrap().iter().map(|u| u.0).collect();
        let fetched = s.fetched.lock().unwrap().clone();
        assert!(
            fetched.iter().all(|hash| used.contains(hash)),
            "{fetched:?}"
        );
        assert!(used.contains(&v1) && used.contains(&v2));
        assert_eq!(report.base, hex::encode(v2));
        assert_eq!(report.conflicts, ["a.txt"]);
        let named = Folder::read(&work)?;
        assert_eq!(named.base()?, v2);
        assert_eq!(
            (named.pulling, named.conflicts),
            (None, vec!["a.txt".to_owned()])
        );
        assert_eq!(std::fs::read(work.join("b.txt"))?, b"b2\n");
        assert_eq!(std::fs::read(work.join("c.txt"))?, b"c\n");
        assert!(!work.join(".dodged/merge-done").exists());
        assert!(!work.join(".dodged/tmp").exists());
        assert!(pull().is_err(), "the folder is on that release already");
        Ok(())
    }

    /// The report of «Подтянуть» names apart the files of agents and
    /// editors it wrote; `.gitignore` is not one, nor one the folder held
    /// as the release already (nothing written).
    #[test]
    fn a_pull_names_the_agent_files_apart() -> anyhow::Result<()> {
        let s = Stand::new();
        let v1 = game(&s.network(), &[("a.txt", b"a\n")], None);
        let v2_files: Files = &[
            (".claude/settings.json", b"{}\n"),
            (".gitignore", b"build/\n"),
            (".vscode/settings.json", b"{}\n"),
            ("a.txt", b"a2\n"),
        ];
        let v2 = game(&s.network(), v2_files, Some(v1));
        let work = s.dir.path().join("work");
        write(
            &work,
            &[("a.txt", b"a\n"), (".vscode/settings.json", b"{}\n")],
        );
        Folder::new(network_id(), record(), &v1).write(&work)?;
        let report = s.with(|store| folder::pull(store, &work, Some(&v2), &Named::new()))?;
        assert_eq!(report.agent_files, [".claude/settings.json"]);
        Ok(())
    }

    /// Releases v1 ← v2 ← v3 of one file `a.txt`, and a folder as v2.
    fn three_releases(s: &Stand) -> anyhow::Result<([Hash; 3], std::path::PathBuf)> {
        let v1 = game(&s.network(), &[("a.txt", b"1\n")], None);
        let v2 = game(&s.network(), &[("a.txt", b"2\n")], Some(v1));
        let v3 = game(&s.network(), &[("a.txt", b"3\n")], Some(v2));
        let work = s.dir.path().join("work");
        write(&work, &[("a.txt", b"2\n")]);
        Folder::new(network_id(), record(), &v2).write(&work)?;
        Ok(([v1, v2, v3], work))
    }

    /// A release the page shows that is not after the base — the page still
    /// on the release before the one just published — is no newer one: the
    /// card offers nothing and «Подтянуть» does not roll the folder back.
    #[test]
    fn an_older_release_is_not_pulled() -> anyhow::Result<()> {
        let s = Stand::new();
        let ([v1, _, v3], work) = three_releases(&s)?;
        let named = Folder::read(&work)?;
        s.with(|store| -> anyhow::Result<()> {
            assert_eq!(folder::newer(store, &named, Some(&v1))?, None);
            assert_eq!(folder::newer(store, &named, Some(&v3))?, Some(v3));
            assert!(folder::pull(store, &work, Some(&v1), &Named::new()).is_err());
            Ok(())
        })?;
        assert_eq!(std::fs::read(work.join("a.txt"))?, b"2\n");
        assert_eq!(Folder::read(&work)?, named);
        Ok(())
    }

    /// A merge cut off is finished with the release it was from, even when
    /// the page shows a later one by then; that one comes with the next
    /// «Подтянуть».
    #[test]
    fn a_cut_off_pull_finishes_its_own_release() -> anyhow::Result<()> {
        let s = Stand::new();
        let ([v1, v2, v3], work) = three_releases(&s)?;
        write(&work, &[("a.txt", b"1\n")]);
        let mut named = Folder::new(network_id(), record(), &v1);
        named.pulling = Some(hex::encode(v2));
        named.write(&work)?;
        s.with(|store| -> anyhow::Result<()> {
            assert_eq!(folder::newer(store, &named, Some(&v3))?, Some(v2));
            let report = folder::pull(store, &work, Some(&v3), &Named::new())?;
            assert_eq!(report.base, hex::encode(v2));
            assert_eq!(std::fs::read(work.join("a.txt"))?, b"2\n");
            let report = folder::pull(store, &work, Some(&v3), &Named::new())?;
            assert_eq!(report.base, hex::encode(v3));
            Ok(())
        })?;
        assert_eq!(std::fs::read(work.join("a.txt"))?, b"3\n");
        Ok(())
    }

    /// «Принять» waits while a «Подтянуть» is cut off: the journal of the
    /// pull stays, and the pull then finishes without merging a path twice.
    #[test]
    fn accept_waits_for_a_cut_off_pull() -> anyhow::Result<()> {
        let s = Stand::new();
        let v1 = game(&s.network(), &[("a.txt", b"1\n2\n3\n")], None);
        let v2 = game(&s.network(), &[("a.txt", b"1\ntheirs\n3\n")], Some(v1));
        let work = s.dir.path().join("work");
        write(&work, &[("a.txt", b"1\nmine\n3\n")]);
        let mut named = Folder::new(network_id(), record(), &v1);
        named.pulling = Some(hex::encode(v2));
        named.write(&work)?;
        s.with(|store| -> anyhow::Result<()> {
            let (base, theirs) = (folder::tip(store, &v1)?, folder::tip(store, &v2)?);
            // The pull merged a.txt, then was cut off before folder.json.
            merge_into(store, &work, (&base).into(), (&theirs).into(), "r", false)?;
            let accepted = folder::accept(store, &work, (&base).into(), (&theirs).into(), "c");
            let refused = format!("{:#}", accepted.unwrap_err());
            assert!(refused.contains("Сначала завершите «Подтянуть релиз»"));
            // «Предложить» and «Опубликовать релиз» wait for it the same
            // way: half of the release is in the folder on the old base.
            let resolved = format!("{:#}", Folder::read(&work)?.resolved(&work).unwrap_err());
            assert!(resolved.contains("Сначала завершите «Подтянуть релиз»"));
            assert!(work.join(".dodged/merge-done").exists());
            let report = folder::pull(store, &work, Some(&v2), &Named::new())?;
            assert_eq!(report.conflicts, ["a.txt"]);
            Ok(())
        })?;
        let text = std::fs::read_to_string(work.join("a.txt"))?;
        assert_eq!(text.matches("<<<<<<< ").count(), 1, "{text}");
        assert_eq!(Folder::read(&work)?.pulling, None);
        Ok(())
    }

    /// The version of the release a pull laid aside is written down; it is
    /// resolved once the person removes `.dodged/theirs/<path>`.
    #[test]
    fn a_path_laid_aside_is_written_down() -> anyhow::Result<()> {
        let s = Stand::new();
        let v1 = game(&s.network(), &[("a.txt", b"a\n"), ("b.txt", b"b\n")], None);
        let v2 = game(
            &s.network(),
            &[("a.txt", b"a\n"), ("b.txt", b"b2\n")],
            Some(v1),
        );
        let work = s.dir.path().join("work");
        write(&work, &[("a.txt", b"a\n")]);
        Folder::new(network_id(), record(), &v1).write(&work)?;
        let report = s.with(|store| folder::pull(store, &work, Some(&v2), &Named::new()))?;
        assert_eq!(report.paths[0].outcome, Outcome::Theirs);
        let mut named = Folder::read(&work)?;
        assert_eq!(named.theirs, ["b.txt"]);
        assert!(named.resolved(&work).is_err());
        std::fs::remove_file(work.join(".dodged/theirs/b.txt"))?;
        assert!(named.resolved(&work).is_ok());
        named.resolve(&work);
        assert!(named.theirs.is_empty());
        Ok(())
    }

    /// «Подтянуть» of a release whose files nobody gives fails before it
    /// writes anything: `folder.json` stays without `pulling`, so «Предложить»
    /// and a later «Подтянуть» of another release are not held up.
    #[test]
    fn a_pull_without_the_files_of_the_release_leaves_the_folder() -> anyhow::Result<()> {
        let s = Stand::new();
        let v1 = game(&s.network(), &[("a.txt", b"1\n")], None);
        let v2 = game(&s.network(), &[("a.txt", b"2 unseeded\n")], Some(v1));
        let unseeded = *blake3::hash(b"2 unseeded\n").as_bytes();
        std::fs::remove_file(dodged_net::tree::object_path(&s.network(), &unseeded))?;
        let work = s.dir.path().join("work");
        write(&work, &[("a.txt", b"1\n")]);
        let named = Folder::new(network_id(), record(), &v1);
        named.write(&work)?;
        let pulled = s.with(|store| folder::pull(store, &work, Some(&v2), &Named::new()));
        assert!(pulled.is_err());
        assert_eq!(Folder::read(&work)?, named, "no `pulling`");
        assert!(!work.join(".dodged/merge-done").exists());
        assert!(named.resolved(&work).is_ok());
        Ok(())
    }

    /// A «Принять» cut off in the middle wrote paths no list of
    /// `folder.json` names yet: the journal it left joins its conflicts to
    /// the lists, so «Предложить» and «Опубликовать релиз» wait for their
    /// markers, also after another merge replaced that journal.
    #[test]
    fn a_cut_off_accept_holds_the_offer_back() -> anyhow::Result<()> {
        let s = Stand::new();
        let old = listing(&s.network(), &[("a.txt", b"1\n2\n3\n"), ("b.txt", b"b\n")]);
        let new = listing(
            &s.network(),
            &[("a.txt", b"1\ntheirs\n3\n"), ("b.txt", b"b\n")],
        );
        let other = listing(&s.network(), &[("a.txt", b"1\n2\n3\n"), ("b.txt", b"c\n")]);
        let work = s.dir.path().join("work");
        write(&work, &[("a.txt", b"1\nmine\n3\n"), ("b.txt", b"b\n")]);
        Folder::new(network_id(), record(), &[1; 32]).write(&work)?;
        let refusal = |work: &Path| -> anyhow::Result<String> {
            let refused = Folder::read(work)?.resolved(work).unwrap_err();
            Ok(format!("{refused:#}"))
        };
        s.with(|store| -> anyhow::Result<()> {
            let (base, theirs) = sides(&old, &new);
            // The merge wrote a.txt with markers, then «Принять» was cut off
            // before folder.json.
            merge_into(store, &work, base, theirs, "change 1", true)?;
            assert!(Folder::read(&work)?.conflicts.is_empty());
            assert!(refusal(&work)?.contains("a.txt"));
            // Another offer accepted: its journal replaces the cut-off one.
            let b = Side {
                root: [3; 32],
                source: &other,
            };
            let report = folder::accept(store, &work, base, b, "change 2")?;
            assert_eq!(report.conflicts, ["a.txt"]);
            Ok(())
        })?;
        assert!(!work.join(".dodged/merge-done").exists());
        assert_eq!(Folder::read(&work)?.conflicts, ["a.txt"]);
        let resolved = refusal(&work)?;
        assert!(
            resolved.contains("метки конфликта") && resolved.contains("a.txt"),
            "{resolved}"
        );
        // Resolved by the person: nothing holds the offer back.
        write(&work, &[("a.txt", b"1\nmine\n3\n")]);
        assert!(Folder::read(&work)?.resolved(&work).is_ok());
        Ok(())
    }

    /// The packs a commit of «История» reads are entered as used: they go
    /// into the showcase cache and leave it by its rule.
    #[test]
    fn the_packs_of_a_commit_diff_are_entered_as_used() -> anyhow::Result<()> {
        let s = Stand::new();
        let v1 = game(&s.network(), &[("a.txt", b"one\n")], None);
        let v2 = game(&s.network(), &[("a.txt", b"two\n")], Some(v1));
        s.with(|store| -> anyhow::Result<()> {
            let (old, new) = (folder::tip(store, &v1)?, folder::tip(store, &v2)?);
            history::trees(store, Some(&old), &new)?;
            Ok(())
        })?;
        let used: Vec<Hash> = s.used.lock().unwrap().iter().map(|u| u.0).collect();
        let fetched = s.fetched.lock().unwrap().clone();
        assert!(fetched.contains(blake3::hash(b"two\n").as_bytes()));
        assert!(
            fetched.iter().all(|hash| used.contains(hash)),
            "{fetched:?}"
        );
        Ok(())
    }

    /// A folder of the record in another network is not its working folder.
    #[test]
    fn a_folder_of_another_network_is_not_of_the_record() {
        let ours = Folder::new(network_id(), record(), &[0x22; 32]);
        assert!(ours.is_of(record()));
        assert!(!ours.is_of(GameKey([0x33; 32])));
        let other = Folder::new(network_id().wrapping_add(1), record(), &[0x22; 32]);
        assert!(!other.is_of(record()));
    }

    /// B-06: every write into the folder goes through `folder::place`. A
    /// junction `.dodged` or `.dodged/theirs` to someone else's folder is
    /// refused, a hard link `.dodged/AGENTS.md` is replaced, not written
    /// through: the other files stay as they were.
    #[test]
    fn a_link_in_the_folder_is_never_written_through() -> anyhow::Result<()> {
        use super::super::store::{agent_guide, AGENTS};
        let s = Stand::new();
        let theirs_dir = s.dir.path().join("theirs");
        write(
            &theirs_dir,
            &[(".gitignore", b"mine\n"), ("AGENTS.md", b"mine\n")],
        );
        let untouched = |dir: &Path| {
            assert_eq!(std::fs::read(dir.join(".gitignore")).unwrap(), b"mine\n");
            assert_eq!(std::fs::read(dir.join("AGENTS.md")).unwrap(), b"mine\n");
        };

        // `.dodged` is a junction: nothing of the launcher's is written.
        let work = s.dir.path().join("work");
        write(&work, &[("a.txt", b"a\n")]);
        junction(&work.join(".dodged"), &theirs_dir);
        assert!(agent_guide(&work).is_err());
        assert!(Folder::new(network_id(), record(), &[1; 32])
            .write(&work)
            .is_err());
        let old = listing(&s.network(), &[("a.txt", b"a\n")]);
        let new = listing(&s.network(), &[("a.txt", b"theirs\n")]);
        let merged = s.with(|store| {
            let (base, theirs) = sides(&old, &new);
            merge_into(store, &work, base, theirs, "release 7", false)
        });
        assert!(merged.is_err());
        untouched(&theirs_dir);
        assert_eq!(std::fs::read_dir(&theirs_dir)?.count(), 2);

        // `.dodged/AGENTS.md` is a hard link: replaced beside, the other
        // file stays.
        let linked = s.dir.path().join("linked");
        write(&linked, &[("a.txt", b"a\n")]);
        std::fs::create_dir_all(linked.join(".dodged"))?;
        std::fs::hard_link(
            theirs_dir.join("AGENTS.md"),
            linked.join(".dodged/AGENTS.md"),
        )?;
        agent_guide(&linked)?;
        assert_eq!(
            std::fs::read_to_string(linked.join(".dodged/AGENTS.md"))?,
            AGENTS
        );
        untouched(&theirs_dir);

        // `.dodged/theirs` is a junction: their version is not laid there.
        let aside = s.dir.path().join("aside");
        write(&aside, &[("a.txt", b"mine\n")]);
        std::fs::create_dir_all(aside.join(".dodged"))?;
        junction(&aside.join(".dodged/theirs"), &theirs_dir);
        let binary = listing(&s.network(), &[("a.txt", b"\0theirs")]);
        let merged = s.with(|store| {
            let (base, theirs) = sides(&old, &binary);
            merge_into(store, &aside, base, theirs, "release 7", false)
        });
        assert!(merged.is_err());
        assert_eq!(std::fs::read(aside.join("a.txt"))?, b"mine\n");
        untouched(&theirs_dir);
        assert_eq!(std::fs::read_dir(&theirs_dir)?.count(), 2);

        // An entry point behind a symbolic link is the person's own (a
        // symbolic link to a file needs the right to make one: without it
        // the skip is said on stderr).
        let entry = s.dir.path().join("entry");
        write(&entry, &[("a.txt", b"a\n")]);
        let target = theirs_dir.join("AGENTS.md");
        match std::os::windows::fs::symlink_file(&target, entry.join("CLAUDE.local.md")) {
            Ok(()) => {
                agent_guide(&entry)?;
                untouched(&theirs_dir);
            }
            Err(error) => eprintln!("пропуск: ссылка на файл CLAUDE.local.md — {error}"),
        }
        Ok(())
    }
}
