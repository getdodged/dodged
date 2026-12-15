//! Tests of native generations: diagnostics, cleanup, transport packs, the
//! preparation key and the whole prepare-launch-repair path of our fixture.

use super::generation::window;
use super::spawn::{log_tail, read_preparation_progress};
use super::*;
use dodged_package::{
    AssetSource, AssetVariant, Block, Codec, Content, Pack, PackageFile, Product, MAX_BLOCK_BYTES,
};
use std::thread;
use tempfile::TempDir;

/// Policy §1: a start that Windows refused by policy says so in the
/// launcher's words; a link names its entry; any other error keeps its text.
#[test]
fn a_start_refused_by_windows_policy_gets_the_launchers_text() {
    use dodged_roles::sandbox::{LinkedEntry, PolicyRefusal};
    use std::io::{Error, ErrorKind};
    for code in [1260, 4551] {
        let refused = Error::new(ErrorKind::PermissionDenied, PolicyRefusal(code));
        let text = spawn::start_error(refused).to_string();
        for part in [
            "Windows отказалась запустить файл игры",
            "не подписан или заблокирован",
            &format!("код Windows {code}"),
            "Smart App Control",
            "Лаунчер не может её отключить и не станет",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
    }
    let linked = Error::new(
        ErrorKind::InvalidInput,
        LinkedEntry(r"\\?\C:\saves\link".into()),
    );
    let text = spawn::start_error(linked).to_string();
    assert!(
        text.contains(r"junction или symlink): C:\saves\link."),
        "{text}"
    );
    let other = Error::from_raw_os_error(5);
    let same = other.to_string();
    assert_eq!(spawn::start_error(other).to_string(), same);
}

#[test]
fn diagnostics_keep_a_bounded_tail_and_replace_logs_without_writing_through_hardlinks() {
    let temp = tempfile::tempdir().unwrap();
    let original = temp.path().join("original.log");
    let log = temp.path().join("stderr.log");
    fs::write(&original, b"unchanged original").unwrap();
    fs::hard_link(&original, &log).unwrap();
    let mut writer = fresh_log(&log).unwrap();
    writer.write_all(&vec![b'x'; 128 * 1024]).unwrap();
    writer.write_all(b"\nlast diagnostic line\n").unwrap();
    drop(writer);
    assert_eq!(fs::read(original).unwrap(), b"unchanged original");
    let tail = log_tail(&log).unwrap();
    assert!(tail.len() <= 4096);
    assert!(tail.contains("last diagnostic line"));
    let failure = game_failure("child failed", temp.path(), &["missing.log", "stderr.log"]);
    // The launcher's phrase and the game's log tail stay apart.
    assert!(failure.message.contains("child failed"));
    assert!(failure.message.contains("Журналы:"));
    assert!(!failure.message.contains("last diagnostic line"));
    let text = failure.game_text.unwrap();
    assert!(text.ends_with("last diagnostic line"), "{text}");
    fs::write(&log, "fake \u{202e}launcher\u{2028}phrase\nsecond line\n").unwrap();
    let failure = game_failure("child failed", temp.path(), &["stderr.log"]);
    assert_eq!(
        failure.game_text.as_deref(),
        Some("fake launcherphrase\nsecond line")
    );
}

#[test]
fn parallel_verification_reports_the_corrupt_file_instead_of_a_secondary_abort() {
    let temp = tempfile::tempdir().unwrap();
    let large = vec![b'x'; 8 * 1024 * 1024];
    fs::write(temp.path().join("large.bin"), &large).unwrap();
    let mut expected = vec![file("large.bin", &large)];
    for index in 1..128 {
        let path = format!("file-{index:03}.bin");
        fs::write(temp.path().join(&path), b"expected").unwrap();
        expected.push(file(&path, b"expected"));
    }
    fs::write(temp.path().join("file-127.bin"), b"corrupt").unwrap();
    let error = verify_tree(
        temp.path(),
        &expected,
        &AtomicBool::new(false),
        Check::Whole,
    )
    .unwrap_err();
    assert!(error.to_string().contains("file-127.bin"), "{error:#}");
    assert!(error.to_string().contains("size mismatch"), "{error:#}");
}

/// S5 and the pins of a launch: a tree above 64 MiB is not hashed whole
/// before a launch, but every executable in it is - by its `MZ` header,
/// whatever its name - and an undeclared file refuses the launch. Only the
/// executables stay open: the game may open its data exclusively.
#[test]
fn launch_check_hashes_every_executable_and_leaves_data_free() {
    use std::os::windows::fs::OpenOptionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let bulk = vec![0u8; 65 * 1024 * 1024];
    let library = [b"MZ".as_slice(), &[7; 4096]].concat();
    fs::create_dir(root.join("plugins")).unwrap();
    let mut expected = Vec::new();
    for (path, bytes) in [
        ("bulk.bin", bulk.as_slice()),
        ("game.exe", b"MZ own fixture, not a real image"),
        ("plugins/renamed.bin", &library),
        ("notes.txt", b"plain data"),
    ] {
        fs::write(join_relative(root, path), bytes).unwrap();
        expected.push(file(path, bytes));
    }
    drop(bulk);
    let cancel = AtomicBool::new(false);
    let launch = || verify_tree(root, &expected, &cancel, Check::Launch);
    let exclusive = |path: &str, write: bool| {
        OpenOptions::new()
            .read(true)
            .write(write)
            .share_mode(0)
            .open(join_relative(root, path))
    };

    let pins = launch().unwrap();
    assert_eq!(pins.len(), 2, "exactly the executables stay open");
    exclusive("notes.txt", true).expect("data opens exclusively during a launch");
    exclusive("bulk.bin", false).expect("data opens exclusively during a launch");
    assert!(
        exclusive("plugins/renamed.bin", true).is_err(),
        "a pinned executable was opened for writing"
    );
    drop(pins);

    // A changed executable of the same size, under a data extension.
    let mut changed = library.clone();
    changed[100] ^= 1;
    fs::write(root.join("plugins/renamed.bin"), &changed).unwrap();
    let error = launch().unwrap_err().to_string();
    assert!(
        error.contains("hash mismatch: plugins/renamed.bin"),
        "{error}"
    );
    fs::write(root.join("plugins/renamed.bin"), &library).unwrap();

    // An executable the release does not declare.
    fs::write(root.join("plugins/extra.dll"), b"MZ undeclared").unwrap();
    let error = launch().unwrap_err().to_string();
    assert!(error.contains("undeclared"), "{error}");
    fs::remove_file(root.join("plugins/extra.dll")).unwrap();

    // Plain data of a large tree is checked by size before a launch and by
    // hash when the release is installed or repaired.
    fs::write(root.join("notes.txt"), b"plain DATA").unwrap();
    drop(launch().unwrap());
    assert!(verify_tree(root, &expected, &cancel, Check::Whole).is_err());
    fs::write(root.join("notes.txt"), b"shorter").unwrap();
    assert!(launch().is_err(), "a changed size refuses the launch");
}

/// The launch check of a tree of many files: time and open handles. The
/// count comes from `DODGED_TREE_FILES` (default 4000) so that a tree the
/// size of a real game can be measured by hand.
#[test]
fn launch_check_of_a_large_tree_is_quick() {
    let count: usize = std::env::var("DODGED_TREE_FILES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(4000);
    let temp = tempfile::tempdir().unwrap();
    let bulk = vec![0u8; 65 * 1024 * 1024];
    fs::write(temp.path().join("bulk.bin"), &bulk).unwrap();
    let mut expected = vec![file("bulk.bin", &bulk)];
    drop(bulk);
    let (data, code) = (file("d", b"asset bytes"), file("c", b"MZ plugin"));
    for index in 0..count {
        let directory = temp.path().join(format!("{:03}", index % 200));
        ensure_dir(&directory).unwrap();
        // One file in a hundred is an executable.
        let (name, bytes, like) = if index % 100 == 0 {
            ("dll", b"MZ plugin".as_slice(), &code)
        } else {
            ("bin", b"asset bytes".as_slice(), &data)
        };
        let path = format!("{:03}/{index}.{name}", index % 200);
        fs::write(join_relative(temp.path(), &path), bytes).unwrap();
        expected.push(PackageFile {
            path,
            ..like.clone()
        });
    }
    let started = std::time::Instant::now();
    let pins = verify_tree(
        temp.path(),
        &expected,
        &AtomicBool::new(false),
        Check::Launch,
    )
    .unwrap();
    let elapsed = started.elapsed();
    eprintln!(
        "launch check of {count} files: {elapsed:?}, {} handles kept",
        pins.len()
    );
    assert_eq!(pins.len(), count.div_ceil(100));
    assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");
}

fn identity() -> GameIdentity {
    GameIdentity {
        network: "ton-testnet".into(),
        store_root: format!("0:{}", "1".repeat(64)),
        game_sale: format!("0:{}", "2".repeat(64)),
    }
}
/// The identity names local directories: only canonical raw addresses.
#[test]
fn identity_accepts_only_canonical_raw_addresses() {
    let mut identity = identity();
    identity.validate().unwrap();
    identity.game_sale = "../../outside".into();
    assert!(identity.validate().is_err());
    identity.game_sale = format!("0:{}", "A".repeat(64));
    assert!(identity.validate().is_err());
}

/// M-07: removal takes whatever the game left in `logs/game` — a junction
/// out and a read-only hard link to an outside file — without following the
/// link and without changing the outside file or its attributes.
#[test]
fn cleanup_removes_readonly_trees_and_links_without_touching_their_targets() {
    let root = tempfile::tempdir().unwrap();
    let paths = Paths::for_test(root.path());
    paths.create().unwrap();
    let id = identity();
    let layout = Layout::new(&paths, &id).unwrap();
    let gen = layout.prepared.join("1".repeat(64)).join("data");
    ensure_dir(&gen).unwrap();
    for index in 0..160 {
        let file_path = gen.join(format!("sub-{}/item-{index:03}.bin", index % 8));
        ensure_dir(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"payload").unwrap();
        if index % 2 == 0 {
            let mut perms = fs::metadata(&file_path).unwrap().permissions();
            perms.set_readonly(true);
            fs::set_permissions(&file_path, perms).unwrap();
        }
    }
    let outside = tempfile::tempdir().unwrap();
    let kept = outside.path().join("kept.txt");
    fs::write(&kept, b"not the game's").unwrap();
    let protected = outside.path().join("outside-readonly.bin");
    fs::write(&protected, b"protected").unwrap();
    let mut perms = fs::metadata(&protected).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&protected, perms).unwrap();
    let game_logs = layout.logs.join("game");
    ensure_dir(&game_logs).unwrap();
    fs::hard_link(&protected, game_logs.join("Player.log")).unwrap();
    crate::tests::junction(&game_logs.join("junction"), outside.path());
    let before = fs::metadata(&protected).unwrap();
    cleanup(&paths, &id).unwrap();
    assert!(!paths
        .app_data
        .join("local-games")
        .join(id.key().unwrap())
        .exists());
    assert_eq!(fs::read(&kept).unwrap(), b"not the game's");
    assert_eq!(fs::read(&protected).unwrap(), b"protected");
    let after = fs::metadata(&protected).unwrap();
    assert!(before.permissions().readonly() && after.permissions().readonly());
    {
        use std::os::windows::fs::MetadataExt;
        assert_eq!(after.file_attributes(), before.file_attributes());
    }
    let mut perms = after.permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    fs::set_permissions(&protected, perms).unwrap();
}

#[test]
fn preparer_progress_is_bounded_and_cannot_report_impossible_completion() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("progress.json");
    fs::write(
        &path,
        br#"{"phase":"preparing","label":"Audio","completed":20,"total":162}"#,
    )
    .unwrap();
    let read = read_preparation_progress(&path).unwrap();
    assert_eq!(read.completed, 20);
    assert!(read.from_game, "a preparer's label is game text");
    fs::write(
        &path,
        br#"{"phase":"preparing","label":"Audio","completed":1,"total":2,"fromGame":false}"#,
    )
    .unwrap();
    assert!(
        read_preparation_progress(&path).is_err(),
        "only main marks it"
    );
    let reader = open_read_mode(&path, true).unwrap();
    let pending = directory.path().join("next.json");
    fs::write(
        &pending,
        br#"{"phase":"placing","label":"Files","completed":1,"total":100}"#,
    )
    .unwrap();
    fs::rename(&pending, &path).unwrap();
    drop(reader);
    assert_eq!(read_preparation_progress(&path).unwrap().completed, 1);
    for invalid in [
        r#"{"phase":"ready","label":"Done","completed":1,"total":1}"#,
        r#"{"phase":"placing","label":"Files","completed":2,"total":1}"#,
        r#"{"phase":"preparing","label":"","completed":0,"total":1}"#,
        r#"{"phase":"preparing","label":"Audio","completed":0,"total":0}"#,
    ] {
        fs::write(&path, invalid).unwrap();
        assert!(read_preparation_progress(&path).is_err());
    }
    fs::write(&path, vec![b'x'; 4097]).unwrap();
    assert!(read_preparation_progress(&path).is_err());
}

