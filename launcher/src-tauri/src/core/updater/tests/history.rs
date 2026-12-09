//! The history of steps, the diff of a step and its flags.

use super::*;

const CRATES: &str = "registry+https://github.com/rust-lang/crates.io-index";

fn cargo_lock(packages: &[(&str, &str, Option<&str>, Option<&str>)]) -> Vec<u8> {
    let mut text = "version = 4\n".to_owned();
    for (name, version, source, checksum) in packages {
        text += &format!("\n[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n");
        if let Some(source) = source {
            text += &format!("source = \"{source}\"\n");
        }
        if let Some(checksum) = checksum {
            text += &format!("checksum = \"{checksum}\"\n");
        }
        text += "dependencies = [\n \"serde\",\n]\n";
    }
    text.into_bytes()
}

/// Every row of «Что проверить» is a counted fact with its file, and
/// with its line where it has one.
#[test]
fn flags_are_facts_with_a_place_in_the_diff() {
    let recipe = |sha: &str| {
        format!(
            r#"{{"parts":{{"rust":{{"archives":[{{"url":"https://static.rust-lang.org/x","sha256":"{sha}"}}]}}}},"commands":["cargo build"]}}"#
        )
    };
    let old_lock = cargo_lock(&[
        ("dodged", "0.1.13", None, None),
        ("serde", "1.0.0", Some(CRATES), Some("c1")),
        ("gone", "0.1.0", Some(CRATES), Some("c2")),
        ("same", "2.0.0", Some(CRATES), Some("aaaa")),
        ("twice", "1.0.0", Some(CRATES), Some("t1")),
    ]);
    let new_lock = cargo_lock(&[
        ("dodged", "0.1.14", None, None),
        ("serde", "1.0.1", Some(CRATES), Some("c9")),
        ("same", "2.0.0", Some(CRATES), Some("bbbb")),
        ("twice", "1.0.0", Some(CRATES), Some("t1")),
        ("twice", "2.0.0", Some(CRATES), Some("t2")),
        (
            "fresh",
            "0.2.0",
            Some("git+https://example.org/fresh#abc"),
            None,
        ),
    ]);
    let npm = |pad: &str, extra: &str| {
        format!(
            r#"{{"name":"dodged","packages":{{"":{{"version":"0.1.13"}},"node_modules/left-pad":{{"version":"{pad}","resolved":"https://registry.npmjs.org/left-pad/-/left-pad-{pad}.tgz","integrity":"sha512-{pad}"}}{extra}}}}}"#
        )
    };
    let old = blobs(&[
        ("tools/launcher-toolchain.json", recipe("aa").as_bytes()),
        ("launcher/Cargo.lock", &old_lock),
        ("launcher/package-lock.json", npm("1.0.0", "").as_bytes()),
        (
            "launcher/package.json",
            br#"{"scripts":{"build":"vite build","test":"vitest"}}"#,
        ),
        ("launcher/src/App.tsx", b"one\ntwo\n"),
        (
            "launcher/crates/dodged-wallet/src/lib.rs",
            b"fn sign() {}\n",
        ),
        ("docs/notes.md", b"the same text\n"),
        ("launcher/assets/logo.txt", b"a text\n"),
    ]);
    let new = blobs(&[
        ("tools/launcher-toolchain.json", recipe("bb").as_bytes()),
        ("launcher/Cargo.lock", &new_lock),
        (
            "launcher/package-lock.json",
            npm(
                "1.3.0",
                r#","node_modules/evil":{"version":"1.0.0","resolved":"https://evil.example/evil.tgz","integrity":"sha512-e"}"#,
            )
            .as_bytes(),
        ),
        (
            "launcher/package.json",
            br#"{"scripts":{"build":"vite build && node x.js","test":"vitest","postinstall":"node y.js"}}"#,
        ),
        (
            "launcher/src/App.tsx",
            "one\nfetch(\"https://example.org/\");\ntwo\nlet a = \"\u{202e}\";\n".as_bytes(),
        ),
        ("launcher/crates/dodged-wallet/src/lib.rs", b"fn sign() { send() }\n"),
        ("moved/notes.md", b"the same text\n"),
        ("launcher/assets/logo.txt", &[0xff, 0xd8, 0x00]),
        ("launcher/src-tauri/build.rs", b"fn main() {}\n"),
        ("launcher/tool.exe", b"MZ\x90\x00\xff\xfe"),
    ]);
    let (tree, flags) = analyse(&old, &new, &LAUNCHER);
    assert_eq!(tree.total, 10);
    let list = &flags.list;
    assert_eq!(
        facts_of(list, "toolchain"),
        [(
            "value",
            Some("/parts/rust/archives/0/sha256"),
            Some("aa"),
            Some("bb")
        )]
    );
    let mut boundary: Vec<_> = list
        .iter()
        .filter(|f| f.kind == "boundary")
        .map(|f| (f.name.as_deref().unwrap(), f.path.as_deref().unwrap()))
        .collect();
    boundary.sort();
    assert_eq!(
        boundary,
        [
            ("build", "launcher/src-tauri/build.rs"),
            ("build", "tools/launcher-toolchain.json"),
            ("wallet", "launcher/crates/dodged-wallet/src/lib.rs"),
        ]
    );
    let mut dependency = facts_of(list, "dependency");
    dependency.sort();
    assert_eq!(
        dependency,
        [
            ("checksum", Some("same 2.0.0"), Some("aaaa"), Some("bbbb")),
            ("new", Some("evil"), None, Some("1.0.0")),
            ("new", Some("fresh"), None, Some("0.2.0")),
            ("new", Some("twice"), None, Some("2.0.0")),
            ("removed", Some("gone"), Some("0.1.0"), None),
            (
                "source",
                Some("evil 1.0.0"),
                None,
                Some("https://evil.example/evil.tgz")
            ),
            (
                "source",
                Some("fresh 0.2.0"),
                None,
                Some("git+https://example.org/fresh#abc")
            ),
            ("version", Some("dodged"), Some("0.1.13"), Some("0.1.14")),
            ("version", Some("left-pad"), Some("1.0.0"), Some("1.3.0")),
            ("version", Some("serde"), Some("1.0.0"), Some("1.0.1")),
        ]
    );
    assert_eq!(
        facts_of(list, "buildCode"),
        [
            (
                "scripts",
                Some("/build"),
                Some("vite build"),
                Some("vite build && node x.js")
            ),
            ("scripts", Some("/postinstall"), None, Some("node y.js")),
            ("added", None, None, None),
        ]
    );
    let mut binary: Vec<_> = list
        .iter()
        .filter(|f| f.kind == "binary")
        .map(|f| (f.fact, f.path.as_deref().unwrap()))
        .collect();
    binary.sort();
    assert_eq!(
        binary,
        [
            ("binary", "launcher/assets/logo.txt"),
            ("binary", "launcher/tool.exe"),
            ("executable", "launcher/tool.exe"),
            ("kindChanged", "launcher/assets/logo.txt"),
        ]
    );
    let line = |kind: &str| {
        let app = Some("launcher/src/App.tsx");
        let mut of_kind = list.iter().filter(|f| f.kind == kind);
        let flag = of_kind.find(|f| f.path.as_deref() == app).unwrap();
        (flag.path.as_deref().unwrap(), flag.line, flag.count)
    };
    assert_eq!(line("hidden"), ("launcher/src/App.tsx", Some(4), Some(1)));
    assert_eq!(
        line("addresses"),
        ("launcher/src/App.tsx", Some(2), Some(1))
    );
    assert_eq!(
        facts_of(list, "moved"),
        [("path", None, Some("docs/notes.md"), Some("moved/notes.md"))]
    );
    assert_eq!(flags.total(), list.len());
    assert!(!flags.cut);
    assert!(list.iter().all(|flag| !flag.text.contains('\u{202e}')));
    // The same trees: no flags; a step that only removes a boundary file
    // is flagged too.
    assert_eq!(analyse(&old, &old, &LAUNCHER).1.total(), 0);
    let without: Tree = old
        .iter()
        .filter(|(path, _)| !path.contains("dodged-wallet"))
        .map(|(path, blob)| (path.clone(), blob.clone()))
        .collect();
    let (_, removed) = analyse(&old, &without, &LAUNCHER);
    assert_eq!(
        facts_of(&removed.list, "boundary"),
        [("file", Some("wallet"), None, None)]
    );
}

