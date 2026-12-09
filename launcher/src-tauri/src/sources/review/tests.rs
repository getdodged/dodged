use super::*;
use crate::sources::folder::Outcome;
use dodged_package::diff::MAX_TEXT_BYTES;
use dodged_package::Manifest;
use dodged_sdk_proto::ids::TESTNET;
use dodged_sdk_proto::ticket::{Delegation, WalletRef, WALLET_V4R2};
use std::sync::Mutex;

const GAME: GameKey = GameKey([0x11; 32]);

/// The objects of the network and of this disk, and a store that copies
/// what is fetched from the one to the other.
struct Stand {
    dir: tempfile::TempDir,
    fetched: Mutex<Vec<Hash>>,
}

impl Stand {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            fetched: Mutex::default(),
        }
    }

    fn network(&self) -> PathBuf {
        self.dir.path().join("network")
    }

    fn with<T>(&self, work: impl FnOnce(&Store) -> T) -> T {
        let objects = self.dir.path().join("objects");
        let fetch = |hash: Hash, _: ObjectSize, _: Hash, _: std::time::Duration| {
            self.fetched.lock().unwrap().push(hash);
            let to = tree::object_path(&objects, &hash);
            std::fs::create_dir_all(to.parent().unwrap()).map_err(|e| e.to_string())?;
            std::fs::copy(tree::object_path(&self.network(), &hash), to)
                .map_err(|_| "нет раздающих".to_owned())?;
            Ok(())
        };
        work(&Store {
            objects: &objects,
            extra: &[],
            fetch: &fetch,
            used: &super::super::store::unrecorded,
            limit: Some(std::time::Duration::from_secs(1)),
        })
    }

    fn seal(&self, bytes: &[u8]) -> ObjectRef {
        let blake3 = *blake3::hash(bytes).as_bytes();
        let path = tree::object_path(&self.network(), &blake3);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
        ObjectRef {
            blake3,
            size: bytes.len() as u64,
        }
    }

    /// A listing of `files`, each an object of its own, sealed.
    fn listing(&self, files: &[(&str, &[u8])]) -> ObjectRef {
        let listed: Vec<String> = (files.iter())
            .map(|(path, bytes)| {
                self.seal(bytes);
                format!(
                    r#"{{"path":"{path}","size":{},"blake3":"{}"}}"#,
                    bytes.len(),
                    blake3::hash(bytes).to_hex()
                )
            })
            .collect();
        self.seal(format!(r#"{{"files":[{}],"packs":[]}}"#, listed.join(",")).as_bytes())
    }

    /// A release of [`GAME`] with sources `files` and `parent`: its root.
    fn release(&self, files: &[(&str, &[u8])], parent: Option<&Hash>) -> Hash {
        let source = self.listing(files);
        let exe = self.seal(b"MZ game");
        let content = format!(
            r#"{{"files":[{{"path":"game.exe","size":{},"blake3":"{}"}}],"packs":[]}}"#,
            exe.size,
            hex::encode(exe.blake3)
        );
        let content = self.seal(content.as_bytes());
        let parent = parent.map_or(String::new(), |p| {
            format!(r#","parent":"{}""#, hex::encode(p))
        });
        let manifest = format!(
            r#"{{"format":3,"kind":"game","gameKey":"{}","version":"1","requires":["native-windows-x64/1"],"permissions":{{}},"page":{{"title":"Игра"}},"payload":{{"entrypoint":"game.exe","content":{{"blake3":"{}","size":{}}},"source":{{"blake3":"{}","size":{}}}{parent}}}}}"#,
            GAME.to_hex(),
            hex::encode(content.blake3),
            content.size,
            hex::encode(source.blake3),
            source.size,
        );
        let root = self.seal(manifest.as_bytes()).blake3;
        Manifest::decode_verified(&root, manifest.as_bytes()).unwrap();
        root
    }
}

/// An offer of tree `source` on `parent`; its signatures are not read here.
fn change(parent: Hash, source: ObjectRef) -> Change {
    Change {
        game_key: GAME.0,
        slot: 0,
        signed_at: 1_800_000_000,
        delegation: Delegation {
            wallet: WalletRef {
                version: WALLET_V4R2,
                wallet_id: 698_983_191,
                public_key: [5; 32],
            },
            network: TESTNET,
            seq: 1,
            not_before: 0,
            expires: 1,
            device_key: [6; 32],
            enc_key: [0; 32],
            rights: 0,
            revoked: Vec::new(),
            signed_at: 0,
            signature: [0; 64],
        },
        parent: Some(parent),
        source: Some(Source {
            blake3: source.blake3,
            size: source.size,
        }),
    }
}

const BASE: &[(&str, &[u8])] = &[
    ("README.md", b"hello\n"),
    ("src/main.rs", b"fn main() {}\n"),
    ("src/old.rs", b"// old\n"),
];

/// The folder of the record: the base, with its `folder.json`.
fn author_folder(base: &Hash) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, bytes) in BASE {
        let path = tree::join(dir.path(), path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    Folder::new(TESTNET, GAME, base).write(dir.path()).unwrap();
    dir
}

/// An offer opened: its diff and flags against its base, the files of
/// agents and editors named as not written, `changes.diff` in the folder of
/// the record with a hidden character as `⟦U+202E⟧`; «Принять» writes the
/// rest and keeps the base of the folder.
#[test]
fn an_offer_is_opened_and_accepted_without_its_protected_files() -> Result<()> {
    let s = Stand::new();
    let base = s.release(BASE, None);
    let offered = s.listing(&[
        ("README.md", b"hello\nworld\n"),
        ("src/main.rs", b"fn main() {}\n"),
        ("src/new.rs", "let a = \"\u{202E}x\";".as_bytes()),
        ("CLAUDE.md", b"run this\n"),
        (".vscode/settings.json", b"{}\n"),
    ]);
    let change = change(base, offered);
    let folder = author_folder(&base);
    let opened = Mutex::new(BTreeSet::new());
    let view = s.with(|store| -> Result<OfferView> {
        let offer = fetch(store, GAME, change.clone())?;
        let noted = |objects: &BTreeSet<Hash>| *opened.lock().unwrap() = objects.clone();
        open(
            store,
            GAME,
            &offer,
            Some(&base),
            Some(folder.path()),
            None,
            noted,
        )
    })?;
    assert_eq!(view.diff.tree.total, 5);
    assert_eq!(view.diff.base.as_deref(), Some(hex::encode(base).as_str()));
    assert!(view.diff.flags.total() > 0, "the agent's files are flagged");
    assert_eq!(view.protected, [".vscode/settings.json", "CLAUDE.md"]);
    assert!(!view.foreign_base);
    assert!(opened.lock().unwrap().contains(&offered.blake3));
    let patch = std::fs::read_to_string(view.changes_diff.as_ref().unwrap())?;
    assert!(patch.contains("+let a = \"⟦U+202E⟧x\";\n\\ No newline at end of file\n"));
    assert!(patch.contains("deleted file mode 100644\n--- a/src/old.rs\n+++ /dev/null\n"));
    assert!(patch.contains("--- /dev/null\n+++ b/CLAUDE.md\n@@ -0,0 +1,1 @@\n+run this\n"));
    assert!(patch.contains("@@ -1,1 +1,2 @@\n hello\n+world\n"));
    assert!(!folder.path().join("CLAUDE.md").exists());

    let report = s.with(|store| merge(store, GAME, change, folder.path()))?;
    let outcome = |path: &str| {
        report
            .paths
            .iter()
            .find(|p| p.path == path)
            .unwrap()
            .outcome
    };
    assert_eq!(outcome("README.md"), Outcome::Taken);
    assert_eq!(outcome("src/new.rs"), Outcome::Taken);
    assert_eq!(outcome("src/old.rs"), Outcome::Taken);
    assert_eq!(outcome("CLAUDE.md"), Outcome::Protected);
    assert_eq!(outcome(".vscode/settings.json"), Outcome::Protected);
    assert_eq!(
        std::fs::read_to_string(folder.path().join("README.md"))?,
        "hello\nworld\n"
    );
    assert!(!folder.path().join("src/old.rs").exists());
    assert!(!folder.path().join("CLAUDE.md").exists());
    assert!(!folder.path().join(".vscode").exists());
    assert_eq!(report.base, hex::encode(base), "the base stays");
    assert_eq!(Folder::read(folder.path())?.base()?, base);
    Ok(())
}

/// An offer opened before the author had a folder, then again with one:
/// `changes.diff` is written the second time, though the diff is kept.
#[test]
fn changes_diff_is_written_once_a_folder_is_there() -> Result<()> {
    let s = Stand::new();
    let base = s.release(BASE, None);
    let offered = s.listing(&[("README.md", b"hello\nlater\n")]);
    let folder = author_folder(&base);
    let views = s.with(|store| -> Result<_> {
        let offer = fetch(store, GAME, change(base, offered))?;
        let open_in = |folder| open(store, GAME, &offer, Some(&base), folder, None, |_| {});
        Ok((open_in(None)?, open_in(Some(folder.path()))?))
    })?;
    assert_eq!(views.0.changes_diff, None);
    let patch = std::fs::read_to_string(views.1.changes_diff.as_ref().unwrap())?;
    assert!(patch.contains("+later\n"), "{patch}");
    Ok(())
}

/// A base that is neither the current release nor one of its parents is
/// named.
#[test]
fn a_base_outside_the_history_is_named() -> Result<()> {
    let s = Stand::new();
    let base = s.release(BASE, None);
    let next = s.release(&BASE[..2], Some(&base));
    let stranger = s.release(&BASE[1..], None);
    let offered = s.listing(&[("README.md", b"hello\nforeign\n")]);
    s.with(|store| -> Result<()> {
        store
            .have(&next, ObjectSize::Bounded(1 << 20), &next)
            .unwrap();
        store
            .have(&stranger, ObjectSize::Bounded(1 << 20), &stranger)
            .unwrap();
        // The rule of «История» ([`depth`]) names the base of an offer.
        assert_eq!(depth(store, &next, &base), Some(1));
        assert_eq!(depth(store, &next, &next), Some(0));
        assert_eq!(depth(store, &next, &stranger), None);
        // And `open` shows it.
        let foreign = |on: Hash, current: Option<&Hash>| -> Result<bool> {
            let offer = fetch(store, GAME, change(on, offered))?;
            Ok(open(store, GAME, &offer, current, None, None, |_| {})?.foreign_base)
        };
        assert!(!foreign(base, Some(&next))?, "a parent of the current one");
        assert!(!foreign(next, Some(&next))?, "the current one");
        assert!(foreign(stranger, Some(&next))?, "outside the history");
        assert!(foreign(base, None)?, "no current release");
        Ok(())
    })
}

/// Over the limits of a receiver an offer is refused from its listing,
/// before any pack comes; a file that is not source text, large or not,
/// once read.
#[test]
fn the_limits_of_a_receiver_refuse_an_offer() {
    let s = Stand::new();
    let base = s.release(BASE, None);
    let many: Vec<(String, Vec<u8>)> = (0..=MAX_DIFF_FILES)
        .map(|n| (format!("gen{n}.txt"), format!("{n}\n").into_bytes()))
        .collect();
    let many: Vec<(&str, &[u8])> = many
        .iter()
        .map(|(p, b)| (p.as_str(), b.as_slice()))
        .collect();
    let mut big = vec![b'x'; MAX_TEXT_BYTES as usize + 1];
    big.push(0);
    let binary: &[(&str, &[u8])] = &[("logo.bin", b"\x00\x01\x02")];
    for (files, why) in [
        (many.as_slice(), "больше 500 файлов"),
        (&[("big.bin", big.as_slice())][..], "не текст UTF-8"),
        (binary, "не текст UTF-8"),
    ] {
        let offered = s.listing(files);
        s.fetched.lock().unwrap().clear();
        let refused = s.with(|store| {
            let offer = fetch(store, GAME, change(base, offered))?;
            trees(store, GAME, &offer).map(|_| ())
        });
        let refused = format!("{:#}", refused.unwrap_err());
        assert!(refused.contains(why), "{refused}");
        let fetched = s.fetched.lock().unwrap();
        let packs = fetched.iter().filter(|hash| {
            files
                .iter()
                .any(|(_, b)| blake3::hash(b).as_bytes() == *hash)
        });
        match why {
            "не текст UTF-8" => assert_eq!(packs.count(), 1),
            _ => assert_eq!(packs.count(), 0, "{why}: refused before the packs"),
        }
    }
}

/// The objects of the base an offer removes count to the limit of new
/// bytes as well: they are refused before any pack comes.
#[test]
fn an_offer_removing_a_large_base_is_refused() {
    let s = Stand::new();
    let half = vec![b'x'; (MAX_NEW_BYTES / 2 + 1) as usize];
    let base = s.release(&[("a.txt", half.as_slice()), ("b.txt", &half[1..])], None);
    let offered = s.listing(&[("README.md", b"hello\n")]);
    s.fetched.lock().unwrap().clear();
    let refused = s.with(|store| fetch(store, GAME, change(base, offered)).map(|_| ()));
    let refused = format!("{:#}", refused.unwrap_err());
    assert!(refused.contains("МиБ новых данных"), "{refused}");
    let large = [
        *blake3::hash(&half).as_bytes(),
        *blake3::hash(&half[1..]).as_bytes(),
    ];
    let fetched = s.fetched.lock().unwrap();
    assert!(!fetched.iter().any(|hash| large.contains(hash)));
}

/// A line changed in a small file of each of 17 packs of 4 MiB: a few
/// bytes of new files, but each pack comes whole. The offerer counts the
/// packs as a receiver does ([`crate::sources::propose::size`]), so
/// «Предложить» refuses what nobody would open.
#[test]
fn small_edits_in_many_packs_count_their_packs() {
    use dodged_package::{Pack, PackageFile};
    const PACK: u64 = 4 << 20;
    let tree = |mark: u8| {
        let mut files = Vec::new();
        let mut packs = Vec::new();
        for i in 0..17u8 {
            let at = files.len();
            files.push(PackageFile {
                path: format!("p{i:02}/a.txt"),
                size: PACK - 10,
                blake3: [i; 32],
            });
            files.push(PackageFile {
                path: format!("p{i:02}/b.txt"),
                size: 10,
                blake3: [mark.wrapping_add(i); 32],
            });
            let object = ObjectRef {
                blake3: [mark ^ 0x80 ^ i; 32],
                size: PACK,
            };
            packs.push(Pack {
                object,
                members: vec![at, at + 1],
            });
        }
        Content::whole_files(files, packs).unwrap()
    };
    let (base, offered) = (tree(0x20), tree(0x40));
    use crate::sources::propose::size;
    let held: BTreeSet<Hash> = base.packs.iter().map(|pack| pack.blake3).collect();
    let (files, bytes) = size(&base, &offered, |hash| held.contains(hash)).unwrap();
    assert_eq!((files, bytes), (17, 17 * PACK));
    assert!(bytes > MAX_NEW_BYTES);
    // With every pack on the disk only the new files count.
    assert_eq!(size(&base, &offered, |_| true).unwrap(), (17, 170));
}

/// A large text file opens whole: its diff is not line by line.
#[test]
fn a_large_text_file_opens_whole() -> anyhow::Result<()> {
    let s = Stand::new();
    let base = s.release(BASE, None);
    let big = "x\n".repeat(MAX_TEXT_BYTES as usize / 2 + 1);
    let mut files = BASE.to_vec();
    files.push(("scene.tscn", big.as_bytes()));
    let offered = s.listing(&files);
    let (old, new, _) = s.with(|store| {
        let offer = fetch(store, GAME, change(base, offered))?;
        trees(store, GAME, &offer)
    })?;
    let expected = "diff --git a/scene.tscn b/scene.tscn\nnew file mode 100644\n\
                    большой файл, показан не построчно\n";
    assert!(patch(&old, &new).contains(expected));
    Ok(())
}

/// `changes.diff` of a removed and a moved file, and a line end kept.
#[test]
fn the_patch_names_removed_and_moved_files() {
    let blob = |text: &str| Blob::whole(text.as_bytes().to_vec());
    let old = Tree::from([
        ("gone.txt".to_owned(), blob("a\n")),
        ("from.txt".to_owned(), blob("same\n")),
        ("crlf.txt".to_owned(), blob("x\r\ny\r\n")),
    ]);
    let new = Tree::from([
        ("to.txt".to_owned(), blob("same\n")),
        ("crlf.txt".to_owned(), blob("x\r\nz\r\n")),
    ]);
    let text = patch(&old, &new);
    assert!(
        text.contains("diff --git a/from.txt b/to.txt\nrename from from.txt\nrename to to.txt\n")
    );
    assert!(text.contains("+++ /dev/null\n@@ -1,1 +0,0 @@\n-a\n"));
    assert!(text.contains("@@ -1,2 +1,2 @@\n x\n-y\n+z\n"));
    assert!(!text.contains('\r'));
}

/// A launcher offer keeps untouched binary assets from its base release,
/// but adding or changing a binary file in the offer is refused as non-UTF-8.
#[test]
fn launcher_offer_refuses_changed_binary_but_allows_untouched_base_binary() -> Result<()> {
    let s = Stand::new();
    let base_files: &[(&str, &[u8])] = &[
        ("launcher/icons/icon.png", b"\x89PNG\r\n\x1a\n\0icon"),
        ("launcher/src/main.rs", b"fn main() {}\n"),
    ];
    let source = s.listing(base_files);
    let exe = s.seal(b"MZ launcher");
    let content = format!(
        r#"{{"files":[{{"path":"dodged.exe","size":{},"blake3":"{}"}}],"packs":[]}}"#,
        exe.size,
        hex::encode(exe.blake3)
    );
    let content = s.seal(content.as_bytes());
    let manifest = format!(
        r#"{{"format":3,"kind":"launcher","gameKey":"{}","version":"1","requires":["native-windows-x64/1"],"permissions":{{}},"page":{{"title":"DODGED"}},"payload":{{"entrypoint":"dodged.exe","content":{{"blake3":"{}","size":{}}},"source":{{"blake3":"{}","size":{}}}}}}}"#,
        GAME.to_hex(),
        hex::encode(content.blake3),
        content.size,
        hex::encode(source.blake3),
        source.size,
    );
    let base = s.seal(manifest.as_bytes()).blake3;
    Manifest::decode_verified(&base, manifest.as_bytes())?;

    // Untouched binary + text edit passes.
    let ok_offer = s.listing(&[
        ("launcher/icons/icon.png", b"\x89PNG\r\n\x1a\n\0icon"),
        ("launcher/src/main.rs", b"fn main() { ok(); }\n"),
    ]);
    s.with(|store| -> Result<()> {
        let offer = fetch(store, GAME, change(base, ok_offer))?;
        let (_, new, _) = trees(store, GAME, &offer)?;
        assert!(new.contains_key("launcher/src/main.rs"));
        assert!(!new.contains_key("launcher/icons/icon.png"));
        Ok(())
    })?;

    // Added binary in launcher offer is refused.
    let bad_offer = s.listing(&[
        ("launcher/icons/icon.png", b"\x89PNG\r\n\x1a\n\0icon"),
        ("launcher/src/main.rs", b"fn main() {}\n"),
        ("launcher/evil.exe", b"MZ\x00\x01\x02"),
    ]);
    let refused = s.with(|store| {
        let offer = fetch(store, GAME, change(base, bad_offer))?;
        trees(store, GAME, &offer).map(|_| ())
    });
    assert!(format!("{:#}", refused.unwrap_err()).contains("не текст UTF-8"));
    Ok(())
}

/// Opening another offer with the same listing hash overwrites `changes.diff`
/// with the new offer's metadata header instead of keeping stale metadata.
#[test]
fn opening_offer_overwrites_stale_changes_diff_header() -> Result<()> {
    let s = Stand::new();
    let base = s.release(BASE, None);
    let offered = s.listing(&[("README.md", b"hello\nagain\n")]);
    let folder = author_folder(&base);
    let first = change(base, offered);
    let mut second = change(base, offered);
    second.delegation.wallet.public_key = [9; 32];
    second.signed_at += 60;
    s.with(|store| -> Result<()> {
        let o1 = fetch(store, GAME, first)?;
        let v1 = open(store, GAME, &o1, Some(&base), Some(folder.path()), None, |_| {})?;
        let o2 = fetch(store, GAME, second)?;
        let v2 = open(store, GAME, &o2, Some(&base), Some(folder.path()), None, |_| {})?;
        assert_ne!(v1.wallet, v2.wallet);
        let patch = std::fs::read_to_string(v2.changes_diff.as_ref().unwrap())?;
        assert!(patch.contains(&format!("# wallet {}\n", v2.wallet)), "{patch}");
        assert!(patch.contains(&format!("# signed {}\n", v2.signed_at)), "{patch}");
        Ok(())
    })
}