fn file(path: &str, bytes: &[u8]) -> PackageFile {
    PackageFile {
        path: path.into(),
        size: bytes.len() as u64,
        blake3: *blake3::hash(bytes).as_bytes(),
    }
}

/// A verified v3 package of `identity` with entrypoint `game.exe`; with a
/// declaration, also `byoa/1` and the preparer `prepare/helper.exe`.
/// Returns the package and the bytes of its manifest and content.
fn package_of(
    identity: &GameIdentity,
    files: Vec<PackageFile>,
    packs: Vec<Pack>,
    declaration: Option<ObjectRef>,
) -> (Package, Vec<u8>, Vec<u8>) {
    let content = Content::whole_files(files, packs)
        .unwrap()
        .encode()
        .unwrap();
    let mut manifest = serde_json::json!({"format":3,"kind":"game",
            "gameKey":hex::encode(identity.game_key().unwrap()),"version":"own-fixture",
            "requires":["native-windows-x64/1"],"permissions":{},"page":{"title":"Own fixture"},
            "payload":{"entrypoint":"game.exe","content":{
                "blake3":hex::encode(blake3::hash(&content).as_bytes()),"size":content.len()}}});
    if let Some(declaration) = declaration {
        manifest["requires"] = serde_json::json!(["native-windows-x64/1", "byoa/1"]);
        manifest["payload"]["originalAssets"] = serde_json::to_value(declaration).unwrap();
        manifest["payload"]["prepare"] =
            serde_json::json!({"directory":"prepare","entrypoint":"prepare/helper.exe","abi":1});
    }
    let bytes = serde_json::to_vec(&manifest).unwrap();
    let package = Package::new(Manifest::decode(&bytes).unwrap(), &content).unwrap();
    (package, bytes, content)
}

struct PackedFixture {
    _root: TempDir,
    paths: Paths,
    layout: Layout,
    package: Package,
    hash: Hash,
    pack_bytes: Vec<u8>,
}

impl PackedFixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::for_test(root.path());
        paths.create().unwrap();
        ensure_dir(&paths.library_packs()).unwrap();
        let pack_bytes = [b"shared".as_slice(), b"own executable", b"shared"].concat();
        // The pack follows the file order of content.json, not the paths.
        let (package, _, _) = package_of(
            &identity(),
            vec![
                file("config/second.bin", b"shared"),
                file("game.exe", b"own executable"),
                file("prepare/first.bin", b"shared"),
                file("loose.txt", b"standalone object"),
                file("config/empty.ini", b""),
            ],
            vec![Pack {
                object: ObjectRef {
                    blake3: *blake3::hash(&pack_bytes).as_bytes(),
                    size: pack_bytes.len() as u64,
                },
                members: vec![0, 1, 2],
            }],
            None,
        );
        fs::write(
            paths.library_packs().join(format!(
                "{}.pack",
                hex::encode(package.content.packs[0].blake3)
            )),
            &pack_bytes,
        )
        .unwrap();
        fs::write(
            paths
                .library_packs()
                .join(format!("{}.pack", hex::encode(package.files()[3].blake3))),
            b"standalone object",
        )
        .unwrap();
        let layout = Layout::new(&paths, &identity()).unwrap();
        Self {
            _root: root,
            paths,
            layout,
            package,
            hash: [7; 32],
            pack_bytes,
        }
    }

    fn pack_path(&self) -> PathBuf {
        self.paths.library_packs().join(format!(
            "{}.pack",
            hex::encode(self.package.content.packs[0].blake3)
        ))
    }

    fn install(&self, cancel: &AtomicBool) -> Result<PathBuf> {
        materialize(&self.paths, &self.layout, &self.hash, &self.package, cancel)
    }
}

/// The copy of the entry EXE for the look at its signature: from the pack
/// before the files are placed, from the placed files after; never bytes
/// other than the declared ones.
#[test]
fn the_entry_executable_is_copied_verified_from_the_pack_or_the_placed_files() {
    let fixture = PackedFixture::new();
    let copy =
        || entry_executable_copy(&fixture.paths, &identity(), &fixture.hash, &fixture.package);
    let from_pack = copy().unwrap();
    assert_eq!(fs::read(&from_pack).unwrap(), b"own executable");
    let path = from_pack.to_path_buf();
    drop(from_pack);
    assert!(!path.exists(), "the copy is removed");
    let code = fixture.install(&AtomicBool::new(false)).unwrap();
    fs::remove_file(fixture.pack_path()).unwrap();
    assert_eq!(fs::read(copy().unwrap()).unwrap(), b"own executable");
    fs::write(code.join("game.exe"), b"another program").unwrap();
    assert!(copy().is_err());
}

/// Only the start of a game goes through `start` (main holds its gate
/// there): a launch its checks refuse never reaches it.
#[test]
fn a_launch_refused_by_its_checks_never_reaches_the_start() {
    let fixture = PackedFixture::new();
    fixture.install(&AtomicBool::new(false)).unwrap();
    let mut started = false;
    let launched = launch(
        &fixture.paths,
        &identity(),
        &fixture.hash,
        &fixture.package,
        &BTreeMap::new(),
        &[],
        1,
        "not prepared",
        None,
        &AtomicBool::new(false),
        &mut |_| {
            started = true;
            Ok(())
        },
    );
    assert!(launched.is_err(), "nothing was prepared");
    assert!(!started, "the checks run before the start");
}

/// A game whose EXE imports a DLL that lies neither next to it nor in
/// System32 does not start, and the launch says which file and who puts it
/// there (`pe::check_launch`). The EXE is our own image; it never runs.
#[test]
fn a_game_without_its_library_does_not_start() {
    let root = tempfile::tempdir().unwrap();
    let paths = Paths::for_test(root.path());
    paths.create().unwrap();
    ensure_dir(&paths.library_packs()).unwrap();
    let exe = pe::fixture(&["KERNEL32.dll", "dodged-own-fixture-missing.dll"]);
    let (package, manifest, content) =
        package_of(&identity(), vec![file("game.exe", &exe)], vec![], None);
    for object in [&exe, &manifest, &content] {
        let name = format!("{}.pack", hex::encode(blake3::hash(object).as_bytes()));
        fs::write(paths.library_packs().join(name), object).unwrap();
    }
    let hash = *blake3::hash(&manifest).as_bytes();
    let cancel = AtomicBool::new(false);
    let none = BTreeMap::new();
    let prepared = prepare_with_progress(
        &paths,
        &identity(),
        &hash,
        &package,
        &none,
        &cancel,
        &mut |_| {},
        &mut |_| anyhow::bail!("nothing to prepare"),
    )
    .unwrap();
    let mut started = false;
    let launched = launch(
        &paths,
        &identity(),
        &hash,
        &package,
        &none,
        &[],
        1,
        &prepared.key,
        None,
        &cancel,
        &mut |_| {
            started = true;
            Ok(())
        },
    );
    assert_eq!(
        launched.err().unwrap().to_string(),
        "Игре не хватает файла dodged-own-fixture-missing.dll. Автор игры должен положить его рядом с EXE."
    );
    assert!(!started, "the game was not started");
}

