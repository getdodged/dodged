use super::{
    commit_diff, file_history, history_text, included, name, page, read, write_history, Named,
    HISTORY_PAGE,
};
use crate::sources::history::{steps, End, Kind};
use crate::sources::store::Store;
use anyhow::Result;
use dodged_net::tree;
use dodged_package::{Hash, ObjectRef};
use dodged_sdk_proto::ids::GameKey;
use std::path::{Path, PathBuf};

const GAME: GameKey = GameKey([0x11; 32]);

fn seal(objects: &Path, bytes: &[u8]) -> ObjectRef {
    let blake3 = *blake3::hash(bytes).as_bytes();
    let path = tree::object_path(objects, &blake3);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
    ObjectRef {
        blake3,
        size: bytes.len() as u64,
    }
}

fn listing(network: &Path, files: &[(&str, &[u8])]) -> ObjectRef {
    let listed: Vec<String> = (files.iter())
        .map(|(path, bytes)| {
            seal(network, bytes);
            format!(
                r#"{{"path":"{path}","size":{},"blake3":"{}"}}"#,
                bytes.len(),
                blake3::hash(bytes).to_hex()
            )
        })
        .collect();
    let json = format!(r#"{{"files":[{}],"packs":[]}}"#, listed.join(","));
    seal(network, json.as_bytes())
}

/// A release of record `record` with sources `files` (none — without
/// sources) upon `parent`, sealed in `network`: its root.
fn release(
    network: &Path,
    record: u8,
    version: &str,
    files: Option<&[(&str, &[u8])]>,
    parent: Option<Hash>,
) -> Hash {
    let exe = seal(network, b"MZ game");
    let content = format!(
        r#"{{"files":[{{"path":"game.exe","size":{},"blake3":"{}"}}],"packs":[]}}"#,
        exe.size,
        hex::encode(exe.blake3)
    );
    let content = seal(network, content.as_bytes());
    let source = files
        .map(|files| listing(network, files))
        .map(|s| {
            format!(
                r#","source":{{"blake3":"{}","size":{}}}"#,
                hex::encode(s.blake3),
                s.size
            )
        })
        .unwrap_or_default();
    let parent = parent
        .map(|p| format!(r#","parent":"{}""#, hex::encode(p)))
        .unwrap_or_default();
    let manifest = format!(
        r#"{{"format":3,"kind":"game","gameKey":"{}","version":"{version}","requires":["native-windows-x64/1"],"permissions":{{}},"page":{{"title":"Игра"}},"payload":{{"entrypoint":"game.exe","content":{{"blake3":"{}","size":{}}}{source}{parent}}}}}"#,
        hex::encode([record; 32]),
        hex::encode(content.blake3),
        content.size,
    );
    seal(network, manifest.as_bytes()).blake3
}

struct Stand(tempfile::TempDir);

impl Stand {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn network(&self) -> PathBuf {
        self.0.path().join("network")
    }
    fn objects(&self) -> PathBuf {
        self.0.path().join("objects")
    }
    /// A store whose fetch copies an object from the network, as the role
    /// would.
    fn with<T>(&self, work: impl FnOnce(&Store) -> T) -> T {
        let fetch = |hash: Hash, _, _, _| {
            let to = tree::object_path(&self.objects(), &hash);
            std::fs::create_dir_all(to.parent().unwrap()).map_err(|e| e.to_string())?;
            std::fs::copy(tree::object_path(&self.network(), &hash), to)
                .map_err(|_| "нет раздающих".to_owned())?;
            Ok(())
        };
        work(&Store {
            objects: &self.objects(),
            extra: &[],
            fetch: &fetch,
            used: &crate::sources::store::unrecorded,
            limit: Some(std::time::Duration::from_secs(1)),
        })
    }
}

/// Three releases: the history is three commits, newest first, each with
/// the files that differ from its parent; the first names no parent.
#[test]
fn the_history_is_the_chain_of_parents_with_the_files_changed() -> Result<()> {
    let s = Stand::new();
    let n = s.network();
    let one = release(&n, 0x11, "1.0", Some(&[("a", b"1"), ("b", b"2")]), None);
    let two = release(
        &n,
        0x11,
        "1.1",
        Some(&[("a", b"1"), ("b", b"3")]),
        Some(one),
    );
    let three = release(
        &n,
        0x11,
        "1.2",
        Some(&[("b", b"3"), ("c", b"4")]),
        Some(two),
    );

    let history = s.with(|store| page(store, GAME, &three, None))?;
    let got: Vec<_> = (history.commits.iter())
        .map(|c| (c.version.as_str(), c.files, c.other_record))
        .collect();
    assert_eq!(
        got,
        [
            ("1.2", Some(2), false),
            ("1.1", Some(1), false),
            ("1.0", Some(2), false)
        ]
    );
    assert_eq!(history.commits[0].manifest, hex::encode(three));
    assert_eq!(history.commits[2].parent, None);
    assert_eq!((history.next, history.end), (None, Some("first")));

    // A hash that is not in the history is refused.
    let stranger = release(&n, 0x11, "9", Some(&[("x", b"9")]), None);
    assert!(s
        .with(|store| page(store, GAME, &three, Some(&stranger)))
        .is_err());
    assert!(s
        .with(|store| commit_diff(store, &three, &stranger, None, None))
        .is_err());
    Ok(())
}

/// A parent nobody gives ends the page with `missing` and the hash to
/// retry from; once it came, the history goes on from there. A release of
/// another record is marked; a parent without sources ends the history.
#[test]
fn a_missing_parent_and_another_record_end_or_mark_the_history() -> Result<()> {
    let s = Stand::new();
    let n = s.network();
    let bare = release(&n, 0x22, "0.9", None, None);
    let fork = release(&n, 0x22, "1.0", Some(&[("a", b"1")]), Some(bare));
    let mine = release(&n, 0x11, "1.1", Some(&[("a", b"2")]), Some(fork));
    let hidden = tree::object_path(&n, &fork);
    let kept = std::fs::read(&hidden)?;
    std::fs::remove_file(&hidden)?;

    let history = s.with(|store| page(store, GAME, &mine, None))?;
    assert_eq!(history.commits.len(), 1);
    assert_eq!(history.commits[0].files, None);
    assert_eq!(history.next, Some(hex::encode(fork)));
    assert_eq!(history.end, Some("missing"));

    std::fs::write(&hidden, kept)?;
    let more = s.with(|store| page(store, GAME, &mine, Some(&fork)))?;
    assert_eq!(more.commits.len(), 1);
    assert!(more.commits[0].other_record);
    assert_eq!(more.commits[0].files, Some(1));
    assert_eq!((more.next, more.end), (None, Some("noSources")));
    Ok(())
}

/// Forty releases: a page of 32 and the hash to go on, then the last 8.
#[test]
fn the_history_comes_by_pages() -> Result<()> {
    let s = Stand::new();
    let n = s.network();
    let mut at = None;
    for i in 0..40u32 {
        let bytes = i.to_string();
        at = Some(release(
            &n,
            0x11,
            &format!("{i}"),
            Some(&[("v", bytes.as_bytes())]),
            at,
        ));
    }
    let tip = at.unwrap();
    let first = s.with(|store| page(store, GAME, &tip, None))?;
    assert_eq!(first.commits.len(), HISTORY_PAGE);
    assert_eq!(first.end, None);
    let next: Hash = hex::decode(first.next.unwrap())?.try_into().unwrap();
    let second = s.with(|store| page(store, GAME, &tip, Some(&next)))?;
    assert_eq!(second.commits.len(), 8);
    assert_eq!(second.commits[7].version, "0");
    assert_eq!(second.end, Some("first"));
    Ok(())
}

/// A commit opens as its diff against its parent; the first one against
/// nothing, every file added; one file of it comes whole.
#[test]
fn a_commit_opens_as_its_diff_against_its_parent() -> Result<()> {
    let s = Stand::new();
    let n = s.network();
    let one = release(&n, 0x11, "1.0", Some(&[("a.txt", b"x\ny\n")]), None);
    let two = release(
        &n,
        0x11,
        "1.1",
        Some(&[("a.txt", b"x\nz\n"), ("b.txt", b"new\n")]),
        Some(one),
    );

    let diff = s.with(|store| commit_diff(store, &two, &two, None, None))?;
    assert_eq!(
        (diff.base_kind, diff.base),
        ("parent", Some(hex::encode(one)))
    );
    let files: Vec<_> = diff.tree.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(files, ["a.txt", "b.txt"]);
    assert_eq!((diff.tree.added, diff.tree.removed), (2, 1));

    // The history counts nothing: the numbers come once the diff was opened.
    let history = s.with(|store| page(store, GAME, &two, None))?;
    let stats = history.commits[0].stats.as_ref().expect("opened");
    assert_eq!((stats.files, stats.added, stats.removed), (2, 2, 1));
    assert_eq!(history.commits[1].stats, None);

    let whole = s.with(|store| commit_diff(store, &two, &two, None, Some("a.txt")))?;
    assert_eq!(whole.tree.files.len(), 1);

    let root = s.with(|store| commit_diff(store, &two, &one, None, None))?;
    assert_eq!((root.base_kind, root.base), ("none", None));
    assert_eq!(root.tree.files.len(), 1);
    assert_eq!(root.tree.added, 2);
    Ok(())
}

/// A commit gets the number and date a proven read named it with; a fork's
/// release under it is of another record and keeps none, and so does a
/// release no read named.
#[test]
fn commits_are_named_by_the_proven_reads_of_their_record() -> Result<()> {
    let s = Stand::new();
    let n = s.network();
    let fork = release(&n, 0x22, "1.0", Some(&[("a", b"1")]), None);
    let five = release(&n, 0x11, "5", Some(&[("a", b"2")]), Some(fork));
    let six = release(&n, 0x11, "6", Some(&[("a", b"3")]), Some(five));
    let known: Named = [(six, (6, 600)), (fork, (1, 100))]
        .map(|(root, named)| (hex::encode(root), named))
        .into();
    let mut history = s.with(|store| page(store, GAME, &six, None))?;
    name(&mut history, &known);
    let got: Vec<_> = (history.commits.iter())
        .map(|c| (c.release_id, c.activation_at))
        .collect();
    assert_eq!(got, [(Some(6), Some(600)), (None, None), (None, None)]);
    Ok(())
}

/// Three releases: a path added, one left alone, one changed, one removed;
/// a parent that did not come ends the steps before the release above it.
#[test]
fn steps_are_the_paths_each_release_changed() -> Result<()> {
    let s = Stand::new();
    let n = s.network();
    let one = release(&n, 0x11, "1", Some(&[("a", b"1"), ("b", b"2")]), None);
    let two = release(
        &n,
        0x11,
        "2",
        Some(&[("a", b"1"), ("b", b"3"), ("c", b"4")]),
        Some(one),
    );
    let three = release(
        &n,
        0x11,
        "3",
        Some(&[("a", b"1"), ("c", b"4")]),
        Some(two),
    );
    let walk = |from: &Hash, max| s.with(|store| steps(|at| read(store, at), from, max));
    let (got, end) = walk(&three, 256);
    let got: Vec<_> = (got.iter())
        .map(|step| (step.manifest, step.changed.clone()))
        .collect();
    let paths = |list: &[(&str, Kind)]| -> Vec<(String, Kind)> {
        list.iter().map(|(p, k)| (p.to_string(), *k)).collect()
    };
    assert_eq!(
        got,
        [
            (three, paths(&[("b", Kind::Removed)])),
            (two, paths(&[("b", Kind::Changed), ("c", Kind::Added)])),
            (one, paths(&[("a", Kind::Added), ("b", Kind::Added)])),
        ]
    );
    assert_eq!(end, End::First);
    assert_eq!(walk(&three, 2).1, End::Depth);

    // The root of the first one gone: the second is left out.
    std::fs::remove_file(tree::object_path(&n, &one))?;
    std::fs::remove_file(tree::object_path(&s.objects(), &one))?;
    let (got, end) = walk(&three, 256);
    assert_eq!(got.len(), 1);
    assert_eq!(end, End::Missing);

    // «История файла» is the steps of one path.
    let stand = Stand::new();
    let n = stand.network();
    let one = release(&n, 0x11, "1", Some(&[("a", b"1"), ("b", b"2")]), None);
    let two = release(
        &n,
        0x11,
        "2",
        Some(&[("a", b"1"), ("b", b"3")]),
        Some(one),
    );
    let three = release(&n, 0x11, "3", Some(&[("a", b"1")]), Some(two));
    let known: Named = [(hex::encode(two), (7, 700))].into();
    let file = stand.with(|store| file_history(store, GAME, &known, &three, "b"));
    let got: Vec<_> = (file.rows.iter())
        .map(|row| (row.version.as_str(), row.kind))
        .collect();
    assert_eq!(
        got,
        [("3", Kind::Removed), ("2", Kind::Changed), ("1", Kind::Added)]
    );
    assert_eq!(file.end, "first");
    assert_eq!(file.rows[0].hash8, hex::encode(three)[..8]);
    // Numbered by `known` in the walk itself.
    let numbers: Vec<_> = file.rows.iter().map(|row| (row.n, row.activation_at)).collect();
    assert_eq!(numbers, [(None, None), (Some(7), Some(700)), (None, None)]);
    let a = stand.with(|store| file_history(store, GAME, &known, &three, "a"));
    assert_eq!(a.rows.len(), 1);
    Ok(())
}

/// A commit compared with its parent named as its base is the same diff as
/// by default; with an older release — that one; with a release that is not
/// below it — refused.
#[test]
fn a_commit_compares_with_any_release_below_it() -> Result<()> {
    let s = Stand::new();
    let n = s.network();
    let one = release(&n, 0x11, "1", Some(&[("a.txt", b"x\n")]), None);
    let two = release(&n, 0x11, "2", Some(&[("a.txt", b"y\n")]), Some(one));
    let three = release(
        &n,
        0x11,
        "3",
        Some(&[("a.txt", b"y\n"), ("b.txt", b"b\n")]),
        Some(two),
    );
    let diff = |manifest: &Hash, base: Option<&Hash>, path: Option<&str>| {
        s.with(|store| commit_diff(store, &three, manifest, base, path))
    };
    let by_default = diff(&three, None, None)?;
    let by_parent = diff(&three, Some(&two), None)?;
    assert_eq!(
        serde_json::to_value(&by_default)?,
        serde_json::to_value(&by_parent)?
    );
    let older = diff(&three, Some(&one), None)?;
    assert_eq!(older.base, Some(hex::encode(one)));
    let files: Vec<_> = older.tree.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(files, ["a.txt", "b.txt"]);
    assert_eq!(diff(&three, Some(&one), Some("a.txt"))?.tree.files.len(), 1);

    // Itself, a newer release, a stranger: not below it.
    let stranger = release(&n, 0x11, "9", Some(&[("x", b"9")]), None);
    for wrong in [two, three, stranger] {
        let error = diff(&two, Some(&wrong), None).err().expect("refused");
        assert_eq!(
            error.to_string(),
            "Сравнить можно только с более ранним релизом этой истории."
        );
    }
    Ok(())
}

/// `.dodged/history.txt`: the releases newest first with their numbers and
/// dates, the paths each changed, the accepted offers under the current
/// release and how the history ends; written whole again each time.
#[test]
fn history_txt_lists_the_releases_for_an_agent() -> Result<()> {
    let s = Stand::new();
    let n = s.network();
    let one = release(&n, 0x11, "1", Some(&[("a", b"1"), ("b", b"2")]), None);
    let many: Vec<(String, Vec<u8>)> = (0..203)
        .map(|i| (format!("m/{i:03}"), i.to_string().into_bytes()))
        .collect();
    let mut files: Vec<(&str, &[u8])> = vec![("a", b"1")];
    files.extend(many.iter().map(|(p, b)| (p.as_str(), b.as_slice())));
    let two = release(&n, 0x11, "2", Some(&files), Some(one));
    let known: Named = [(hex::encode(two), (7, 1_700_000_000))].into();
    let offer = ("ab".repeat(32), format!("0:{}", "cd".repeat(32)), 7);
    let (walked, end) = s.with(|store| steps(|at| read(store, at), &two, 256));
    let text = history_text(
        &walked,
        end,
        GAME,
        &known,
        std::slice::from_ref(&offer),
        1_700_086_400,
    );
    let mut expected =
        String::from("# DODGED release history, newest first. Written 2023-11-15.\n");
    expected += &format!("release 7 {} 2023-11-14\n", hex::encode(two));
    expected += "  removed b\n";
    for i in 0..199 {
        expected += &format!("  added m/{i:03}\n");
    }
    expected += "  ... 4 more\n";
    expected += &format!("  accepted {} wallet {}\n", offer.0, offer.1);
    expected += &format!("release ? {} ?\n", hex::encode(one));
    expected += "  added a\n  added b\n";
    expected += "end: first release with sources\n";
    assert_eq!(text, expected);
    assert!(text.is_ascii());

    // Written whole into `.dodged`, and again from another release.
    let folder = tempfile::tempdir()?;
    let at = folder.path().join(".dodged/history.txt");
    s.with(|store| write_history(store, folder.path(), GAME, &two, &known, &[]));
    assert!(std::fs::read_to_string(&at)?.contains("release 7 "));
    s.with(|store| write_history(store, folder.path(), GAME, &one, &known, &[]));
    let again = std::fs::read_to_string(&at)?;
    assert!(!again.contains("release 7 ") && again.contains(&hex::encode(one)));
    Ok(())
}

/// An offer accepted since №6 stands under №6 in `.dodged/history.txt`, not
/// under the current №7; one of an unnamed release stands nowhere.
#[test]
fn history_txt_puts_accepted_under_its_release() {
    let s = Stand::new();
    let n = s.network();
    let one = release(&n, 0x11, "1", Some(&[("a", b"1")]), None);
    let two = release(&n, 0x11, "2", Some(&[("a", b"2")]), Some(one));
    let known: Named = [(hex::encode(two), (7, 700)), (hex::encode(one), (6, 600))].into();
    let wallet = format!("0:{}", "cd".repeat(32));
    let offers = [
        ("ab".repeat(32), wallet.clone(), 6),
        ("ef".repeat(32), wallet.clone(), 5),
    ];
    let (walked, end) = s.with(|store| steps(|at| read(store, at), &two, 256));
    let text = history_text(&walked, end, GAME, &known, &offers, 700);
    let lines: Vec<&str> = text.lines().collect();
    let head = |n: &str| format!("release {n} ");
    let under = |n: &str| lines.iter().position(|l| l.starts_with(&head(n)));
    let accepted = (lines.iter())
        .position(|l| l.starts_with("  accepted "))
        .unwrap();
    assert!(under("6").unwrap() < accepted && under("7").unwrap() < under("6").unwrap());
    assert_eq!(
        lines[accepted],
        format!("  accepted {} wallet {wallet}", "ab".repeat(32))
    );
    assert_eq!(text.matches("  accepted ").count(), 1, "no №5 here");
}

/// «Вошли в релиз»: the lines of «Участники» that came in with the release
/// opened, none of another release, none for a release without a number.
/// A line of «Оплатившие» or «Прочие» is not credited: its `signedAt` is
/// the signer's word, so a copy of a release may stand there.
#[test]
fn included_are_the_offers_of_their_release() {
    use crate::sources::offers::{Row, Shelves};
    let row = |id: &str, n: Option<u32>, author: bool| Row {
        id: id.to_owned(),
        wallet: format!("0:{id}"),
        wallet_shown: format!("0Q{id}"),
        slot: 0,
        parent: "00".repeat(32),
        current: false,
        signed_at: 1,
        accepted_in: n,
        author,
    };
    let book = Shelves {
        members: vec![
            row("a", Some(7), false),
            row("b", Some(6), false),
            row("f", Some(7), true),
        ],
        paid: Some(vec![row("c", Some(7), true)]),
        others: vec![row("d", None, false), row("e", Some(7), false)],
        known_members: Vec::new(),
    };
    let (seven, six, unnamed) = ([7; 32], [6; 32], [1; 32]);
    let known: Named = [(hex::encode(seven), (7, 700)), (hex::encode(six), (6, 600))].into();
    let ids = |at: &Hash| -> Vec<(String, bool)> {
        (included(&book, &known, at).into_iter())
            .map(|i| (i.id, i.author))
            .collect()
    };
    let owned = |id: &str, author| (id.to_owned(), author);
    assert_eq!(ids(&seven), [owned("a", false), owned("f", true)]);
    assert_eq!(ids(&six), [owned("b", false)]);
    assert!(ids(&unnamed).is_empty());
    // history.txt: the same rule — «Оплатившие» and «Прочие» never.
    let line = |id: &str, n| (id.to_owned(), format!("0:{id}"), n);
    assert_eq!(
        crate::sources::history_view::accepted_lines(&book),
        [line("a", 7), line("b", 6), line("f", 7)]
    );
}

/// «Код»: the last change of a file is the newest release that added or
/// changed it; a path removed and added again — its last adding.
#[test]
fn the_last_change_of_each_file_is_its_newest_release() -> Result<()> {
    use crate::sources::history::last_changes;
    let s = Stand::new();
    let n = s.network();
    let one = release(
        &n,
        0x11,
        "1",
        Some(&[("a", b"1"), ("b", b"1"), ("c", b"1")]),
        None,
    );
    let two = release(&n, 0x11, "2", Some(&[("a", b"2"), ("b", b"1")]), Some(one));
    let three = release(
        &n,
        0x11,
        "3",
        Some(&[("a", b"2"), ("b", b"1"), ("c", b"1")]),
        Some(two),
    );
    let (walked, _) = s.with(|store| steps(|at| read(store, at), &three, 256));
    let listing = s
        .with(|store| read(store, &three))?
        .expect("sources")
        .source;
    let last = last_changes(&walked, &listing);
    let of = |path: &str| walked[last[path]].manifest;
    assert_eq!(of("a"), two);
    assert_eq!(of("b"), one);
    assert_eq!(of("c"), three);
    assert_eq!(last.len(), 3);
    Ok(())
}

/// «Код этого релиза»: the release shown and its parents of the record are
/// let through; a fork's release under it, a stranger and a release deeper
/// than the history goes are refused.
#[test]
fn only_the_shown_release_and_its_parents_are_browsed() -> Result<()> {
    use crate::sources::commands::ancestor;
    let s = Stand::new();
    let n = s.network();
    let fork = release(&n, 0x22, "0.9", Some(&[("a", b"0")]), None);
    let one = release(&n, 0x11, "1", Some(&[("a", b"1")]), Some(fork));
    let two = release(&n, 0x11, "2", Some(&[("a", b"2")]), Some(one));
    let stranger = release(&n, 0x11, "9", Some(&[("a", b"9")]), None);
    // The roots come once, as «История» brings them.
    s.with(|store| page(store, GAME, &two, None))?;
    let asked = |hash: &Hash| s.with(|store| ancestor(store, GAME, &two, hash));
    assert_eq!(asked(&two)?.version, "2");
    assert_eq!(asked(&one)?.version, "1");
    for wrong in [fork, stranger] {
        let error = asked(&wrong).err().expect("refused");
        assert_eq!(error.to_string(), "Этот релиз не из истории записи.");
    }

    let mut at = one;
    let mut chain = vec![];
    for i in 0..257u32 {
        let bytes = i.to_string();
        at = release(
            &n,
            0x11,
            &format!("d{i}"),
            Some(&[("v", bytes.as_bytes())]),
            Some(at),
        );
        chain.push(at);
    }
    for hash in &chain {
        s.with(|store| crate::sources::folder::root(store, hash))?;
    }
    // `one` is 257 below the top: deeper than the history goes.
    let top = *chain.last().unwrap();
    let deep = s.with(|store| ancestor(store, GAME, &top, &one));
    assert_eq!(
        deep.err().expect("refused").to_string(),
        "Этот релиз не из истории записи."
    );
    assert!(s
        .with(|store| ancestor(store, GAME, &top, &chain[1]))
        .is_ok());
    // Exactly as deep as the history goes: still in it.
    assert!(s
        .with(|store| ancestor(store, GAME, &top, &chain[0]))
        .is_ok());
    // A release the window names in no hex is no release of it.
    assert!(crate::sources::folder::parse("zz").is_err());
    Ok(())
}

/// «Файлы релиза №N сейчас не раздаются.» knows an object nobody gave by
/// its kind, not by its words.
#[test]
fn an_object_nobody_gave_is_told_by_its_kind() {
    use crate::sources::store::NotGiven;
    let s = Stand::new();
    let hash: Hash = [7; 32];
    let size = dodged_ipc::ObjectSize::Exact(1);
    let error = s
        .with(|store| store.have(&hash, size, &hash))
        .err()
        .expect("nobody gave it");
    assert!(error.chain().any(|e| e.is::<NotGiven>()));
}