#[test]
fn the_trust_boundary_is_a_list_of_this_launcher_and_the_flags_are_bounded() {
    for (path, wanted) in [
        ("launcher/src-tauri/src/core/updater/flags.rs", vec!["core"]),
        ("launcher/src-tauri/src/sources/flags.rs", vec!["flags"]),
        ("launcher/src-tauri/src/sources.rs", vec!["flags"]),
        (
            "launcher/crates/dodged-roles/src/sandbox.rs",
            vec!["sandbox"],
        ),
        ("launcher/crates/dodged-net/src/lib.rs", vec!["net"]),
        ("launcher/crates/dodged-ton/build.rs", vec!["ton", "build"]),
        ("launcher/vendor/iroh-blobs/src/lib.rs", vec!["vendor"]),
        ("launcher/.cargo/config.toml", vec!["build"]),
        ("launcher/src-tauri/tauri.conf.json", vec!["build"]),
        ("launcher/src-tauri/capabilities/main.json", vec!["build"]),
        ("tools/build_launcher.py", vec!["build"]),
        ("launcher/src/App.tsx", vec![]),
        ("launcher/src/capabilities", vec![]),
        ("launcher/src/my-build.rs", vec![]),
    ] {
        let keys: Vec<&str> = LAUNCHER
            .areas(path)
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        assert_eq!(keys, wanted, "{path}");
    }
    let names: Vec<String> = (0..MAX_FLAGS + 20)
        .map(|i| format!("launcher/vendor/x/f{i:04}.rs"))
        .collect();
    let files: Vec<(&str, &[u8])> = names
        .iter()
        .map(|n| (n.as_str(), b"x\n".as_slice()))
        .collect();
    let (_, flags) = analyse(&Tree::new(), &blobs(&files), &LAUNCHER);
    assert!(flags.cut);
    assert_eq!(flags.list.len(), MAX_FLAGS);
    assert_eq!(flags.counts["boundary"], MAX_FLAGS + 20);
}