/// `deps/1`: a data-only package materializes normally, cannot be launched
/// directly, and is verified and listed in `context.json` (`deps`) when
/// mounted into a dependent game; tampering or missing/nested deps stop launch
/// before `start` is reached.
#[test]
fn deps_v1_data_only_prepares_refuses_launch_and_mounts_into_dependent_game() {
    let root = tempfile::tempdir().unwrap();
    let paths = Paths::for_test(root.path());
    paths.create().unwrap();
    ensure_dir(&paths.library_packs()).unwrap();
    let write_pack = |bytes: &[u8]| {
        let name = format!("{}.pack", hex::encode(blake3::hash(bytes).as_bytes()));
        fs::write(paths.library_packs().join(name), bytes).unwrap();
    };

    let base_id = GameIdentity {
        network: "ton-testnet".into(),
        store_root: format!("0:{}", "11".repeat(32)),
        game_sale: format!("0:{}", "33".repeat(32)),
    };
    let data_bytes = b"shared base asset payload";
    let base_content = Content::whole_files(vec![file("assets/data.bin", data_bytes)], vec![])
        .unwrap()
        .encode()
        .unwrap();
    let base_manifest = serde_json::to_vec(&serde_json::json!({
        "format": 3,
        "kind": "game",
        "gameKey": hex::encode(base_id.game_key().unwrap()),
        "version": "1",
        "requires": [dodged_package::DEPS],
        "permissions": {},
        "page": {"title": "Base Files"},
        "payload": {
            "content": {
                "blake3": hex::encode(blake3::hash(&base_content).as_bytes()),
                "size": base_content.len()
            }
        }
    }))
    .unwrap();
    let base_pkg = Package::new(Manifest::decode(&base_manifest).unwrap(), &base_content).unwrap();
    let base_hash = *blake3::hash(&base_manifest).as_bytes();
    for obj in [data_bytes.as_slice(), &base_manifest, &base_content] {
        write_pack(obj);
    }

    let cancel = AtomicBool::new(false);
    let none = BTreeMap::new();
    let base_prepared = prepare_with_progress(
        &paths,
        &base_id,
        &base_hash,
        &base_pkg,
        &none,
        &cancel,
        &mut |_| {},
        &mut |_| anyhow::bail!("no preparer"),
    )
    .unwrap();
    assert!(entry_executable_copy(&paths, &base_id, &base_hash, &base_pkg).is_err());
    let mut started = false;
    let direct = launch(
        &paths,
        &base_id,
        &base_hash,
        &base_pkg,
        &none,
        &[],
        1,
        &base_prepared.key,
        None,
        &cancel,
        &mut |_| {
            started = true;
            Ok(())
        },
    );
    assert!(
        direct
            .err()
            .unwrap()
            .to_string()
            .contains("пакет файлов"),
        "data-only package must refuse direct launch"
    );
    assert!(!started);

    let app_id = identity();
    let exe = pe::fixture(&["KERNEL32.dll"]);
    let app_content = Content::whole_files(vec![file("game.exe", &exe)], vec![])
        .unwrap()
        .encode()
        .unwrap();
    let app_manifest = serde_json::to_vec(&serde_json::json!({
        "format": 3,
        "kind": "game",
        "gameKey": hex::encode(app_id.game_key().unwrap()),
        "version": "1",
        "requires": [dodged_package::NATIVE_WINDOWS_X64, dodged_package::DEPS],
        "permissions": {},
        "page": {"title": "Runner"},
        "payload": {
            "entrypoint": "game.exe",
            "uses": [hex::encode(base_id.game_key().unwrap())],
            "content": {
                "blake3": hex::encode(blake3::hash(&app_content).as_bytes()),
                "size": app_content.len()
            }
        }
    }))
    .unwrap();
    let app_pkg = Package::new(Manifest::decode(&app_manifest).unwrap(), &app_content).unwrap();
    let app_hash = *blake3::hash(&app_manifest).as_bytes();
    for obj in [exe.as_slice(), &app_manifest, &app_content] {
        write_pack(obj);
    }
    let app_prepared = prepare_with_progress(
        &paths,
        &app_id,
        &app_hash,
        &app_pkg,
        &none,
        &cancel,
        &mut |_| {},
        &mut |_| anyhow::bail!("no preparer"),
    )
    .unwrap();

    // Missing dependency stops before `start`.
    let missing = launch(
        &paths,
        &app_id,
        &app_hash,
        &app_pkg,
        &none,
        &[],
        1,
        &app_prepared.key,
        None,
        &cancel,
        &mut |_| {
            started = true;
            Ok(())
        },
    );
    assert!(missing.is_err());
    assert!(!started);

    // Valid dependency reaches `start` with `deps` written to `context.json`.
    let mounted = MountedDependency::Installed {
        identity: &base_id,
        manifest_hash: &base_hash,
        descriptor: &base_pkg,
    };
    let app_layout = Layout::new(&paths, &app_id).unwrap();
    let base_layout = Layout::new(&paths, &base_id).unwrap();
    let expected_dep_dir = base_layout
        .releases
        .join(hex::encode(base_hash))
        .join("files");
    let mut captured_context: Option<context::LaunchContext> = None;
    let probe = launch(
        &paths,
        &app_id,
        &app_hash,
        &app_pkg,
        &none,
        &[mounted],
        1,
        &app_prepared.key,
        None,
        &cancel,
        &mut |_| {
            let entry = fs::read_dir(&app_layout.work)
                .unwrap()
                .filter_map(|e| e.ok())
                .find(|e| e.file_name().to_string_lossy().starts_with("launch-"))
                .unwrap();
            let raw = fs::read(entry.path().join("context.json")).unwrap();
            captured_context = Some(serde_json::from_slice(&raw).unwrap());
            anyhow::bail!("stop before spawn")
        },
    );
    assert!(probe.is_err());
    let ctx = captured_context.expect("launch reached start with context.json");
    assert_eq!(ctx.deps.len(), 1);
    assert_eq!(
        ctx.deps[0].game_key,
        dodged_sdk_proto::ids::GameKey(base_id.game_key().unwrap())
    );
    assert_eq!(
        fs::canonicalize(&ctx.deps[0].dir).unwrap(),
        fs::canonicalize(&expected_dep_dir).unwrap()
    );

    // Tampering the mounted dependency stops launch before `start`.
    fs::write(expected_dep_dir.join("assets/data.bin"), b"tampered").unwrap();
    let mounted = MountedDependency::Installed {
        identity: &base_id,
        manifest_hash: &base_hash,
        descriptor: &base_pkg,
    };
    let tampered = launch(
        &paths,
        &app_id,
        &app_hash,
        &app_pkg,
        &none,
        &[mounted],
        1,
        &app_prepared.key,
        None,
        &cancel,
        &mut |_| {
            started = true;
            Ok(())
        },
    );
    assert!(tampered.is_err());
    assert!(!started);

    // User-chosen local folder satisfies the same dependency without installing the package.
    let custom_dir = root.path().join("my-local-files");
    fs::create_dir_all(&custom_dir).unwrap();
    fs::write(custom_dir.join("marker.bin"), b"ok").unwrap();
    let mut local_ctx: Option<context::LaunchContext> = None;
    let local_probe = launch(
        &paths,
        &app_id,
        &app_hash,
        &app_pkg,
        &none,
        &[MountedDependency::LocalFolder {
            game_key: base_id.game_key().unwrap(),
            dir: custom_dir.clone(),
        }],
        1,
        &app_prepared.key,
        None,
        &cancel,
        &mut |_| {
            let entry = fs::read_dir(&app_layout.work)
                .unwrap()
                .filter_map(|e| e.ok())
                .find(|e| e.file_name().to_string_lossy().starts_with("launch-"))
                .unwrap();
            let raw = fs::read(entry.path().join("context.json")).unwrap();
            local_ctx = Some(serde_json::from_slice(&raw).unwrap());
            anyhow::bail!("stop before spawn")
        },
    );
    assert!(local_probe.is_err());
    let ctx = local_ctx.expect("local folder dependency reached start with context.json");
    assert_eq!(ctx.deps.len(), 1);
    assert_eq!(
        fs::canonicalize(&ctx.deps[0].dir).unwrap(),
        fs::canonicalize(&custom_dir).unwrap()
    );
}

/// Windows' own codes of a process that could not start get the launcher's
/// words instead of «exit code: 0x…»; any other code keeps its number.
#[test]
fn a_start_windows_could_not_make_is_told_in_words() {
    use std::os::windows::process::ExitStatusExt;
    use std::process::ExitStatus;
    let text = |what, code| spawn::exit_text(what, ExitStatus::from_raw(code));
    assert_eq!(
        text("Игра", 0xC000_0135),
        "Игра не запустилась: Windows не нашла нужную ей библиотеку (DLL) ни рядом с EXE, ни в системе. Автор игры должен положить её рядом с EXE"
    );
    assert_eq!(
        text("Подготовка", 0xC000_007B),
        "Подготовка не запустилась: одна из её библиотек (DLL) повреждена или собрана для другой разрядности Windows (32 или 64 бит). Автор игры должен положить рядом с EXE библиотеки той же разрядности, что и игра"
    );
    assert_eq!(text("Игра", 1), "Игра завершилась с ошибкой: exit code: 1");
    assert_eq!(
        text("Игра", 0xC000_0005),
        "Игра завершилась с ошибкой: exit code: 0xc0000005"
    );
}