#[test]
fn the_state_of_a_step_follows_the_chain_of_parents() {
    let h = |n: u8| -> Hash { [n; 32] };
    let step = |parent: Option<u8>| Known {
        parent: parent.map(h),
        ..Known::default()
    };
    // 1 ← 2 (runs) ← 3 ← 4;  9 ← 6;  7 names no parent.
    let known: BTreeMap<Hash, Known> = [
        (1, step(None)),
        (2, step(Some(1))),
        (3, step(Some(2))),
        (4, step(Some(3))),
        (6, step(Some(9))),
        (7, step(None)),
    ]
    .into_iter()
    .map(|(n, known)| (h(n), known))
    .collect();
    let of = |running: Option<u8>| -> Vec<(State, usize)> {
        let states = states(&known, running.map(h));
        [1, 2, 3, 4, 6, 7].into_iter().map(|n| states[&h(n)]).collect()
    };
    use State::*;
    assert_eq!(
        of(Some(2)),
        [
            (Earlier, 1),
            (Running, 0),
            (Proposal, 1),
            (Proposal, 2),
            (Other, 0),
            (Other, 0)
        ]
    );
    // An installer build has no version to build upon: nothing is «other».
    let free = of(None);
    assert!(free.iter().all(|(state, _)| *state == Proposal));
    // A loop of parents ends.
    let looped: BTreeMap<Hash, Known> =
        [(h(1), step(Some(2))), (h(2), step(Some(1)))]
            .into_iter()
            .collect();
    assert_eq!(states(&looped, Some(h(3)))[&h(1)], (Other, 0));
}