/// What a crash leaves in `work/` — the entry copy too — is ours to prune;
/// a temporary folder outside the one list is never made.
#[test]
fn prune_removes_every_work_folder_a_crash_left() {
    let fixture = PackedFixture::new();
    let copy = entry_executable_copy(&fixture.paths, &identity(), &fixture.hash, &fixture.package)
        .unwrap();
    assert!(copy.starts_with(&fixture.layout.work));
    std::mem::forget(copy);
    for prefix in WORK_PREFIXES {
        std::mem::forget(fixture.layout.work_dir(prefix).unwrap());
    }
    assert!(fixture.layout.work_dir("other-").is_err());
    assert_eq!(fs::read_dir(&fixture.layout.work).unwrap().count(), 6);
    prune(&fixture.paths, &identity(), &[]).unwrap();
    assert_eq!(fs::read_dir(&fixture.layout.work).unwrap().count(), 0);
}

#[test]
fn transport_packs_materialize_ranges_without_member_cas_and_repair_corrupt_files() {
    let fixture = PackedFixture::new();
    let cancel = AtomicBool::new(false);
    let code = fixture.install(&cancel).unwrap();
    assert_eq!(fs::read(code.join("game.exe")).unwrap(), b"own executable");
    assert_eq!(fs::read(code.join("prepare/first.bin")).unwrap(), b"shared");
    assert_eq!(fs::read(code.join("config/second.bin")).unwrap(), b"shared");
    assert_eq!(
        fs::read(code.join("loose.txt")).unwrap(),
        b"standalone object"
    );
    assert!(fs::read(code.join("config/empty.ini")).unwrap().is_empty());
    assert_eq!(
        fs::read_dir(fixture.paths.library_packs()).unwrap().count(),
        2
    );
    for member in fixture.package.files().iter().take(3) {
        assert!(!fixture
            .paths
            .library_packs()
            .join(format!("{}.pack", hex::encode(member.blake3)))
            .exists());
    }
    // A valid installed tree is sufficient even after a cache object is lost.
    fs::remove_file(fixture.pack_path()).unwrap();
    assert_eq!(fixture.install(&cancel).unwrap(), code);
    fs::write(fixture.pack_path(), &fixture.pack_bytes).unwrap();
    fs::write(code.join("game.exe"), b"damaged").unwrap();
    assert_eq!(fixture.install(&cancel).unwrap(), code);
    assert_eq!(fs::read(code.join("game.exe")).unwrap(), b"own executable");
    assert_eq!(fs::read_dir(&fixture.layout.work).unwrap().count(), 0);
}

#[test]
fn transport_pack_size_hash_and_member_hash_fail_before_generation_commit() {
    for corruption in ["size", "pack hash", "member hash"] {
        let mut fixture = PackedFixture::new();
        match corruption {
            "size" => {
                fs::write(fixture.pack_path(), &fixture.pack_bytes[1..]).unwrap();
            }
            "pack hash" => {
                let mut bytes = fixture.pack_bytes.clone();
                bytes[0] ^= 1;
                fs::write(fixture.pack_path(), bytes).unwrap();
            }
            _ => {
                let other = *blake3::hash(b"different member").as_bytes();
                fixture.package.content.files[0].blake3 = other;
                fixture.package.content.blocks[0].blake3 = other;
            }
        }
        let error = fixture.install(&AtomicBool::new(false)).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("mismatch"), "{corruption}: {message}");
        assert!(!fixture
            .layout
            .releases
            .join(hex::encode(fixture.hash))
            .exists());
        assert_eq!(fs::read_dir(&fixture.layout.work).unwrap().count(), 0);
    }
}

#[test]
fn transport_pack_cancellation_during_copy_discards_the_staged_generation() {
    let mut fixture = PackedFixture::new();
    let large = vec![b'x'; 64 * 1024 * 1024];
    let mut bytes = b"prefix".to_vec();
    bytes.extend_from_slice(&large);
    fixture.package.content = Content::whole_files(
        vec![file("prefix.bin", b"prefix"), file("game.exe", &large)],
        vec![Pack {
            object: ObjectRef {
                blake3: *blake3::hash(&bytes).as_bytes(),
                size: bytes.len() as u64,
            },
            members: vec![0, 1],
        }],
    )
    .unwrap();
    fs::write(fixture.pack_path(), &bytes).unwrap();
    let cancel = AtomicBool::new(false);
    let done = AtomicBool::new(false);
    let result = thread::scope(|scope| {
        scope.spawn(|| {
            let started = std::time::Instant::now();
            while !done.load(Ordering::Acquire) && started.elapsed() < Duration::from_secs(10) {
                for entry in fs::read_dir(&fixture.layout.work).unwrap().flatten() {
                    if fs::metadata(entry.path().join("files/game.exe"))
                        .is_ok_and(|metadata| metadata.len() > 0)
                    {
                        cancel.store(true, Ordering::Release);
                        return;
                    }
                }
                thread::sleep(Duration::from_millis(1));
            }
        });
        let result = fixture.install(&cancel);
        done.store(true, Ordering::Release);
        result
    });
    assert!(
        cancel.load(Ordering::Acquire),
        "copy completed before the cancellation fixture observed it"
    );
    assert!(result.unwrap_err().to_string().contains("cancelled"));
    assert!(!fixture
        .layout
        .releases
        .join(hex::encode(fixture.hash))
        .exists());
    assert_eq!(fs::read_dir(&fixture.layout.work).unwrap().count(), 0);
    // Cancellation does not consume or mutate the verified transport object.
    assert_eq!(fs::read(fixture.pack_path()).unwrap(), bytes);
}

/// One zstd frame of `bytes` written by hand (RFC 8878), so that no encoder
/// is built for the tests: the content size in the header, then blocks of
/// at most 128 KiB - a run of one byte as an RLE block, anything else as it
/// is.
fn frame(bytes: &[u8]) -> Vec<u8> {
    let mut frame = vec![0x28, 0xB5, 0x2F, 0xFD, 0xA0];
    frame.extend((bytes.len() as u32).to_le_bytes());
    let chunks: Vec<_> = bytes.chunks(128 * 1024).collect();
    for (index, chunk) in chunks.iter().enumerate() {
        let run = chunk.iter().all(|byte| *byte == chunk[0]);
        let last = index + 1 == chunks.len();
        let header = (chunk.len() as u32) << 3 | u32::from(run) << 1 | u32::from(last);
        frame.extend(&header.to_le_bytes()[..3]);
        frame.extend(if run { &chunk[..1] } else { chunk });
    }
    frame
}

fn object(bytes: &[u8]) -> ObjectRef {
    ObjectRef {
        blake3: *blake3::hash(bytes).as_bytes(),
        size: bytes.len() as u64,
    }
}

/// A content of `blocks/1` and the bytes of its packs: the bytes of `files`
/// one after another, cut into blocks of the given pack, codec and length.
fn cut(files: &[(&str, &[u8])], blocks: &[(u32, Codec, usize)]) -> (Content, Vec<Vec<u8>>) {
    let stream: Vec<u8> = files.iter().flat_map(|(_, bytes)| bytes.to_vec()).collect();
    let count = blocks.iter().map(|block| block.0 as usize + 1).max();
    let mut packs = vec![Vec::new(); count.unwrap()];
    let mut at = 0;
    let blocks = blocks
        .iter()
        .map(|&(pack, codec, size)| {
            let bytes = &stream[at..at + size];
            at += size;
            let stored = match codec {
                Codec::Raw => bytes.to_vec(),
                Codec::Zstd => frame(bytes),
            };
            packs[pack as usize].extend(&stored);
            Block {
                size: size as u64,
                blake3: *blake3::hash(bytes).as_bytes(),
                pack,
                codec,
                stored: stored.len() as u64,
            }
        })
        .collect();
    assert_eq!(at, stream.len(), "the blocks cover the files");
    let content = Content {
        files: files
            .iter()
            .map(|(path, bytes)| file(path, bytes))
            .collect(),
        blocks,
        packs: packs.iter().map(|pack| object(pack)).collect(),
    };
    (content, packs)
}

/// A library and the releases of one game in it, cut into blocks.
struct BlocksFixture {
    _root: TempDir,
    paths: Paths,
    layout: Layout,
}

impl BlocksFixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::for_test(root.path());
        paths.create().unwrap();
        ensure_dir(&paths.library_packs()).unwrap();
        let layout = Layout::new(&paths, &identity()).unwrap();
        Self {
            _root: root,
            paths,
            layout,
        }
    }

    fn pack_path(&self, pack: &ObjectRef) -> PathBuf {
        let name = format!("{}.pack", hex::encode(pack.blake3));
        self.paths.library_packs().join(name)
    }

    /// The package of `content` (read back from its `blocks/1` bytes) with
    /// the packs in the library.
    fn release(&self, content: &Content, packs: &[Vec<u8>], entrypoint: &str) -> Package {
        for (pack, bytes) in content.packs.iter().zip(packs) {
            fs::write(self.pack_path(pack), bytes).unwrap();
        }
        let content = content.encode_blocks().unwrap();
        let manifest = serde_json::json!({"format":3,"kind":"game",
            "gameKey":hex::encode(identity().game_key().unwrap()),"version":"own-fixture",
            "requires":["native-windows-x64/1","blocks/1"],"permissions":{},
            "page":{"title":"Own fixture"},
            "payload":{"entrypoint":entrypoint,"content":object(&content)}});
        let manifest = Manifest::decode(&serde_json::to_vec(&manifest).unwrap()).unwrap();
        Package::new(manifest, &content).unwrap()
    }

    fn install(&self, hash: Hash, package: &Package, cancel: &AtomicBool) -> Result<PathBuf> {
        materialize(&self.paths, &self.layout, &hash, package, cancel)
    }

    /// A small release of two blocks, installed as generation `[7; 32]`: the
    /// release the player has before the one under test.
    fn previous(&self) -> (Package, PathBuf) {
        let (content, packs) = cut(
            &[
                ("game.exe", b"MZ previous release"),
                ("data.bin", &[5; 4000]),
            ],
            &[(0, Codec::Raw, 19), (0, Codec::Zstd, 4000)],
        );
        let package = self.release(&content, &packs, "game.exe");
        let code = self
            .install([7; 32], &package, &AtomicBool::new(false))
            .unwrap();
        (package, code)
    }

    /// A refused install of generation `[8; 32]` left nothing behind, and
    /// the previous release is whole and is found installed.
    fn assert_previous_intact(&self, previous: &(Package, PathBuf)) {
        let (package, code) = previous;
        let cancel = AtomicBool::new(false);
        assert!(!self.layout.releases.join(hex::encode([8; 32])).exists());
        assert_eq!(fs::read_dir(&self.layout.work).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&self.layout.releases).unwrap().count(), 1);
        drop(verify_tree(code, package.files(), &cancel, Check::Whole).unwrap());
        assert_eq!(
            fs::read(code.join("game.exe")).unwrap(),
            b"MZ previous release"
        );
        assert_eq!(&self.install([7; 32], package, &cancel).unwrap(), code);
    }
}

/// Bytes that no run of one byte describes.
fn noise(count: usize, seed: u32) -> Vec<u8> {
    let mut state = seed;
    let next = |_| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 24) as u8
    };
    (0..count).map(next).collect()
}

/// `blocks/1`: a file of several blocks in two packs, a block of several
/// small files, an empty file between blocks and after the last one, raw
/// and zstd blocks mixed - the files come out byte for byte, and so does the
/// copy of the entry EXE taken from the packs.
#[test]
fn a_release_cut_into_blocks_is_laid_out_byte_for_byte() {
    const KIB: usize = 1024;
    let program = [b"MZ".as_slice(), &noise(300 * KIB, 1)].concat();
    let zeros = vec![0u8; 1024 * KIB];
    let texture = noise(70 * KIB, 2);
    let files: [(&str, &[u8]); 8] = [
        ("game.exe", &program),
        ("config/a.ini", b"first=1\n"),
        ("config/b.ini", b"second=22\n"),
        ("config/empty.ini", b""),
        ("config/c.ini", b"third"),
        ("data/zeros.bin", &zeros),
        ("data/texture.bin", &texture),
        ("data/last-empty.bin", b""),
    ];
    let rest = program.len() - 250 * KIB;
    let blocks = [
        // game.exe: three blocks in two packs, the last shared with a.ini,
        // b.ini and the head of c.ini.
        (0, Codec::Raw, 100 * KIB),
        (1, Codec::Zstd, 150 * KIB),
        (0, Codec::Raw, rest + 8 + 10 + 2),
        // The tail of c.ini and the head of zeros.bin.
        (1, Codec::Zstd, 3 + 512 * KIB),
        (0, Codec::Zstd, 512 * KIB),
        (1, Codec::Raw, 30 * KIB),
        (1, Codec::Zstd, 40 * KIB),
    ];
    let (content, packs) = cut(&files, &blocks);
    assert!(content.plain_files().is_err(), "the files are cut");
    assert!(
        content.blocks[4].stored < 100,
        "a zstd block is stored smaller"
    );
    let fixture = BlocksFixture::new();
    let package = fixture.release(&content, &packs, "game.exe");
    let copy = entry_executable_copy(&fixture.paths, &identity(), &[8; 32], &package).unwrap();
    assert!(fs::read(&copy).unwrap() == program);
    drop(copy);
    let cancel = AtomicBool::new(false);
    let code = fixture.install([8; 32], &package, &cancel).unwrap();
    for (path, bytes) in files {
        let placed = fs::read(join_relative(&code, path)).unwrap();
        assert!(placed == bytes, "{path}");
    }
    assert_eq!(fs::read_dir(&fixture.layout.work).unwrap().count(), 0);

    // An entry EXE that lies inside a block of several files, after other
    // files: only its own bytes are copied.
    let small: [(&str, &[u8]); 3] = [
        ("a.txt", b"before"),
        ("bin/game.exe", b"MZ small program"),
        ("z.txt", b"after"),
    ];
    let (content, packs) = cut(&small, &[(0, Codec::Zstd, 10), (0, Codec::Raw, 17)]);
    let package = fixture.release(&content, &packs, "bin/game.exe");
    let copy = entry_executable_copy(&fixture.paths, &identity(), &[9; 32], &package).unwrap();
    assert_eq!(fs::read(&copy).unwrap(), b"MZ small program");
}

/// The vector of the protocol: a frame of libzstd level 19 and a frame
/// without a declared size, as a real encoder wrote them.
#[test]
fn the_unpack_vector_of_the_protocol_installs_to_its_expected_files() {
    let vector = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../spec/vectors/package/ok/unpack-raw-zstd.json");
    let vector: serde_json::Value = serde_json::from_slice(&fs::read(vector).unwrap()).unwrap();
    let content = serde_json::to_vec(&vector["content"]).unwrap();
    let content = Content::decode_blocks(&content).unwrap();
    let packs: Vec<Vec<u8>> = vector["packBytes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pack| hex::decode(pack.as_str().unwrap()).unwrap())
        .collect();
    assert!(content
        .blocks
        .iter()
        .any(|block| block.codec == Codec::Zstd));
    let fixture = BlocksFixture::new();
    let package = fixture.release(&content, &packs, "Game.exe");
    let code = fixture
        .install([8; 32], &package, &AtomicBool::new(false))
        .unwrap();
    let expected = vector["expect"]["fileBytes"].as_object().unwrap();
    assert_eq!(expected.len(), content.files.len());
    for (path, bytes) in expected {
        let bytes = hex::decode(bytes.as_str().unwrap()).unwrap();
        let placed = fs::read(join_relative(&code, path)).unwrap();
        assert_eq!(placed, bytes, "{path}");
    }
}

/// A release whose packs or blocks are not what `content.json` declares is
/// refused, the half-built folder is removed, and the release the player
/// has stays whole and installed.
#[test]
fn a_broken_block_refuses_the_install_and_keeps_the_previous_release() {
    let program = [b"MZ".as_slice(), &noise(3000, 3)].concat();
    let tail = noise(600, 4);
    let files: [(&str, &[u8]); 3] = [
        ("game.exe", &program),
        ("data/run.bin", &[9; 5000]),
        ("data/tail.bin", &tail),
    ];
    let blocks = [
        (0, Codec::Raw, 2000),
        (1, Codec::Zstd, 1002 + 5000),
        (0, Codec::Raw, 600),
    ];
    // Stored bytes for block 1: a frame that states no size and gives
    // 256 KiB where the block declares 6002 bytes.
    let bomb = {
        let mut frame = vec![0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x50];
        for last in [0u32, 1] {
            let header = (128 * 1024) << 3 | 1 << 1 | last;
            frame.extend(&header.to_le_bytes()[..3]);
            frame.push(9);
        }
        frame
    };
    for case in [
        "raw block corrupted",
        "zstd block corrupted",
        "bomb",
        "foreign block hash",
        "foreign file hash",
        "short pack",
        "long pack",
    ] {
        let fixture = BlocksFixture::new();
        let previous = fixture.previous();
        let (mut content, mut packs) = cut(&files, &blocks);
        let expected = match case {
            "raw block corrupted" => {
                packs[0][2100] ^= 1;
                "native block 2 mismatch"
            }
            "zstd block corrupted" => {
                *packs[1].last_mut().unwrap() ^= 1;
                "native block 1 mismatch"
            }
            "bomb" => {
                packs[1] = bomb.clone();
                content.blocks[1].stored = bomb.len() as u64;
                content.packs[1] = object(&bomb);
                "longer than the block"
            }
            "foreign block hash" => {
                content.blocks[0].blake3 = [1; 32];
                "native block 0 mismatch"
            }
            "foreign file hash" => {
                content.files[1].blake3 = [1; 32];
                "native object hash mismatch: data/run.bin"
            }
            "short pack" => {
                packs[0].pop();
                "native pack size mismatch"
            }
            _ => {
                packs[1].push(0);
                "native pack size mismatch"
            }
        };
        let package = fixture.release(&content, &packs, "game.exe");
        let error = fixture
            .install([8; 32], &package, &AtomicBool::new(false))
            .unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains(expected), "{case}: {error}");
        fixture.assert_previous_intact(&previous);
        // The copy of the entry EXE reads blocks 0 and 1 by the same rules.
        let copy = entry_executable_copy(&fixture.paths, &identity(), &[8; 32], &package);
        let whole = ["raw block corrupted", "foreign file hash"].contains(&case);
        assert_eq!(copy.is_ok(), whole, "{case}");
    }
}