/// The history is the running version, the steps upon it and what it is
/// built upon; a step has its author, block time, numbers and diff, all from
/// the objects on this disk.
#[test]
fn the_history_is_a_chain_of_steps_and_a_step_has_its_diff() -> Result<()> {
    let key = GameKey([4; 32]);
    let s = stand();
    let v1 = step_release(&s.objects(), key, "0.0.1", None, SOURCES_1);
    s.run(key, v1, 1)?;
    let installed = s.install().current();
    assert!(installed.author.is_some() && installed.activation_at.is_some());
    let v2 = step_release(&s.objects(), key, "0.0.2", Some(v1), SOURCES_2);
    s.publish(key, 4, v2, 2, HOLD);
    s.updater.check();
    let history = s.updater.history();
    assert_eq!(history.running, Some(hex::encode(v1)));
    assert_eq!(history.steps.len(), 2);
    let (step, running) = (&history.steps[0], &history.steps[1]);
    assert_eq!(
        (step.manifest.clone(), step.parent.clone(), step.state),
        (hex::encode(v2), Some(hex::encode(v1)), State::Proposal)
    );
    assert_eq!(
        (step.version.as_deref(), step.release_id, step.game_id),
        (Some("0.0.2"), Some(2), Some(4))
    );
    assert_eq!(step.author, installed.author);
    assert!(step.published_at.is_some());
    let numbers = Some(Stats {
        files: 2,
        added: 3,
        removed: 1,
        flags: 1,
    });
    assert_eq!(step.stats, numbers);
    assert_eq!(
        (
            running.manifest.clone(),
            running.state,
            running.parent.clone()
        ),
        (hex::encode(v1), State::Running, None)
    );
    assert!(running.stats.is_none());
    assert_eq!(running.version.as_deref(), Some("0.0.1"));

    // The diff of the step: its files, the flag, then one file whole.
    let diff = s.updater.step_diff(v2, Base::Parent, None)?;
    assert_eq!(
        (diff.base.clone(), diff.base_kind, diff.parent.clone()),
        (Some(hex::encode(v1)), "parent", Some(hex::encode(v1)))
    );
    let files: Vec<_> = diff
        .tree
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.change, f.added, f.removed))
        .collect();
    assert_eq!(
        files,
        [
            (
                "launcher/crates/dodged-wallet/src/lib.rs",
                Change::Added,
                1,
                0
            ),
            ("launcher/src/a.rs", Change::Changed, 2, 1),
        ]
    );
    assert_eq!(diff.flags.total(), 1);
    assert_eq!(diff.flags.list[0].kind, "boundary");
    let one = s
        .updater
        .step_diff(v2, Base::Parent, Some("launcher/src/a.rs"))?;
    assert_eq!(one.tree.files.len(), 1);
    let lines: Vec<_> = one.tree.files[0].hunks[0]
        .lines
        .iter()
        .map(|l| (l.old, l.new, l.text.as_str()))
        .collect();
    assert_eq!(
        lines,
        [
            (Some(1), Some(1), "one"),
            (Some(2), None, "two"),
            (None, Some(2), "2"),
            (Some(3), Some(3), "three"),
            (None, Some(4), "four"),
        ]
    );
    assert_eq!((one.tree.total, one.flags.total()), (2, 1));
    let missing = s.updater.step_diff(v2, Base::Parent, Some("README.md"));
    assert!(missing
        .unwrap_err()
        .to_string()
        .contains("нет изменённого файла"));
    let json = serde_json::to_value(&diff)?;
    assert_eq!(json["baseKind"], "parent");
    assert_eq!(json["files"][1]["hunks"][0]["lines"][1]["sign"], "remove");
    assert_eq!(json["flags"]["counts"]["boundary"], 1);

    // A release of the own record upon an unknown parent, and one naming no
    // parent: neither is built upon the running version.
    let v3 = step_release(&s.objects(), key, "9.0", Some([9; 32]), SOURCES_2);
    s.publish(key, 4, v3, 3, HOLD);
    s.updater.check();
    let history = s.updater.history();
    let state = |manifest: Hash| {
        let hex = hex::encode(manifest);
        let step = history.steps.iter().find(|step| step.manifest == hex);
        step.map(|step| (step.state, step.stats.is_some()))
    };
    assert_eq!(state(v3), Some((State::Other, true)));
    assert_eq!(
        state([9; 32]),
        None,
        "a parent known by its hash only is no step"
    );
    let refused = s.updater.step_diff(v3, Base::Parent, None).unwrap_err();
    assert!(
        format!("{refused:#}").contains("родитель шага не получен"),
        "{refused:#}"
    );
    let diff = s.updater.step_diff(v3, Base::Running, None)?;
    assert_eq!((diff.base_kind, diff.tree.total), ("running", 2));
    let first = &diff.flags.list[0];
    assert_eq!((first.kind, first.fact), ("parent", "notRunning"));

    let v4 = step_release(&s.objects(), key, "7.0", None, SOURCES_1);
    s.publish(key, 4, v4, 4, HOLD);
    s.updater.check();
    let diff = s.updater.step_diff(v4, Base::Parent, None)?;
    assert_eq!((diff.base_kind, diff.tree.total), ("running", 0));
    assert_eq!(
        (diff.flags.list[0].kind, diff.flags.list[0].fact),
        ("parent", "unknown")
    );
    Ok(())
}