/// A cancellation between the blocks of a file: the half-built folder is
/// removed, the packs are untouched, the previous release stays whole, and
/// the same install succeeds afterwards.
#[test]
fn a_cancelled_install_from_blocks_keeps_the_previous_release() {
    const MIB: usize = 1024 * 1024;
    let fixture = BlocksFixture::new();
    let previous = fixture.previous();
    let bulk = vec![0u8; 48 * MIB];
    let files: [(&str, &[u8]); 2] = [("game.exe", b"MZ next release"), ("bulk.bin", &bulk)];
    let mut blocks = vec![(0, Codec::Raw, 15)];
    blocks.extend((0..48).map(|index| (index % 2, Codec::Zstd, MIB)));
    let (content, packs) = cut(&files, &blocks);
    let package = fixture.release(&content, &packs, "game.exe");
    let cancel = AtomicBool::new(false);
    let done = AtomicBool::new(false);
    let result = thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Acquire) {
                for entry in fs::read_dir(&fixture.layout.work).unwrap().flatten() {
                    if fs::metadata(entry.path().join("files/bulk.bin"))
                        .is_ok_and(|metadata| metadata.len() > 0)
                    {
                        cancel.store(true, Ordering::Release);
                        return;
                    }
                }
                thread::sleep(Duration::from_millis(1));
            }
        });
        let result = fixture.install([8; 32], &package, &cancel);
        done.store(true, Ordering::Release);
        result
    });
    assert!(
        cancel.load(Ordering::Acquire),
        "the install completed before the cancellation fixture observed it"
    );
    assert!(result.unwrap_err().to_string().contains("cancelled"));
    fixture.assert_previous_intact(&previous);
    for (pack, bytes) in content.packs.iter().zip(&packs) {
        assert_eq!(&fs::read(fixture.pack_path(pack)).unwrap(), bytes);
    }
    cancel.store(false, Ordering::Release);
    let code = fixture.install([8; 32], &package, &cancel).unwrap();
    assert!(fs::read(code.join("bulk.bin")).unwrap() == bulk);
}

/// The memory of an install does not grow with a file: blocks are read and
/// decoded a window at a time, and a window holds at most 192 MiB of stored
/// bytes, decoded bytes and decoder windows - also for a file of thousands
/// of blocks of the largest size. A file of many blocks comes out whole
/// through many windows.
#[test]
fn blocks_are_decoded_a_bounded_window_at_a_time() {
    let block = |codec, size, stored| Block {
        size,
        blake3: [1; 32],
        pack: 0,
        codec,
        stored,
    };
    let cost = |blocks: &[Block]| -> u64 {
        let held =
            |block: &Block| block.stored + block.size * (1 + u64::from(block.codec == Codec::Zstd));
        blocks.iter().map(held).sum()
    };
    const MIB: u64 = 1024 * 1024;
    for (blocks, expected) in [
        // The largest blocks: 100 GiB of them are still four at a time.
        (
            vec![block(Codec::Zstd, MAX_BLOCK_BYTES, MAX_BLOCK_BYTES); 6400],
            4,
        ),
        (
            vec![block(Codec::Raw, MAX_BLOCK_BYTES, MAX_BLOCK_BYTES); 6400],
            6,
        ),
        // The blocks the packer cuts.
        (vec![block(Codec::Zstd, 4 * MIB, MIB); 25_600], 8),
        (vec![block(Codec::Zstd, 1, 9); 3], 3),
    ] {
        let mut rest = blocks.as_slice();
        while !rest.is_empty() {
            let count = window(rest);
            assert_eq!(count, expected.min(rest.len()));
            assert!(cost(&rest[..count]) <= 192 * MIB);
            rest = &rest[count..];
        }
    }
    // A whole file of the old form is never part of a window: it is passed
    // on as it is read.
    let old = block(Codec::Raw, 16 * 1024 * MIB, 16 * 1024 * MIB);
    assert_eq!(window(&[block(Codec::Raw, 1, 1), old, old]), 1);

    let bulk = noise(300 * 40_000, 5);
    let files: [(&str, &[u8]); 2] = [("game.exe", b"MZ"), ("bulk.bin", &bulk)];
    let mut blocks = vec![(0, Codec::Raw, 2)];
    blocks.extend((0..300).map(|index| (index % 3, Codec::Zstd, 40_000)));
    let (content, packs) = cut(&files, &blocks);
    let fixture = BlocksFixture::new();
    let package = fixture.release(&content, &packs, "game.exe");
    let code = fixture
        .install([8; 32], &package, &AtomicBool::new(false))
        .unwrap();
    assert!(fs::read(code.join("bulk.bin")).unwrap() == bulk);
}

#[test]
fn preparation_key_changes_only_with_recipe_or_inputs() {
    let (mut descriptor, _, _) = package_of(
        &identity(),
        vec![
            file("game.exe", b"game"),
            file("prepare/helper.exe", b"helper"),
        ],
        vec![],
        Some(ObjectRef {
            blake3: [3; 32],
            size: 100,
        }),
    );
    let key = preparation_key(&identity(), &descriptor, &[]).unwrap();
    descriptor.manifest.page.attribution = Some(dodged_package::Attribution {
        independent_project: true,
        sources: vec![dodged_package::SourceAttribution {
            source: "fixture".into(),
            title: "Original fixture".into(),
            studio: Some("Fixture studio".into()),
        }],
    });
    assert_eq!(key, preparation_key(&identity(), &descriptor, &[]).unwrap());
    descriptor.manifest.version = "2".into();
    descriptor.content.files[0] = file("game.exe", b"new game");
    assert_eq!(key, preparation_key(&identity(), &descriptor, &[]).unwrap());
    descriptor.content.files[1] = file("prepare/helper.exe", b"new helper");
    assert_ne!(key, preparation_key(&identity(), &descriptor, &[]).unwrap());
}

struct Fixture {
    _root: TempDir,
    paths: Paths,
    identity: GameIdentity,
    descriptor: Package,
    hash: Hash,
    declaration: OriginalAssets,
    bindings: BTreeMap<String, SourceBinding>,
    original: PathBuf,
}
impl Fixture {
    fn new(input: &[u8]) -> Self {
        let output = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../.work");
        ensure_dir(&output).unwrap();
        let canonical_output = fs::canonicalize(output).unwrap();
        let non_verbatim_output = canonical_output
            .to_str()
            .and_then(|s| s.strip_prefix(r"\\?\"))
            .map(PathBuf::from)
            .unwrap_or(canonical_output);
        let root = tempfile::Builder::new()
            .prefix("byoa-native-")
            .tempdir_in(non_verbatim_output)
            .unwrap();
        let paths = Paths::for_test(root.path());
        paths.create().unwrap();
        ensure_dir(&paths.library_packs()).unwrap();
        let mut identity = identity();
        identity.game_sale = format!(
            "0:{}",
            blake3::hash(root.path().to_string_lossy().as_bytes()).to_hex()
        );
        let original = root.path().join("original");
        ensure_dir(&original).unwrap();
        fs::write(original.join("asset.bin"), input).unwrap();
        fs::write(original.join("neighbor.bin"), b"unlisted source").unwrap();
        let source = AssetSource {
            id: "fixture".into(),
            product: Product::Steam { app_id: 480 },
            discovery: None,
            variants: vec![AssetVariant {
                id: "own-fixture".into(),
                files: vec![file("asset.bin", input)],
            }],
        };
        let binding = originals::validate_source(&source, &original)
            .unwrap()
            .binding;
        let declaration = OriginalAssets {
            schema: 1,
            profile: "own-fixture".into(),
            sources: vec![source],
            assets: vec![],
            outputs: vec![
                file("original.bin", input),
                file("fixture.txt", b"prepared by own fixture\n"),
            ],
        };
        let declaration_bytes = serde_json::to_vec(&declaration).unwrap();
        let declaration_ref = ObjectRef {
            blake3: *blake3::hash(&declaration_bytes).as_bytes(),
            size: declaration_bytes.len() as u64,
        };
        fs::write(
            paths
                .library_packs()
                .join(format!("{}.pack", hex::encode(declaration_ref.blake3))),
            declaration_bytes,
        )
        .unwrap();
        // Built separately as an example, never shipped as a launcher binary.
        let binary = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("examples/byoa_fixture.exe");
        let binary =
            fs::read(binary).expect("first run cargo build -p dodged-roles --example byoa_fixture");
        let (descriptor, bytes, content) = package_of(
            &identity,
            vec![
                file("game.exe", &binary),
                file("prepare/helper.exe", &binary),
                file("prepare/chunks/chunk_0000.zst", &binary),
            ],
            vec![],
            Some(declaration_ref),
        );
        let hash = *blake3::hash(&bytes).as_bytes();
        for object in [binary, bytes, content] {
            fs::write(
                paths.library_packs().join(format!(
                    "{}.pack",
                    hex::encode(blake3::hash(&object).as_bytes())
                )),
                object,
            )
            .unwrap();
        }
        Self {
            _root: root,
            paths,
            identity,
            descriptor,
            hash,
            declaration,
            bindings: BTreeMap::from([("fixture".into(), binding)]),
            original,
        }
    }
    fn prepare(&self, cancel: &AtomicBool) -> Result<PreparedGame> {
        prepare_with_progress(
            &self.paths,
            &self.identity,
            &self.hash,
            &self.descriptor,
            &self.bindings,
            cancel,
            &mut |_| {},
            &mut |spawn| spawn().map(drop),
        )
    }
    fn launch(&self, key: &str) -> Result<RunningNative> {
        launch(
            &self.paths,
            &self.identity,
            &self.hash,
            &self.descriptor,
            &self.bindings,
            &[],
            1,
            key,
            Some(&ConnectServer::parse("127.0.0.1:2302", &"07".repeat(32)).unwrap()),
            &AtomicBool::new(false),
            &mut |spawn| spawn().map(drop),
        )
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let key = self.identity.key().unwrap();
        for kind in ["Prepare", "Native"] {
            let name: Vec<u16> = format!("DODGED.{kind}.{}", &key[..40])
                .encode_utf16()
                .chain(Some(0))
                .collect();
            unsafe {
                windows_sys::Win32::Security::Isolation::DeleteAppContainerProfile(name.as_ptr());
            }
        }
    }
}

fn broker_wallet(paths: &Paths) -> std::sync::Arc<dodged_wallet::WalletStore> {
    let store = dodged_wallet::WalletStore::new(&paths.app_data).unwrap();
    // Public BIP39 test vector, never a real wallet.
    store
            .import_local(
                dodged_wallet::SecretString::new(
                    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about".into(),
                ),
                dodged_wallet::WalletVersion::V4R2,
                None,
            )
            .unwrap();
    std::sync::Arc::new(store)
}

/// Main's side of the channel, as src-tauri runs it for a native game:
/// served with the GameKey of the launched game.
fn serve_broker(
    running: &mut RunningNative,
    identity: &GameIdentity,
    store: std::sync::Arc<dodged_wallet::WalletStore>,
    state_dir: PathBuf,
) -> thread::JoinHandle<std::io::Result<()>> {
    let ends = running.take_sdk().expect("launch has an SDK channel");
    assert!(running.take_sdk().is_none());
    let game_key = identity.game_key().unwrap();
    thread::spawn(move || {
        dodged_sdk_proto::serve(
            ends.read,
            ends.write,
            &game_key,
            &mut dodged_wallet::SdkBroker {
                store: &store,
                state_dir: &state_dir,
                testnet: true,
            },
            &mut dodged_sdk_proto::Limits::default(),
        )
    })
}

/// The server's checks of `ticket/3` (protocol §8) for the fixture's test
/// server of `game`; the account. A server of another game refuses it.
fn check_ticket(t: &[u8], game: &[u8; 32]) -> (String, [u8; 32]) {
    use dodged_sdk_proto::ticket::{Ticket, TESTNET};
    let ticket = Ticket::parse(t, TESTNET).unwrap();
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
    ticket.verify(game, (&[7; 32], &[13; 32]), now).unwrap();
    assert!(ticket
        .verify(&[0x51; 32], (&[7; 32], &[13; 32]), now)
        .is_err());
    (
        dodged_sdk_proto::ids::player_id(&ticket.delegation.wallet.public_key),
        ticket.delegation.device_key,
    )
}

#[test]
#[ignore = "build own byoa_fixture example; run explicitly"]
fn own_native_fixture_prepares_launches_repairs_and_keeps_saves() {
    let fixture = Fixture::new(b"own original fixture");
    let cancel = AtomicBool::new(false);
    // The caller learns the preparer's processes once, when it has started.
    let mut started = Vec::new();
    let prepared = prepare_with_progress(
        &fixture.paths,
        &fixture.identity,
        &fixture.hash,
        &fixture.descriptor,
        &fixture.bindings,
        &cancel,
        &mut |_| {},
        &mut |spawn| {
            started.push(spawn()?.active().unwrap());
            Ok(())
        },
    )
    .unwrap();
    assert!(started.len() == 1 && started[0] >= 1);
    assert_eq!(fixture.prepare(&cancel).unwrap().key, prepared.key);
    let layout = Layout::new(&fixture.paths, &fixture.identity).unwrap();
    assert!(layout
        .prepared
        .join(&prepared.key)
        .join("ready.json")
        .is_file());
    let mut running = fixture.launch(&prepared.key).unwrap();
    let wallet = broker_wallet(&fixture.paths);
    let broker = serve_broker(
        &mut running,
        &fixture.identity,
        wallet.clone(),
        fixture.paths.app_data.join("state"),
    );
    assert!(running.wait().unwrap().success());
    drop(running);
    broker.join().unwrap().unwrap();
    for name in ["prepare-stdout.log", "game-stdout.log"] {
        assert!(fs::read_to_string(layout.logs.join(name))
            .unwrap()
            .contains("BYOA_FIXTURE_OK"));
    }
    let saves = fixture.paths.saves.join(fixture.identity.key().unwrap());
    // K1: the game got a ticket over the inherited channel, signed in main.
    let game_key = fixture.identity.game_key().unwrap();
    let (account, ticket_device) =
        check_ticket(&fs::read(saves.join("ticket.bin")).unwrap(), &game_key);
    // The game saw its own GameKey in Welcome (policy §8, self-check).
    assert_eq!(
        fs::read_to_string(saves.join("welcome-game-key.txt")).unwrap(),
        hex::encode(game_key)
    );
    // The server chosen in the browser reaches the game only by context.json.
    assert_eq!(
        fs::read_to_string(saves.join("connect.txt")).unwrap(),
        format!("127.0.0.1:2302\n{}", "07".repeat(32))
    );
    // The typed context names the game, the release and the granted flags
    // (none: the fixture's manifest asks for no permission).
    assert_eq!(
        fs::read_to_string(saves.join("game.txt")).unwrap(),
        format!(
            "-3 {} 1 {}\n[]",
            hex::encode(game_key),
            hex::encode(fixture.hash)
        )
    );
    let persona = fs::read_to_string(saves.join("persona.txt")).unwrap();
    assert_eq!(persona.lines().next(), Some(account.as_str()));
    let device = wallet.device_public_key().unwrap();
    assert_eq!(
        ticket_device, device,
        "one device key: the DPAPI key of the profile"
    );
    assert_eq!(
        fs::read(saves.join("original.bin")).unwrap(),
        b"own original fixture"
    );
    fs::write(
        layout
            .prepared
            .join(&prepared.key)
            .join("data/original.bin"),
        b"corrupt",
    )
    .unwrap();
    assert!(fixture.launch(&prepared.key).is_err());
    assert_eq!(fixture.prepare(&cancel).unwrap().key, prepared.key);
    fs::write(fixture.original.join("asset.bin"), b"unsupported update").unwrap();
    assert!(fixture.launch(&prepared.key).is_err());
    fs::write(fixture.original.join("asset.bin"), b"own original fixture").unwrap();
    let stale = layout.prepared.join("3".repeat(64));
    ensure_dir(&stale).unwrap();
    fs::write(stale.join("own.bin"), b"stale").unwrap();
    let mut permissions = fs::metadata(stale.join("own.bin")).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(stale.join("own.bin"), permissions).unwrap();
    let interrupted = layout.work.join("prepare-deadbeef");
    ensure_dir(&interrupted).unwrap();
    fs::write(interrupted.join("partial.bin"), b"interrupted").unwrap();
    let unknown = layout.work.join("user-files");
    ensure_dir(&unknown).unwrap();
    fs::write(unknown.join("keep.bin"), b"leave unknown data").unwrap();
    prune(
        &fixture.paths,
        &fixture.identity,
        &[(fixture.hash, prepared.key.clone())],
    )
    .unwrap();
    assert!(!stale.exists());
    assert!(!interrupted.exists());
    assert!(unknown.join("keep.bin").exists());
    // S5: the preparer's SID kept no entry on the prepared data it wrote.
    let acl = std::process::Command::new("icacls")
        .arg(layout.prepared.join(&prepared.key).join("data"))
        .output()
        .unwrap();
    // icacls prints an AppContainer SID as is: only the game's one is left.
    let acl = String::from_utf8_lossy(&acl.stdout).into_owned();
    let sandboxes: std::collections::BTreeSet<_> = acl
        .split_whitespace()
        .filter_map(|word| word.split_once(':'))
        .filter(|(sid, _)| sid.starts_with("S-1-15-2-"))
        .collect();
    assert_eq!(sandboxes.len(), 2, "{acl}");
    assert!(sandboxes.iter().all(|(_, rights)| !rights.contains('W')));
    assert_eq!(
        sandboxes.iter().map(|(sid, _)| sid).min(),
        sandboxes.iter().map(|(sid, _)| sid).max(),
        "{acl}"
    );
    // S4: the profiles exist until the game is removed, then their folders go.
    let key = fixture.identity.key().unwrap();
    let packages = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("Packages");
    let profiles = [NATIVE, PREPARE].map(|kind| packages.join(profile_name(kind, &key)));
    assert!(profiles.iter().all(|folder| folder.is_dir()));
    cleanup(&fixture.paths, &fixture.identity).unwrap();
    assert!(profiles.iter().all(|folder| !folder.exists()));
    assert!(saves.join("original.bin").exists());
    assert_eq!(
        fs::read(fixture.original.join("asset.bin")).unwrap(),
        b"own original fixture"
    );
    assert!(read_declaration(&fixture.paths, &fixture.descriptor)
        .unwrap()
        .is_some());
}

/// S7: what a game leaves behind cannot break its next launch without a
/// word. Temp is emptied before every launch, links included and never
/// followed; a pre-existing link in saves before the sandbox ACE is granted
/// refuses the launch and names its path.
#[test]
#[ignore = "build own byoa_fixture example; run explicitly"]
fn links_left_by_a_game_do_not_silently_break_its_next_launch() {
    let fixture = Fixture::new(b"own original fixture");
    let cancel = AtomicBool::new(false);
    let prepared = fixture.prepare(&cancel).unwrap();
    let saves = fixture.paths.saves.join(fixture.identity.key().unwrap());
    let temporary = saves.join("temp");
    ensure_dir(&temporary).unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("kept.txt"), b"not the game's").unwrap();
    fs::write(temporary.join("a.tmp"), b"left over").unwrap();
    fs::hard_link(temporary.join("a.tmp"), temporary.join("b.tmp")).unwrap();
    crate::tests::junction(&temporary.join("junction"), outside.path());

    // Pre-existing hard link in saves before the ACE is granted: `validate_tree`
    // must refuse before `write_acl` can propagate permissions through it.
    fs::write(saves.join("save.dat"), b"progress").unwrap();
    fs::hard_link(saves.join("save.dat"), saves.join("save-link.dat")).unwrap();
    let error = format!("{:#}", fixture.launch(&prepared.key).err().unwrap());
    assert!(error.contains("Запуску мешает ссылка"), "{error}");
    assert!(error.contains("save"), "{error}");
    assert!(!error.contains(r"\\?\"), "{error}");
    assert_eq!(fs::read_dir(&temporary).unwrap().count(), 0);
    assert_eq!(
        fs::read(outside.path().join("kept.txt")).unwrap(),
        b"not the game's"
    );

    fs::remove_file(saves.join("save-link.dat")).unwrap();
    let mut running = fixture.launch(&prepared.key).unwrap();
    let _sdk = running.take_sdk();
    running.kill().unwrap();
    drop(running);
    assert_eq!(fs::read(saves.join("save.dat")).unwrap(), b"progress");
}

#[test]
#[ignore = "build own byoa_fixture example; run explicitly"]
fn cancelled_preparation_does_not_commit_partial_generation_and_can_retry() {
    let fixture = Fixture::new(b"fixture:hold\nsynthetic data");
    let cancel = AtomicBool::new(false);
    let layout = Layout::new(&fixture.paths, &fixture.identity).unwrap();
    thread::scope(|scope| {
        let cancel = &cancel;
        let work = &layout.work;
        scope.spawn(move || {
            let start = std::time::Instant::now();
            while start.elapsed() < Duration::from_secs(10) {
                if fs::read_dir(work)
                    .unwrap()
                    .filter_map(Result::ok)
                    .any(|entry| entry.path().join("data/original.bin").is_file())
                {
                    cancel.store(true, Ordering::Release);
                    return;
                }
                thread::sleep(Duration::from_millis(10));
            }
            panic!("preparer fixture did not create its output");
        });
        assert!(fixture
            .prepare(cancel)
            .unwrap_err()
            .to_string()
            .contains("cancelled"));
    });
    assert_eq!(fs::read_dir(&layout.prepared).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&layout.work).unwrap().count(), 0);
    cancel.store(false, Ordering::Release);
    fixture.prepare(&cancel).unwrap();
    assert_eq!(
        fs::read(fixture.original.join("asset.bin")).unwrap(),
        b"fixture:hold\nsynthetic data"
    );
    assert_eq!(fixture.declaration.outputs.len(), 2);
}

/// Policy §1: a preparation past its time limit is stopped and leaves
/// nothing; the fixture holds for 2 s, the limit here is 0.5 s.
#[test]
#[ignore = "build own byoa_fixture example; run explicitly"]
fn preparation_past_its_time_limit_is_stopped() {
    let fixture = Fixture::new(b"fixture:hold\nsynthetic data");
    TEST_PREPARE_LIMIT.with(|limit| limit.set(Some(Duration::from_millis(500))));
    let error = fixture.prepare(&AtomicBool::new(false)).unwrap_err();
    TEST_PREPARE_LIMIT.with(|limit| limit.set(None));
    let failure = error.downcast_ref::<GameFailure>().expect("a game failure");
    assert!(
        failure.message.contains("остановлена"),
        "{}",
        failure.message
    );
    let layout = Layout::new(&fixture.paths, &fixture.identity).unwrap();
    assert_eq!(fs::read_dir(&layout.prepared).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&layout.work).unwrap().count(), 0);
    fixture.prepare(&AtomicBool::new(false)).unwrap();
}

#[test]
fn incremental_update_copies_unchanged_files_and_skips_decoding_their_packs() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };

    let link_count = |path: &Path| -> u32 {
        let f = File::open(path).unwrap();
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        assert_ne!(
            unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) },
            0
        );
        info.nNumberOfLinks
    };

    let fixture = BlocksFixture::new();
    let cancel = AtomicBool::new(false);
    let m1 = [1u8; 32];
    let m2 = [2u8; 32];
    let unchanged = vec![0x5Au8; 64 * 1024];

    let (c1, p1) = cut(
        &[("game.exe", b"MZ v1"), ("unchanged.pak", &unchanged)],
        &[(0, Codec::Zstd, 5), (1, Codec::Raw, unchanged.len())],
    );
    let pkg1 = fixture.release(&c1, &p1, "game.exe");
    let _code1 = fixture.install(m1, &pkg1, &cancel).unwrap();

    // v2 puts `unchanged.pak` first in its own pack and follows it immediately
    // with changed `game.exe` and `empty.ini` (verifying `reused_block_mask`
    // does not let a following changed file defeat skipping the earlier block).
    let (c2, p2) = cut(
        &[
            ("unchanged.pak", &unchanged),
            ("game.exe", b"MZ v2"),
            ("empty.ini", b""),
        ],
        &[(0, Codec::Raw, unchanged.len()), (1, Codec::Zstd, 5)],
    );
    let pkg2 = fixture.release(&c2, &p2, "game.exe");
    fs::remove_file(fixture.pack_path(&c2.packs[0])).unwrap();

    let mut progress = Vec::new();
    let code2 = materialize_releasing(
        &fixture.paths,
        &fixture.layout,
        &m2,
        &pkg2,
        Some(&m1),
        &|_| false,
        &mut |_| {},
        &cancel,
        &mut |step| progress.push(step),
    )
    .unwrap();

    assert!(progress.iter().any(|s| s.phase == "verifying"));
    assert!(progress.iter().any(|s| s.phase == "installing"));
    assert_eq!(fs::read(code2.join("game.exe")).unwrap(), b"MZ v2");
    assert_eq!(fs::read(code2.join("unchanged.pak")).unwrap(), unchanged);
    assert!(code2.join("empty.ini").is_file());

    // Verified local copy keeps `link_count == 1` even before `prune`, so
    // AppContainer `DODGED.Net` never fails `validate_tree`.
    assert_eq!(link_count(&code2.join("unchanged.pak")), 1);
    assert_eq!(link_count(&code2.join("game.exe")), 1);
    drop(verify_tree(&code2, pkg2.files(), &cancel, Check::Whole).unwrap());
    prune(&fixture.paths, &identity(), &[(m2, "0".repeat(64))]).unwrap();
    assert!(!fixture.layout.releases.join(hex::encode(m1)).exists());
    drop(verify_tree(&code2, pkg2.files(), &cancel, Check::Whole).unwrap());
}