/// An installed version keeps every object of its sources in the store,
/// under its hash and nowhere else; a version whose sources cannot be had
/// is not installed.
#[test]
fn the_sources_of_an_installed_version_stay_on_the_disk() -> Result<()> {
    let key = GameKey([4; 32]);
    let s = stand();
    let v1 = step_release(&s.objects(), key, "0.0.1", None, SOURCES_1);
    // The pack of the sources is not here, and the stand has no network.
    let pack: Vec<u8> = SOURCES_1[1..]
        .iter()
        .flat_map(|(_, b)| b.to_vec())
        .collect();
    let pack = object_path(&s.objects(), blake3::hash(&pack).as_bytes());
    let kept = std::fs::read(&pack)?;
    std::fs::remove_file(&pack)?;
    s.publish(key, 4, v1, 1, HOLD);
    let refused = s.updater.install_checked(key).unwrap_err();
    assert!(
        format!("{refused:#}").contains("Ждём исходники"),
        "{refused:#}"
    );
    assert!(s.install().staged().is_none());
    std::fs::write(&pack, kept)?;
    s.updater.install_checked(key)?;
    s.updater.restart_checked()?;
    assert!(pack.is_file());
    // The version folder holds the release, not a second copy of the sources.
    let folder = s.dir.path().join("DODGED/versions").join(hex::encode(v1));
    assert_eq!(s.install().current().manifest, hex::encode(v1));
    assert!(!folder.join("README.md").exists() && !folder.join("launcher").exists());
    // An installer build runs: a step that names no parent is compared with
    // nothing, and says why.
    let fresh = stand();
    let lone = step_release(&fresh.objects(), key, "0.0.1", None, SOURCES_1);
    let diff = fresh.updater.step_diff(lone, Base::Parent, None)?;
    assert_eq!((diff.base_kind, diff.tree.total), ("none", SOURCES_1.len()));
    let upon = step_release(&fresh.objects(), key, "0.0.2", Some(lone), SOURCES_2);
    let diff = fresh.updater.step_diff(upon, Base::Parent, None)?;
    assert_eq!(
        (diff.base_kind, diff.flags.list[0].fact),
        ("parent", "noRunning")
    );
    Ok(())
}

/// A diff and the numbers of a step are against the running version by
/// default; against its parent on request.
#[test]
fn the_diff_is_against_the_running_version_by_default() -> Result<()> {
    let s = stand();
    let v1 = step_release(&s.objects(), R, "0.0.1", None, SOURCES_1);
    s.run(R, v1, 1)?;
    let v2 = step_release(&s.objects(), R, "0.0.2", Some(v1), SOURCES_2);
    let sources_3: &[(&str, &[u8])] = &[
        ("README.md", b"hello\n"),
        ("launcher/crates/dodged-wallet/src/lib.rs", b"fn key() {}\n"),
        ("launcher/src/a.rs", b"one\n2\nthree\nfour\n"),
        ("launcher/src/b.rs", b"kept\nmore\n"),
        (support::PATH, support::BYTES),
    ];
    let v3 = step_release(&s.objects(), R, "0.0.3", Some(v2), sources_3);
    s.publish(R, 4, v3, 3, HOLD);
    s.updater.check();
    let history = s.updater.history();
    let step = history
        .steps
        .iter()
        .find(|step| step.manifest == hex::encode(v3))
        .unwrap();
    assert_eq!(step.stats.as_ref().map(|s| s.files), Some(3), "v1 → v3");
    let diff = s.updater.step_diff(v3, Base::Running, None)?;
    assert_eq!(
        (diff.base_kind, diff.base.clone(), diff.tree.total),
        ("running", Some(hex::encode(v1)), 3)
    );
    let diff = s.updater.step_diff(v3, Base::Parent, None)?;
    assert_eq!(
        (diff.base_kind, diff.base.clone(), diff.tree.total),
        ("parent", Some(hex::encode(v2)), 1)
    );
    // The running version itself: against its parent, here none.
    let diff = s.updater.step_diff(v1, Base::Running, None)?;
    assert_eq!(diff.base_kind, "none");
    Ok(())
}

/// A parent of the current release has the number and the date the book of
/// releases noted when a proven read named it current; a parent no read
/// named keeps none.
#[test]
fn a_parent_the_book_saw_current_keeps_its_number() -> Result<()> {
    let s = stand();
    let v0 = step_release(&s.objects(), R, "0.0.0", None, SOURCES_1);
    let v1 = step_release(&s.objects(), R, "0.0.1", Some(v0), SOURCES_1);
    s.publish(R, 4, v1, 1, HOLD);
    s.updater.check();
    let v2 = step_release(&s.objects(), R, "0.0.2", Some(v1), SOURCES_2);
    s.publish(R, 4, v2, 2, HOLD);
    s.updater.check();
    let history = s.updater.history();
    let step = |root: Hash| {
        let hex = hex::encode(root);
        let step = history.steps.iter().find(|step| step.manifest == hex);
        step.map(|step| (step.release_id, step.published_at.is_some(), step.version.clone()))
    };
    assert_eq!(step(v1), Some((Some(1), true, Some("0.0.1".into()))));
    assert_eq!(step(v0), Some((None, false, Some("0.0.0".into()))));
    // The page names every release the book knows, by root, a step or not.
    let releases = [(hex::encode(v1), 1), (hex::encode(v2), 2)];
    assert_eq!(history.releases, releases.into_iter().collect());
    Ok(())
}