#[test]
fn cancelled_incremental_update_preserves_active_release() {
    let fixture = BlocksFixture::new();
    let never = AtomicBool::new(false);
    let m1 = [3u8; 32];
    let m2 = [4u8; 32];
    let unchanged = vec![0xA5u8; 32 * 1024];

    let (c1, p1) = cut(
        &[("game.exe", b"MZ active"), ("data.pak", &unchanged)],
        &[(0, Codec::Raw, 9), (1, Codec::Raw, unchanged.len())],
    );
    let pkg1 = fixture.release(&c1, &p1, "game.exe");
    let code1 = fixture.install(m1, &pkg1, &never).unwrap();

    let (c2, p2) = cut(
        &[("game.exe", b"MZ updated"), ("data.pak", &unchanged)],
        &[(0, Codec::Raw, 10), (1, Codec::Raw, unchanged.len())],
    );
    let pkg2 = fixture.release(&c2, &p2, "game.exe");

    let cancel = AtomicBool::new(false);
    let result = materialize_releasing(
        &fixture.paths,
        &fixture.layout,
        &m2,
        &pkg2,
        Some(&m1),
        &|_| false,
        &mut |_| {},
        &cancel,
        &mut |step| {
            if step.phase == "installing" {
                cancel.store(true, Ordering::Release);
            }
        },
    );
    assert!(result.is_err());
    assert!(!fixture.layout.releases.join(hex::encode(m2)).exists());
    assert_eq!(fs::read_dir(&fixture.layout.work).unwrap().count(), 0);
    drop(verify_tree(&code1, pkg1.files(), &never, Check::Whole).unwrap());
}

#[test]
fn incremental_update_falls_back_on_damaged_or_linked_old_file() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };

    let link_count = |path: &Path| -> u32 {
        let f = File::open(path).unwrap();
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        assert_ne!(
            unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) },
            0
        );
        info.nNumberOfLinks
    };

    let fixture = BlocksFixture::new();
    let cancel = AtomicBool::new(false);
    let m1 = [5u8; 32];
    let m2 = [6u8; 32];
    let payload_a = vec![0x11u8; 16 * 1024];
    let payload_b = vec![0x22u8; 16 * 1024];

    let (c1, p1) = cut(
        &[
            ("game.exe", b"MZ v1"),
            ("corrupt.bin", &payload_a),
            ("linked.bin", &payload_b),
        ],
        &[
            (0, Codec::Raw, 5),
            (1, Codec::Raw, payload_a.len()),
            (2, Codec::Raw, payload_b.len()),
        ],
    );
    let pkg1 = fixture.release(&c1, &p1, "game.exe");
    let code1 = fixture.install(m1, &pkg1, &cancel).unwrap();

    // Corrupt one old file and hard-link the other outside `releases/`.
    let mut bad = fs::read(code1.join("corrupt.bin")).unwrap();
    bad[0] ^= 0xff;
    fs::write(code1.join("corrupt.bin"), bad).unwrap();
    fs::hard_link(code1.join("linked.bin"), fixture._root.path().join("ext.link")).unwrap();

    let (c2, p2) = cut(
        &[
            ("game.exe", b"MZ v2"),
            ("corrupt.bin", &payload_a),
            ("linked.bin", &payload_b),
        ],
        &[
            (0, Codec::Raw, 5),
            (1, Codec::Raw, payload_a.len()),
            (2, Codec::Raw, payload_b.len()),
        ],
    );
    let pkg2 = fixture.release(&c2, &p2, "game.exe");
    let code2 = materialize_releasing(
        &fixture.paths,
        &fixture.layout,
        &m2,
        &pkg2,
        Some(&m1),
        &|_| false,
        &mut |_| {},
        &cancel,
        &mut |_| {},
    )
    .unwrap();

    assert_eq!(fs::read(code2.join("corrupt.bin")).unwrap(), payload_a);
    assert_eq!(fs::read(code2.join("linked.bin")).unwrap(), payload_b);
    assert_eq!(link_count(&code2.join("corrupt.bin")), 1);
    assert_eq!(link_count(&code2.join("linked.bin")), 1);
}
