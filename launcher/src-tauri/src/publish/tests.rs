//! Tests of the wizard: the draft on disk, the terms and questions of the
//! messages, a curator's list, and the `#[ignore]` stands (a local repack,
//! the testnet fixture).

use super::change::*;
use super::draft::*;
use super::list;
use super::record::*;
use super::steps::*;
use super::view::*;
use crate::releases::{self, Book, Read};
use crate::ton_reads::tests::wait_for;
use anyhow::{ensure, Context, Result};
use dodged_package::{Hash, BYOA, DEPS, NATIVE_WINDOWS_X64};
use dodged_sdk_proto::ids::{self, GameKey};
use dodged_ton::body::{self, Keys};
use dodged_ton::read::{GameMutable, Release};
use num_bigint::BigUint;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tonlib_core::TonAddress;

fn id(n: u8) -> TonAddress {
    TonAddress::new(0, tonlib_core::TonHash::from([n; 32]))
}

fn page() -> PageForm {
    PageForm {
        title: "Тест".into(),
        entrypoint: "Game.exe".into(),
        summary: "Строка 1\nСтрока 2".into(),
        genres: Vec::new(),
        require_seeding: false,
        requirements: None,
    }
}

/// A ready game folder of our own: an EXE that imports only a DLL of
/// Windows and never runs here.
fn folder(dir: &Path) -> PathBuf {
    let game = dir.join("game");
    std::fs::create_dir_all(game.join("data")).unwrap();
    let exe = dodged_core::game::pe::fixture(&["KERNEL32.dll"]);
    std::fs::write(game.join("Game.exe"), exe).unwrap();
    std::fs::write(game.join("data/level.bin"), vec![7u8; 1000]).unwrap();
    std::fs::write(game.join("empty.txt"), b"").unwrap();
    game
}

/// The root of the wizard: `dodged.json` under the form, the one set of
/// permissions whatever the file asks, the release number as the version.
#[test]
fn the_form_goes_over_the_folder_file_and_a_declaration_brings_byoa() -> Result<()> {
    let base = json!({"kind": "game", "version": "0.9", "requires": [NATIVE_WINDOWS_X64],
        "permissions": {"internet": false, "lan": true, "clipboard": true},
        "page": {"title": "Старое", "genres": ["RPG"]}, "future": 1,
        "payload": {"entrypoint": "Old.exe", "prepare": {"directory": "preparer", "entrypoint": "preparer/p.exe", "abi": 1}}});
    let t = template(Some(base), &page(), 3, Some(b"{}"))?;
    assert_eq!(t["page"]["title"], "Тест");
    assert_eq!(t["page"]["summary"], "Строка 1\nСтрока 2");
    assert_eq!(t["page"]["genres"][0], "RPG");
    assert_eq!(t["future"], 1, "unknown fields stay");
    assert_eq!(t["payload"]["entrypoint"], "Game.exe");
    assert_eq!(t["payload"]["prepare"]["abi"], 1);
    assert_eq!(t["version"], "3", "the release number, not a typed version");
    assert_eq!(
        t["permissions"],
        json!({"internet": true, "lan": false, "clipboard": false})
    );
    assert_eq!(t["requires"], json!([NATIVE_WINDOWS_X64, BYOA]));
    assert_eq!(t["payload"]["originalAssets"]["size"], 2);
    // Without the file: a plain game with the same permissions.
    let plain = template(None, &page(), 1, None)?;
    assert_eq!(plain["kind"], "game");
    assert_eq!(plain["version"], "1");
    assert_eq!(plain["requires"], json!([NATIVE_WINDOWS_X64]));
    assert_eq!(plain["permissions"], t["permissions"]);
    assert!(plain["payload"].get("originalAssets").is_none());
    assert!(template(Some(json!([])), &page(), 1, None).is_err());

    // Data-only package (`deps/1` without `native-windows-x64/1` and empty entrypoint).
    let data_form = PageForm {
        title: "Файлы игры".into(),
        entrypoint: String::new(),
        summary: String::new(),
        genres: Vec::new(),
        require_seeding: false,
        requirements: None,
    };
    let data_t = template(Some(json!({"requires": [DEPS]})), &data_form, 1, None)?;
    assert_eq!(data_t["requires"], json!([DEPS]));
    assert!(data_t["payload"].get("entrypoint").is_none());
    assert_eq!(
        data_t["permissions"],
        json!({"internet": false, "lan": false, "clipboard": false})
    );

    // Dependent game (`payload.uses` automatically adds `deps/1` to `requires`).
    let dep_key = "ab".repeat(32);
    let dep_t = template(
        Some(json!({"payload": {"uses": [dep_key]}})),
        &page(),
        1,
        None,
    )?;
    assert_eq!(dep_t["requires"], json!([NATIVE_WINDOWS_X64, DEPS]));
    assert_eq!(dep_t["payload"]["uses"], json!([dep_key]));
    assert_eq!(dep_t["payload"]["entrypoint"], "Game.exe");
    Ok(())
}

/// Packing a `deps/1` data-only folder without an EXE succeeds, skips PE checks,
/// and produces a valid `deps/1` manifest once bound to a record.
#[test]
fn packing_data_only_deps_v1_folder_requires_no_exe() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("publish");
    let data_dir = dir.path().join("base-files");
    std::fs::create_dir_all(data_dir.join("assets"))?;
    std::fs::write(data_dir.join("assets/pack.bin"), vec![42u8; 512])?;
    std::fs::write(
        data_dir.join(EXTRA),
        serde_json::to_vec(&json!({"requires": [DEPS]}))?,
    )?;
    let (id, draft) = open_folder(&root, &data_dir)?;
    let shown = view(&id, &draft, &Live::default());
    assert!(shown.data_only);
    assert!(shown.executables.is_empty());

    let form = PageForm {
        title: "Базовые файлы".into(),
        entrypoint: String::new(),
        summary: "Общие ресурсы".into(),
        genres: Vec::new(),
        require_seeding: false,
        requirements: None,
    };
    let packed = pack(&root, &id, form, 1, None, &[dir.path().join("store")])?;
    assert!(packed.packed.is_some());
    bind(&root, &id, GameKey([7; 32]))?;
    let manifest_bytes = std::fs::read(draft_dir(&root, &id)?.join("manifest.json"))?;
    let manifest = dodged_package::Manifest::decode(&manifest_bytes)?;
    assert!(manifest.is_data_only());
    assert!(manifest.requires(DEPS));
    assert!(!manifest.requires(NATIVE_WINDOWS_X64));
    Ok(())
}

/// The two files of the folder are taken by their names: `dodged.json`
/// gives fields of the root, `original-assets.json` makes the game require
/// its originals and is staged as the declaration; the view says both in one
/// line. A file that does not parse is refused with its name.
#[test]
fn the_files_of_the_folder_are_taken_by_their_names() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("publish");
    let game = folder(dir.path());
    let (id, draft) = open_folder(&root, &game)?;
    let line = |draft: &Draft| view(&id, draft, &Live::default()).found;
    assert_eq!(line(&draft), None, "a plain folder");
    let plain = pack(&root, &id, page(), 1, None, &[dir.path().join("store")])?;
    assert!(plain.packed.unwrap().originals.is_empty());

    std::fs::write(
        game.join(EXTRA),
        serde_json::to_vec(&json!({"page": {"genres": ["RPG"]}, "version": "typed"}))?,
    )?;
    let original = json!({"path": "original.bin", "size": 3, "blake3": "ab".repeat(32)});
    let declaration = serde_json::to_vec(&json!({"schema": 1, "profile": "test",
        "sources": [{"id": "original", "product": {"provider": "steam", "appId": 480},
            "variants": [{"id": "v1", "files": [original]}]}]}))?;
    std::fs::write(game.join(ORIGINALS), &declaration)?;
    let before = line(&draft).unwrap();
    assert!(before.contains(EXTRA) && before.contains(ORIGINALS));
    assert!(before.contains("будет требовать"), "{before}");

    let packed = pack(&root, &id, page(), 2, None, &[dir.path().join("store")])?;
    assert_eq!(
        packed.packed.as_ref().unwrap().originals,
        ["Steam · AppID 480"]
    );
    let after = line(&packed).unwrap();
    assert!(
        after.contains("Игра требует установленную: Steam · AppID 480."),
        "{after}"
    );
    bind(&root, &id, GameKey([3; 32]))?;
    let bytes = std::fs::read(draft_dir(&root, &id)?.join("manifest.json"))?;
    let manifest = dodged_package::Manifest::decode(&bytes)?;
    assert_eq!(manifest.version, "2");
    assert_eq!(manifest.page.genres, ["RPG"]);
    assert!(manifest.requires.iter().any(|r| r == BYOA));
    // The declaration is staged with the release, by the same name.
    let store = dir.path().join("store");
    stage(&root, &id, &store, None)?;
    let sealed = dodged_net::sealed_object_path(
        &store,
        dodged_net::ObjectId::from_bytes(*blake3::hash(&declaration).as_bytes()),
    );
    assert!(sealed.is_file());

    std::fs::write(game.join(ORIGINALS), b"{}")?;
    let refused = format!(
        "{:#}",
        pack(&root, &id, page(), 2, None, &[dir.path().join("store")]).unwrap_err()
    );
    assert!(refused.contains(ORIGINALS), "{refused}");
    std::fs::write(game.join(EXTRA), b"not json")?;
    let refused = format!(
        "{:#}",
        pack(&root, &id, page(), 2, None, &[dir.path().join("store")]).unwrap_err()
    );
    assert!(refused.contains(EXTRA), "{refused}");
    Ok(())
}

/// The main EXE: every EXE of the top is offered; a service program is not
/// put in by default, and an EXE with its `<name>_Data` folder is the game
/// whatever the other names are.
#[test]
fn the_main_exe_is_the_one_that_is_not_a_service_program() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let exe = |name: &str| std::fs::write(dir.path().join(name), b"synthetic").unwrap();
    let offered = || executables(dir.path());
    let chosen = || executables(dir.path()).1;
    assert_eq!(offered(), (vec![], None));
    // Only service programs: none is put in, the developer chooses.
    exe("CrashReporter.exe");
    exe("UnityCrashHandler64.exe");
    assert_eq!(
        offered(),
        (vec!["CrashReporter.exe".into(), "UnityCrashHandler64.exe".into()], None)
    );
    // A folder like the owner's: the first by the alphabet is not the game.
    for service in [
        "unins000.exe",
        "vc_redist.x64.exe",
        "Setup.exe",
        "QtWebHelper.EXE",
    ] {
        exe(service);
    }
    exe("Game.exe");
    std::fs::write(dir.path().join("notes.txt"), b"")?;
    std::fs::create_dir(dir.path().join("tools.exe"))?;
    assert_eq!(offered().0.len(), 7);
    assert_eq!(chosen().as_deref(), Some("Game.exe"));
    // Several games: none is put in.
    exe("Editor.exe");
    assert_eq!(chosen(), None);
    // The folder `<name>_Data` names the game among them.
    std::fs::create_dir(dir.path().join("Game_Data"))?;
    assert_eq!(chosen().as_deref(), Some("Game.exe"));
    Ok(())
}

/// A game whose name holds a service word stays in the list: «CrashDrive»
/// beside its `Launcher.exe` is offered, only not put in by default.
#[test]
fn a_game_named_like_a_service_program_is_still_offered() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for name in ["CrashDrive.exe", "Launcher.exe"] {
        std::fs::write(dir.path().join(name), b"synthetic")?;
    }
    let (offered, chosen) = executables(dir.path());
    assert_eq!(offered, ["CrashDrive.exe", "Launcher.exe"]);
    assert_eq!(chosen.as_deref(), Some("Launcher.exe"));
    std::fs::create_dir(dir.path().join("CrashDrive_Data"))?;
    assert_eq!(executables(dir.path()).1.as_deref(), Some("CrashDrive.exe"));
    Ok(())
}

/// The draft path of the wizard without TON: pack → bind a GameKey →
/// stage into a store; the root changes with the key, the content not.
#[test]
fn a_folder_is_packed_bound_to_its_record_and_staged() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("publish");
    let game = folder(dir.path());
    let before = std::fs::read(game.join("Game.exe"))?;
    let (id, draft) = open_folder(&root, &game)?;
    assert_eq!(id, draft_id(&game.canonicalize()?));
    assert_eq!(
        executables(&draft.folder),
        (vec!["Game.exe".to_owned()], Some("Game.exe".to_owned()))
    );
    assert!(
        stage(&root, &id, &dir.path().join("store"), None).is_err(),
        "nothing bound yet"
    );
    let packed = pack(&root, &id, page(), 1, None, &[dir.path().join("store")])?;
    let p = packed.packed.as_ref().unwrap();
    assert_eq!((p.files, p.bytes), (3, before.len() as u64 + 1000));
    assert_eq!(p.longest_path, "data/level.bin".len());
    assert!(packed.manifest.is_none());
    let a = bind(&root, &id, GameKey([1; 32]))?;
    let b = bind(&root, &id, GameKey([2; 32]))?;
    assert_ne!(a.manifest, b.manifest, "the root names its record");
    assert_eq!(
        a.packed.unwrap().content,
        b.packed.as_ref().unwrap().content
    );
    let bytes = std::fs::read(draft_dir(&root, &id)?.join("manifest.json"))?;
    let manifest = dodged_package::Manifest::decode(&bytes)?;
    assert_eq!(manifest.game_key, [2; 32]);
    let granted = &manifest.permissions;
    assert!(granted.internet && !granted.lan && !granted.clipboard);
    assert_eq!(manifest.version, "1");
    assert_eq!(manifest.page.summary, "Строка 1\nСтрока 2");
    let store = dir.path().join("store");
    let staged = stage(&root, &id, &store, None)?;
    assert_eq!(hex::encode(staged), b.manifest.clone().unwrap());
    assert!(
        dodged_net::sealed_object_path(&store, dodged_net::ObjectId::from_bytes(staged)).is_file()
    );
    // The game folder is only read: its EXE is not changed.
    assert_eq!(std::fs::read(game.join("Game.exe"))?, before);
    // A kept draft opens again with its record.
    let (again, kept) = open_folder(&root, &game)?;
    assert_eq!((again, kept.game_key), (id, Some(GameKey([2; 32]))));
    Ok(())
}

/// The libraries of the game (`pe::check_package`): a DLL of a
/// redistributable package that an EXE of the package or a DLL next to it
/// imports lies in the folder of that EXE, though this computer has the
/// package; until then nothing is packed. The preparer `dodged.json` names
/// is checked though its name marks a service program. An EXE that is not
/// read as a program is refused by its name. Every image is our own and
/// never runs.
#[test]
fn a_game_without_its_libraries_is_not_packed() -> Result<()> {
    use dodged_core::game::pe::fixture;
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("publish");
    let game = folder(dir.path());
    let (id, _) = open_folder(&root, &game)?;
    let packing = || pack(&root, &id, page(), 1, None, &[dir.path().join("store")]);
    let refusal = || format!("{:#}", packing().unwrap_err());
    let exe = fixture(&["KERNEL32.dll", "MSVCP140.dll", "VCRUNTIME140.dll"]);
    std::fs::write(game.join("Game.exe"), exe)?;
    assert_eq!(
        refusal(),
        "Игре нужны MSVCP140.dll, VCRUNTIME140.dll (Microsoft Visual C++ 2015–2022) для Game.exe, а в чистой Windows их нет. Положите эти файлы рядом с этим EXE — Microsoft это разрешает."
    );
    let content = draft_dir(&root, &id)?.join("content.json");
    assert!(!content.exists(), "nothing is packed");
    // The MSVCP140 of the folder needs one DLL more.
    let msvcp = fixture(&[
        "VCRUNTIME140.dll",
        "VCRUNTIME140_1.dll",
        "api-ms-win-crt-heap-l1-1-0.dll",
    ]);
    std::fs::write(game.join("msvcp140.dll"), msvcp)?;
    std::fs::write(game.join("vcruntime140.dll"), fixture(&["KERNEL32.dll"]))?;
    assert_eq!(
        refusal(),
        "Игре нужен VCRUNTIME140_1.dll (Microsoft Visual C++ 2015–2022) для Game.exe, а в чистой Windows его нет. Положите этот файл рядом с этим EXE — Microsoft это разрешает."
    );
    std::fs::write(game.join("vcruntime140_1.dll"), fixture(&["KERNEL32.dll"]))?;
    packing()?;
    assert!(content.exists());
    std::fs::create_dir_all(game.join("prepare"))?;
    std::fs::write(game.join("prepare/helper.exe"), fixture(&["XINPUT1_3.dll"]))?;
    packing()?;
    let prepare = json!({"payload": {"prepare":
        {"directory": "prepare", "entrypoint": "prepare/helper.exe", "abi": 1}}});
    std::fs::write(game.join(EXTRA), serde_json::to_vec(&prepare)?)?;
    assert_eq!(
        refusal(),
        "Игре нужен XINPUT1_3.dll (DirectX (June 2010)) для prepare/helper.exe, а в чистой Windows его нет. Положите этот файл рядом с этим EXE — Microsoft это разрешает."
    );
    std::fs::remove_file(game.join(EXTRA))?;
    std::fs::write(game.join("Game.exe"), b"MZ cut")?;
    assert_eq!(
        refusal(),
        "Файл игры Game.exe не читается: это не программа Windows (PE)"
    );
    Ok(())
}

// ---- a game in blocks (`blocks/1`) ----

/// [`folder`] with six files of 1 MiB: each is a block of its own, so the
/// folder is eight blocks — `Game.exe`, the six, `data/level.bin`.
fn large_folder(dir: &Path) -> PathBuf {
    let game = folder(dir);
    for n in 0..6u8 {
        std::fs::write(game.join(format!("data/big{n}.bin")), vec![n + 1; 1 << 20]).unwrap();
    }
    game
}

/// The `.pack` files in `packs` of a draft.
fn packs_of(root: &Path, id: &str) -> usize {
    let packs = draft_dir(root, id).unwrap().join("packs");
    let files = std::fs::read_dir(packs).into_iter().flatten().flatten();
    files
        .filter(|file| file.path().extension().is_some_and(|ext| ext == "pack"))
        .count()
}

/// A game is packed in blocks: `content.json` of `blocks/1`, the entry
/// `blocks/1` in `requires`, the packs in `packs` of the draft. A launcher
/// and its sources keep the old form, which the launchers before read. A
/// packing of the old form left in the draft is no source of blocks.
#[test]
fn a_game_is_packed_in_blocks_and_a_launcher_in_whole_files() -> Result<()> {
    use dodged_package::{Content, Manifest, BLOCKS};
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("publish");
    let store = dir.path().join("store");
    let game = large_folder(dir.path());
    let (id, _) = open_folder(&root, &game)?;
    let file =
        |name: &str| -> Result<Vec<u8>> { Ok(std::fs::read(draft_dir(&root, &id)?.join(name))?) };
    let requires = || -> Result<Vec<String>> {
        bind(&root, &id, GameKey([1; 32]))?;
        Ok(Manifest::decode(&file("manifest.json")?)?.requires)
    };
    let old = dodged_net::package::author_content(&game)?.content;
    std::fs::write(draft_dir(&root, &id)?.join("content.json"), &old)?;
    let packed = pack(&root, &id, page(), 1, None, &[store.clone()])?
        .packed
        .unwrap();
    assert_eq!((packed.compressed, packed.reused), (8, 0));
    let content = Content::decode_blocks(&file("content.json")?)?;
    assert_eq!((content.files.len(), content.blocks.len()), (9, 8));
    assert_eq!(packs_of(&root, &id), content.packs.len());
    assert!(requires()?.iter().any(|entry| entry == BLOCKS));
    stage(&root, &id, &store, None)?;

    // The same folder as a launcher (its sources hold the launcher's
    // recipe): whole files, nothing in `packs`.
    let sources = dir.path().join("sources");
    std::fs::create_dir_all(sources.join("tools"))?;
    std::fs::write(sources.join("Cargo.toml"), b"[package]")?;
    std::fs::write(sources.join(dodged_net::package::LAUNCHER_RECIPE), b"{}")?;
    let mut launcher = load(&root, &id)?;
    launcher.source = Some(sources.canonicalize()?);
    save(&root, &id, &launcher)?;
    let packed = pack(&root, &id, page(), 2, None, &[store.clone()])?
        .packed
        .unwrap();
    assert_eq!((packed.stored, packed.compressed, packed.reused), (0, 0, 0));
    assert_eq!(file("content.json")?, old);
    assert!(Content::decode_blocks(&old).is_err() && Content::decode(&old).is_ok());
    assert!(Content::decode_blocks(&file("source.json")?).is_err());
    assert!(requires()?.iter().all(|entry| entry != BLOCKS));
    assert_eq!(packs_of(&root, &id), 0);
    stage(&root, &id, &dir.path().join("launcher-store"), None)?;
    Ok(())
}

/// An update asks nothing: the packing before — `content.json` of the draft,
/// its packs in the role's store once the release was seeded, in `packs` of
/// the draft until then — gives every block that did not change. The same
/// folder compresses nothing and writes no pack; one edited file is one
/// block; without the packs on this disk the folder is packed whole, to the
/// same content.
#[test]
fn an_update_takes_the_unchanged_blocks_from_the_packing_before() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("publish");
    let store = dir.path().join("store");
    let game = large_folder(dir.path());
    let (id, _) = open_folder(&root, &game)?;
    let facts = |release: u32, store: &Path| -> Result<Packed> {
        let draft = pack(&root, &id, page(), release, None, &[store.to_path_buf()])?;
        Ok(draft.packed.unwrap())
    };
    let first = facts(1, &store)?;
    assert_eq!((first.compressed, first.reused), (8, 0));
    assert!(first.stored > 0 && first.stored < first.bytes);
    assert_eq!(packs_of(&root, &id), first.packs);
    // Packed again before it is seeded («Создать запись», then «Опубликовать
    // релиз»): the packs of the draft give every block.
    let again = facts(1, &store)?;
    assert_eq!((again.compressed, again.reused), (0, 8));
    assert_eq!(again.content, first.content);
    bind(&root, &id, GameKey([1; 32]))?;
    stage(&root, &id, &store, None)?;
    assert_eq!(packs_of(&root, &id), 0, "the packs moved into the store");

    // The published release, packed again: nothing is compressed, no pack
    // is written, and the release is staged from what the store holds.
    let second = facts(2, &store)?;
    assert_eq!((second.compressed, second.reused), (0, 8));
    assert_eq!(second.content, first.content);
    assert_eq!(packs_of(&root, &id), 0);
    stage(&root, &id, &store, None)?;
    // Such an update needs no room; without the packs it needs the folder.
    let content = std::fs::read(draft_dir(&root, &id)?.join("content.json"))?;
    let content = dodged_package::Content::decode_blocks(&content)?;
    let elsewhere = dir.path().join("elsewhere");
    let packs = draft_dir(&root, &id)?.join("packs");
    let need = |before: Option<&dodged_package::Content>, store: &Path| {
        bytes_to_write(&game, before, &[store, &packs])
    };
    assert_eq!(need(Some(&content), &store)?, 0);
    assert_eq!(need(Some(&content), &elsewhere)?, first.bytes);
    assert_eq!(need(None, &store)?, first.bytes);

    // One file changed: one block is compressed, seven are taken.
    std::fs::write(game.join("data/big3.bin"), vec![99u8; 1 << 20])?;
    let third = facts(3, &store)?;
    assert_eq!((third.compressed, third.reused), (1, 7));
    assert_ne!(third.content, second.content);
    stage(&root, &id, &store, None)?;

    // The release was published from another computer: its packs are not on
    // this disk. The folder is packed whole, without a question.
    let whole = facts(4, &elsewhere)?;
    assert_eq!((whole.compressed, whole.reused), (8, 0));
    assert_eq!(whole.content, third.content);
    assert_eq!(packs_of(&root, &id), whole.packs);
    stage(&root, &id, &elsewhere, None)?;
    Ok(())
}

/// The packs of a draft that a failed layout moved out come back to it; the
/// author installed the release: its packs moved from the role's store into
/// the library, and the next packing still takes every block from there and
/// lays out without copying a pack.
#[test]
fn a_failed_layout_gives_the_packs_back_and_installed_packs_still_count() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("publish");
    let (store, library) = (dir.path().join("store"), dir.path().join("library"));
    let game = large_folder(dir.path());
    let (id, _) = open_folder(&root, &game)?;
    let stores = [store.clone(), library.clone()];
    let first = pack(&root, &id, page(), 1, None, &stores)?.packed.unwrap();
    bind(&root, &id, GameKey([1; 32]))?;
    let move_packs = |from: &Path, to: &Path| -> Result<()> {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "pack") {
                std::fs::rename(&path, to.join(path.file_name().context("name")?))?;
            }
        }
        Ok(())
    };
    let staging = store.join("staging");
    move_packs(&draft_dir(&root, &id)?.join("packs"), &staging)?;
    give_back(&root, &id, &staging);
    assert_eq!(packs_of(&root, &id), first.packs);
    std::fs::remove_dir_all(&staging)?;
    stage(&root, &id, &store, Some(&library))?;
    assert_eq!(packs_of(&root, &id), 0);

    move_packs(&store, &library)?;
    let second = pack(&root, &id, page(), 2, None, &stores)?.packed.unwrap();
    assert_eq!((second.compressed, second.reused), (0, 8));
    assert_eq!(packs_of(&root, &id), 0);
    stage(&root, &id, &store, Some(&library))?;
    Ok(())
}

/// What the wizard shows after a packing: the size of the files, the size
/// in the packs and the two counts of blocks. A packing that would not fit
/// on the disk is refused before it starts, in plain words.
#[test]
fn the_view_gives_the_sizes_and_the_counts_of_a_packing() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("publish");
    let game = large_folder(dir.path());
    let (id, _) = open_folder(&root, &game)?;
    let draft = pack(&root, &id, page(), 1, None, &[dir.path().join("store")])?;
    let shown = view(&id, &draft, &Live::default()).packed.unwrap();
    let exe = std::fs::metadata(game.join("Game.exe"))?.len();
    assert_eq!(shown.bytes, exe + 1000 + 6 * (1 << 20));
    assert!(shown.stored > 0 && shown.stored < shown.bytes);
    assert_eq!((shown.compressed, shown.reused), (8, 0));
    let sent = serde_json::to_value(&shown)?;
    assert_eq!(sent["stored"], shown.stored);
    assert_eq!(
        (&sent["compressed"], &sent["reused"]),
        (&json!(8), &json!(0))
    );
    // A draft kept by a launcher before blocks reads, and shows no sizes.
    let mut kept = serde_json::to_value(&draft)?;
    for field in ["stored", "compressed", "reused"] {
        kept["packed"].as_object_mut().unwrap().remove(field);
    }
    let kept: Draft = serde_json::from_value(kept)?;
    assert_eq!(view(&id, &kept, &Live::default()).packed.unwrap().stored, 0);

    assert!(enough_space(5, 5).is_ok());
    let refused = enough_space(3 << 30, 1 << 30).unwrap_err().to_string();
    assert!(
        refused.starts_with("Недостаточно места на диске")
            && refused.contains("нужно 3.0 ГБ, свободно 1.0 ГБ"),
        "{refused}"
    );
    Ok(())
}

/// A record is named by the address of its game in any form — its link, its
/// GameKey, the TON address of the record as another program writes it; an
/// address of the other network or chain and a text that is none say why.
#[test]
fn a_record_is_named_by_any_form_of_its_address() {
    let game = GameKey([0x5a; 32]);
    let account = id(0x5a);
    let network = crate::ton_reads::family().network_id;
    let testnet = network == ids::TESTNET;
    for text in [
        ids::link(network, &game),
        game.to_hex(),
        account.to_hex(),
        account.to_base64_url_flags(false, testnet),
        account.to_base64_url_flags(true, testnet),
        account.to_base64_std_flags(false, testnet),
    ] {
        assert_eq!(named(&text).unwrap(), game, "{text}");
    }
    let other = if testnet { ids::MAINNET } else { ids::TESTNET };
    let masterchain = TonAddress::new(-1, tonlib_core::TonHash::from([0x5a; 32]));
    for (text, why) in [
        (ids::link(other, &game), "другой сети"),
        (account.to_base64_url_flags(false, !testnet), "другой сети"),
        (masterchain.to_hex(), "не из цепи 0"),
        (
            masterchain.to_base64_url_flags(false, testnet),
            "не из цепи 0",
        ),
        ("Fixture".to_owned(), "нужен адрес игры"),
    ] {
        let refusal = named(&text).unwrap_err().to_string();
        assert!(refusal.contains(why), "{text}: {refusal}");
    }
}

/// «Мои записи»: the records of the bound drafts with their titles and
/// kinds, then the rest of the publish journal; a draft without a record is
/// no line, and a record of both is one line with the number the journal's
/// read gave.
#[test]
fn own_records_are_the_bound_drafts_and_the_publish_journal() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("publish");
    let (a, b, c) = (GameKey([1; 32]), GameKey([2; 32]), GameKey([3; 32]));
    let keep = |name: &str, change: &dyn Fn(&mut Draft)| -> Result<()> {
        let folder = dir.path().join(name);
        std::fs::create_dir_all(&folder)?;
        let (id, mut draft) = open_folder(&root, &folder)?;
        change(&mut draft);
        save(&root, &id, &draft)
    };
    keep("Titled", &|draft| {
        draft.game_key = Some(a);
        draft.page = Some(page());
    })?;
    keep("Sources", &|draft| {
        draft.game_key = Some(b);
        // The launcher's recipe makes its sources a launcher's.
        let recipe = draft.folder.join(dodged_net::package::LAUNCHER_RECIPE);
        std::fs::create_dir_all(recipe.parent().unwrap()).unwrap();
        std::fs::write(recipe, b"{}").unwrap();
        draft.source = Some(draft.folder.clone());
    })?;
    keep("Unbound", &|_| {})?;
    let journal = std::collections::BTreeMap::from([(a, Some(7)), (c, None)]);
    let line = |game: GameKey, game_id, title: Option<&str>, kind| OwnRecord {
        game_key: game,
        link: ids::link(ids::TESTNET, &game),
        game_id,
        tag: crate::catalog::record_tag(game_id, game),
        title: title.map(str::to_owned),
        kind,
    };
    assert_eq!(
        own_records(&root, &journal, ids::TESTNET),
        [
            line(b, None, Some("Sources"), Some(OwnKind::Launcher)),
            line(a, Some(7), Some("Тест"), Some(OwnKind::Game)),
            line(c, None, None, None),
        ]
    );
    assert_eq!(
        serde_json::to_value(line(c, None, None, Some(OwnKind::CuratorList)))?,
        json!({
            "gameKey": c.to_hex(),
            "link": format!("dodged://-3/{c}"),
            "gameId": null,
            "tag": &c.to_hex()[..8],
            "title": null,
            "kind": "curatorList",
        })
    );
    Ok(())
}

/// A launcher: the same folder with a folder of sources. They are packed
/// into `source.json`, named by `payload.source` of a `launcher` root, and
/// staged with the release (policy §9).
#[test]
fn a_launcher_draft_packs_and_seeds_its_sources() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("publish");
    let build = folder(dir.path());
    let sources = dir.path().join("sources");
    std::fs::create_dir_all(sources.join("src"))?;
    std::fs::write(sources.join("Cargo.toml"), b"[package]")?;
    std::fs::write(sources.join("src/main.rs"), b"fn main() {}")?;
    // An EXE with a version in its resources: the record names it, not the
    // number of the release.
    let windows = std::env::var_os("SystemRoot").map(PathBuf::from);
    let system = windows.map(|root| root.join("System32").join("kernel32.dll"));
    let version = system.as_deref().and_then(crate::setup::file_version);
    if let (Some(system), Some(_)) = (&system, version) {
        std::fs::copy(system, build.join("Game.exe"))?;
    }
    std::fs::create_dir_all(sources.join("tools"))?;
    std::fs::write(sources.join(dodged_net::package::LAUNCHER_RECIPE), b"{}")?;
    let (id, mut draft) = open_folder(&root, &build)?;
    draft.source = Some(sources.canonicalize()?);
    save(&root, &id, &draft)?;
    let packed = pack(&root, &id, page(), 1, None, &[dir.path().join("store")])?;
    let p = packed.packed.as_ref().unwrap();
    assert_eq!(p.source_files, Some(3));
    let bound = bind(&root, &id, GameKey([4; 32]))?;
    let bytes = std::fs::read(draft_dir(&root, &id)?.join("manifest.json"))?;
    let manifest = dodged_package::Manifest::decode(&bytes)?;
    assert_eq!(manifest.kind, dodged_package::Kind::Launcher);
    let named = version.map_or("1".to_owned(), crate::setup::version_text);
    assert_eq!(manifest.version, named);
    let listing = std::fs::read(draft_dir(&root, &id)?.join("source.json"))?;
    assert_eq!(manifest.source(), Some(reference(&listing)));
    let store = dir.path().join("store");
    let staged = stage(&root, &id, &store, None)?;
    assert_eq!(Some(hex::encode(staged)), bound.manifest);
    // A launcher's record takes no place on the Board: nobody sees it there.
    let board = on_board(GameKey([4; 32]), &read_of(4, Some((staged, 1))), &store);
    assert!(format!("{:#}", board.unwrap_err()).contains("не список куратора"));
    // The listing and its packs (small files go in packs) are seeded.
    let tree = manifest.decode_source(&listing)?;
    assert!(!tree.packs.is_empty());
    let sealed = |hash: &Hash| {
        dodged_net::sealed_object_path(&store, dodged_net::ObjectId::from_bytes(*hash)).is_file()
    };
    assert!(sealed(blake3::hash(&listing).as_bytes()));
    assert!(tree.packs.iter().all(|pack| sealed(&pack.blake3)));
    // Publish message carries SERVICE_VALUE to the record without a window.
    let message = publish_message(GameKey([4; 32]), &staged)?;
    assert_eq!(message.value, u128::from(releases::SERVICE_VALUE));
    // A launcher needs no originals.
    std::fs::write(build.join(ORIGINALS), b"{}")?;
    let refused = format!(
        "{:#}",
        pack(&root, &id, page(), 2, None, &[dir.path().join("store")]).unwrap_err()
    );
    assert!(
        refused.contains("лаунчер не требует оригиналов"),
        "{refused}"
    );
    Ok(())
}

/// A draft bound to its record is told when nobody can download its release
/// from this computer: «Раздавать» is off, or the public node is closed.
#[test]
fn the_notes_say_when_nobody_downloads_from_this_computer() {
    let bound = Draft {
        manifest: Some("ab".repeat(32)),
        ..Draft::default()
    };
    let notes = |draft: &Draft, sharing, closed| {
        let cx = Live {
            sharing,
            closed,
            ..Live::default()
        };
        view("id", draft, &cx).notes
    };
    let reachable = notes(&bound, true, false);
    assert_eq!(reachable.len(), 1);
    assert!(reachable[0].contains("с VPS или своего узла-раздатчика."));
    let closed = notes(&bound, true, true);
    assert_eq!(closed.len(), 2);
    assert!(closed[1].contains("недоступен из интернета"));
    let off = notes(&bound, false, true);
    assert_eq!(off.len(), 2);
    assert!(off[1].contains("«Раздавать» выключено"));
    // Before the release is bound there is nothing to download yet.
    assert!(notes(&Draft::default(), true, true).is_empty());
}

#[test]
fn keys_prices_and_guardian_warnings() -> Result<()> {
    let form = KeysForm {
        publisher: id(1).to_hex(),
        guardian: id(2).to_hex(),
        payout: id(3).to_hex(),
        price_usd: "1,5".into(),
        invoice_key: String::new(),
    };
    // 1,5 $ at 0,4 GRAM per USD₮: the fallback price is 0,6 GRAM.
    let t = terms(&form, Some(&id(9)), rate)?;
    assert_eq!(t.price_usd, BigUint::from(1_500_000u32));
    assert_eq!(t.price, BigUint::from(600_000_000u64));
    assert_eq!(t.invoice_key, BigUint::ZERO);
    assert_eq!(
        (&t.keys.publisher, &t.keys.guardian, &t.keys.seller_payout),
        (&id(1), &id(2), &id(3)),
        "typed keys stay"
    );
    assert!(key_warnings(&t.keys, Some(&id(9))).is_empty());
    let mut same = t.keys.clone();
    same.guardian = id(1);
    assert!(key_warnings(&same, None)[0].contains("совпадает с издателем"));
    // Keys left empty are the launcher's wallet, with the one warning.
    let empty = KeysForm::default();
    let own = terms(&empty, Some(&id(9)), no_rate)?.keys;
    assert_eq!(
        (&own.publisher, &own.guardian, &own.seller_payout),
        (&id(9), &id(9), &id(9))
    );
    let warnings = key_warnings(&own, Some(&id(9)));
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("если компьютер взломают, он не поможет"));
    let other = KeysForm {
        publisher: id(1).to_hex(),
        ..empty.clone()
    };
    assert_eq!(terms(&other, Some(&id(9)), no_rate)?.keys.guardian, id(9));
    let unnamed = format!("{:#}", terms(&empty, None, no_rate).unwrap_err());
    assert!(unnamed.contains("Другие кошельки"), "{unnamed}");
    for bad in ["-1", "1.0000001", "abc", "1e9"] {
        assert!(micro_usd(bad).is_err(), "{bad}");
    }
    assert_eq!(micro_usd("0")?, BigUint::ZERO);
    assert_eq!(micro_usd("")?, BigUint::ZERO);
    assert_eq!(micro_usd("4,99")?, BigUint::from(4_990_000u32));
    // A price of a record set by another client, to the micro-USD₮: the
    // same dollars come back from the field of «Обновить цену в GRAM».
    assert_eq!(micro_usd("1,995")?, BigUint::from(1_995_000u32));
    assert_eq!(micro_usd("0,000001")?, BigUint::from(1u8));
    // A free record reads no rate; a price without a rate is refused.
    let free = KeysForm {
        price_usd: "0".into(),
        ..form.clone()
    };
    assert_eq!(terms(&free, None, no_rate)?.price, BigUint::ZERO);
    let unknown = terms(&form, None, || Ok(BigUint::ZERO)).unwrap_err();
    assert!(unknown.to_string().contains("курс сети"), "{unknown}");
    // The fallback price is rounded up as `usdToGram` rounds.
    assert_eq!(
        fallback(&BigUint::from(1u8), || Ok(BigUint::from(1u8)))?,
        BigUint::from(1u8)
    );
    let chain = KeysForm {
        publisher: "-1:".to_owned() + &"1".repeat(64),
        ..form.clone()
    };
    assert!(terms(&chain, None, rate).is_err(), "chain 0 only");
    let key = KeysForm {
        invoice_key: "ab".repeat(32),
        ..form
    };
    assert_eq!(
        terms(&key, None, rate)?.invoice_key,
        BigUint::from_bytes_be(&[0xab; 32])
    );
    Ok(())
}

/// A second `Register` of a draft waits for the one sent before it; a
/// closed window sent nothing and does not hold the next press.
#[test]
fn a_sent_register_holds_the_next_one_for_a_while() {
    assert_eq!(register_wait(None, 1_000), None, "nothing was sent");
    assert_eq!(register_wait(Some(1_000), 1_000), Some(REGISTER_WAIT));
    assert_eq!(
        register_wait(Some(1_000), 1_000 + REGISTER_WAIT - 1),
        Some(1)
    );
    assert_eq!(register_wait(Some(1_000), 1_000 + REGISTER_WAIT), None);
}

/// M-14: only a `Register` that may have gone holds the next press (a
/// stuck curator draft then registers again after `REGISTER_WAIT`, from
/// `own_curator`); a refusal in the window or a send stopped before the
/// broadcast (a short balance) gives back the registering before it.
#[test]
fn only_a_register_that_may_have_gone_holds_the_next_press() {
    use crate::core::SendError;
    let registering = |sent_at| Registering {
        from: 5,
        publisher: String::new(),
        guardian: String::new(),
        payout: String::new(),
        price: "0".into(),
        price_usd: "0".into(),
        invoice_key: "0".into(),
        sent_at,
    };
    let now = 10_000;
    let after = |earlier: Option<u64>, delivered: Result<Signed>| {
        let mut draft = Draft {
            registering: Some(registering(None)),
            ..Draft::default()
        };
        keep_register(
            &mut draft,
            earlier.map(|at| registering(Some(at))),
            &delivered,
            now,
        );
        draft.registering.map(|kept| kept.sent_at)
    };
    let unconfirmed = || Err(SendError::Unconfirmed("сеть".into()).into());
    // Sent or maybe sent: the next press waits from now.
    assert_eq!(after(None, Ok(Signed::default())), Some(Some(now)));
    assert_eq!(after(None, unconfirmed()), Some(Some(now)));
    // Nothing went: the registering before it comes back.
    assert_eq!(after(None, Err(Declined.into())), None);
    assert_eq!(after(Some(1), Err(Declined.into())), Some(Some(1)));
    for unsent in [
        SendError::Send("Недостаточно GRAM".into()),
        SendError::NotShown,
        SendError::Build("нет".into()),
    ] {
        assert_eq!(after(None, Err(unsent.into())), None);
    }
    // A draft whose record has not shown (`own_curator`): sent 301 s ago it
    // registers again, 10 s ago it waits; nothing registered or nothing sent
    // yet — it registers.
    let again = |sent_at| register_again(Some(&registering(sent_at)), now);
    assert!(again(Some(now - REGISTER_WAIT - 1)));
    assert!(!again(Some(now - 10)));
    assert!(again(None));
    assert!(register_again(None, now));
}

/// The new record is the first one from the count before `Register`
/// with the same terms; records of others in between are skipped.
#[test]
fn the_registered_record_is_found_by_its_terms() -> Result<()> {
    let mut mine = crate::releases::tests::record([0; 32], 0, 0);
    mine.current = None;
    let registering = Registering {
        from: 5,
        publisher: mine.keys.publisher.to_hex(),
        guardian: mine.keys.guardian.to_hex(),
        payout: mine.keys.seller_payout.to_hex(),
        price: "0".into(),
        price_usd: "0".into(),
        invoice_key: "0".into(),
        sent_at: None,
    };
    let mut other = mine.clone();
    other.keys.guardian = id(9);
    let records = |n: u64| -> Result<Option<(GameKey, GameMutable)>> {
        Ok(match n {
            5 => Some((GameKey([5; 32]), other.clone())),
            6 => None,
            7 => Some((GameKey([7; 32]), mine.clone())),
            _ => panic!("record {n} is not looked at"),
        })
    };
    let rate = mine.usd_rate.clone();
    assert_eq!(
        find_record(&registering, &rate, 6, &[], records)?,
        None,
        "not yet there"
    );
    assert_eq!(
        find_record(&registering, &rate, 8, &[], records)?,
        Some((7, GameKey([7; 32])))
    );
    assert_eq!(
        find_record(&registering, &rate, 8, &[GameKey([7; 32])], records)?,
        None,
        "a record bound to another draft is not this draft's"
    );
    let other_price = Registering {
        price_usd: "1".into(),
        ..registering.clone()
    };
    assert_eq!(
        find_record(&other_price, &rate, 8, &[], records)?,
        None,
        "the price in dollars is a term too"
    );
    // Somebody registered the same terms with a UsdRate of his own: not
    // the record of this `Register`.
    let foreign_rate = id(0x5a);
    assert_ne!(foreign_rate, rate);
    assert_eq!(
        find_record(&registering, &foreign_rate, 8, &[], records)?,
        None,
        "the UsdRate is a term too"
    );
    // The same terms with a release already: another game of this wallet,
    // not the record this `Register` is waiting for.
    let published = crate::releases::tests::record([0; 32], 0, 0);
    assert!(published.current.is_some());
    let other_game = |n: u64| -> Result<Option<(GameKey, GameMutable)>> {
        Ok((n == 7).then(|| (GameKey([7; 32]), published.clone())))
    };
    assert_eq!(
        find_record(&registering, &rate, 8, &[], other_game)?,
        None,
        "a record with a release is not the new one"
    );
    Ok(())
}

/// Both ways to sign: a link to the record with the body, or the wallet
/// after the confirmation; a refusal sends nothing.
#[test]
fn a_message_goes_by_link_or_by_the_wallet_after_the_confirmation() -> Result<()> {
    let game = GameKey([4; 32]);
    let message = publish_message(game, &[8; 32])?;
    crate::core::TEST_ANSWER.set(Some(Box::new(|_| panic!("no window"))));
    let link = deliver(&message, Sign::Link, "?")?;
    let link = link.link.unwrap();
    let (target, query) = link
        .strip_prefix("ton://transfer/")
        .unwrap()
        .split_once('?')
        .unwrap();
    assert_eq!(dodged_ton::parse_address(target)?, message.to);
    assert!(query.starts_with("amount=50000000&bin="));
    crate::core::TEST_ANSWER.set(Some(Box::new(|_| None)));
    let refused = deliver(&message, Sign::Wallet, "?");
    assert!(refused.unwrap_err().to_string().contains("не подтверждена"));
    // After «Да» the one message goes to the signature; this test has no
    // wallet, so it stops there.
    assert_eq!(message.outgoing()?.value_nanoton, 50_000_000);
    // The window ends with what is sent, whatever its caller asked.
    let asked = format!(
        "?

Отправка: 0,05 GRAM → {}",
        crate::ton_reads::address_shown(&message.outgoing()?.dest, true)
    );
    crate::core::TEST_ANSWER.set(Some(Box::new(move |question| {
        (question == asked).then(Default::default)
    })));
    let unsigned = deliver(&message, Sign::Wallet, "?");
    assert!(unsigned.unwrap_err().to_string().contains("Кошелёк"));
    // Direct delivery opens no native window and reaches the wallet directly.
    crate::core::TEST_ANSWER.set(Some(Box::new(|_| panic!("no window"))));
    let direct_no_wallet = deliver_direct(&message, Sign::Wallet);
    assert!(direct_no_wallet.unwrap_err().to_string().contains("Кошелёк"));
    // The Register body names the terms; its value is the deposit and
    // the register budget.
    let terms = Terms {
        keys: Keys {
            publisher: id(1),
            guardian: id(2),
            seller_payout: id(3),
        },
        price: BigUint::from(1_700_000_000u64),
        price_usd: BigUint::from(5_000_000u32),
        invoice_key: BigUint::ZERO,
    };
    let prices = dodged_ton::fees::Prices {
        flat_gas_limit: 100,
        flat_gas_price: 6667,
        gas_price: 4_369_067,
        lump_price: 66_667,
        bit_price: 4_369_067,
        cell_price: 436_906_667,
        bit_price_ps: 0,
        cell_price_ps: 135,
        storage: Vec::new(),
    };
    // What StoreRoot owes (`fees::due_at` of its proven read) comes on top.
    let owed = 1_000u128;
    let register = register_message(&terms, &prices, &BigUint::from(owed))?;
    assert_eq!(register.to, crate::ton_reads::family().store_root);
    // What the record keeps — the deposit of this network's family
    // description (none: registration is free), at least the rent ahead of a
    // record (§3.9); the rent ahead of StoreRoot on top.
    let family = crate::ton_reads::family();
    let deposit = u128::try_from(&family.register_deposit)?;
    let record = u128::try_from(&dodged_ton::fees::rent_ahead(family, &prices, &family.rent.record))?;
    let root = u128::try_from(&dodged_ton::fees::rent_ahead(family, &prices, &family.rent.store_root))?;
    let keeps = u128::try_from(&dodged_ton::fees::record_keeps(family, &prices))?;
    let budget = u128::try_from(&prices.budget(&family.budgets.register))?;
    assert!(deposit == 0 && budget > 0 && root > 0);
    assert_eq!(keeps, deposit.max(record));
    assert_eq!(keeps, record);
    assert_eq!(register.value, keeps + budget + root + owed);
    assert!(register.outgoing()?.bounce, "a message to a contract");
    let mut p = register.body.parser();
    assert_eq!(p.load_u32(32)?, body::ops().register);
    p.load_u64(64)?;
    assert_eq!(
        (p.load_coins()?, p.load_coins()?),
        (terms.price.clone(), terms.price_usd.clone())
    );
    assert!(!key_warnings(&terms.keys, Some(&id(2))).is_empty());
    Ok(())
}

// ---- a change of an existing record ----

const GRAM: u64 = 1_000_000_000;

/// `lastRate` of the tests: 0,4 GRAM per USD₮, so 2,5 $ is 1 GRAM.
const RATE: u64 = 400_000_000;

fn rate() -> Result<BigUint> {
    Ok(BigUint::from(RATE))
}

/// A rate nothing may read: the price is free or in GRAM only.
fn no_rate() -> Result<BigUint> {
    panic!("the rate is read")
}

/// Record №7 of [`read_at_1000`] priced 2,5 $, its fallback 1 GRAM.
fn usd_read_at_1000() -> Read {
    let mut read = read_at_1000();
    read.record.price_usd = BigUint::from(2_500_000u32);
    read
}

/// Record №7 read at time 1000: publisher `id(1)`, guardian `id(2)`, on
/// sale at 1 GRAM, invoices off.
fn read_at_1000() -> Read {
    let mut record = releases::tests::record([0; 32], 1, 0);
    record.price = BigUint::from(GRAM);
    Read {
        game_id: 7,
        record,
        at: 1000,
    }
}

fn price(text: &str) -> Change {
    Change::Price {
        price_usd: text.into(),
    }
}

fn refusal(read: &Read, change: &Change) -> String {
    match plan(GameKey([4; 32]), read, change, rate) {
        Ok(_) => panic!("{change:?} is not refused"),
        Err(error) => error.to_string(),
    }
}

/// Each change is one message to the GameSale of the record with the
/// service value: `SetPrice`, or a `Guard` of one field — the keys and the
/// freeze are not in it.
#[test]
fn a_change_is_one_body_to_the_record_with_the_service_value() -> Result<()> {
    let game = GameKey([4; 32]);
    let read = read_at_1000();
    let key = "ab".repeat(32);
    let on = Some(BigUint::from_bytes_be(&[0xab; 32]));
    let mut with_key = read.clone();
    with_key.record.invoice_key = on.clone().unwrap();
    let mut off_sale = read.clone();
    off_sale.record.listed = false;
    let guard = |listed, invoice_key| body::Guard {
        listed,
        invoice_key,
        ..Default::default()
    };
    let cases = [
        (&read, price("2,5"), Signer::Publisher, None),
        (
            &read,
            Change::Listed { listed: false },
            Signer::Guardian,
            Some(guard(Some(false), None)),
        ),
        (
            &off_sale,
            Change::Listed { listed: true },
            Signer::Guardian,
            Some(guard(Some(true), None)),
        ),
        (
            &read,
            Change::InvoiceKey { key },
            Signer::Guardian,
            Some(guard(None, on)),
        ),
        (
            &with_key,
            Change::InvoiceKey { key: " ".into() },
            Signer::Guardian,
            Some(guard(None, Some(BigUint::ZERO))),
        ),
    ];
    for (read, change, signer, guard) in cases {
        let planned = plan(game, read, &change, rate)?;
        let message = &planned.message;
        assert_eq!(
            message.to,
            TonAddress::new(0, tonlib_core::TonHash::from(game.0))
        );
        assert_eq!(message.value, u128::from(releases::SERVICE_VALUE));
        let mut parser = message.body.parser();
        parser.load_u32(32)?;
        let query = parser.load_u64(64)?;
        let expected = match &guard {
            // 2,5 $ and its fallback at `RATE`: 1 GRAM.
            None => {
                let (gram, usd) = (BigUint::from(GRAM), BigUint::from(2_500_000u32));
                let rate = &crate::ton_reads::family().usd_rate.address;
                body::set_price(query, &gram, &usd, rate)?
            }
            Some(guard) => body::guard(query, guard)?,
        };
        assert_eq!(message.body.cell_hash(), expected.cell_hash(), "{change:?}");
        assert_eq!(planned.signer, signer, "{change:?}");
        let keys = &read.record.keys;
        let of_record = match signer {
            Signer::Publisher => &keys.publisher,
            Signer::Guardian => &keys.guardian,
            Signer::Payout => &keys.seller_payout,
        };
        assert_eq!(&planned.key, of_record);
    }
    Ok(())
}

/// The payout address is changed by the payout address itself, with one
/// `SetPayout` to the record — a frozen one too. An address where the money
/// would be locked is refused before anything is signed, and the facts carry
/// the warning.
#[test]
fn the_payout_address_is_changed_only_by_itself() -> Result<()> {
    let game = GameKey([4; 32]);
    let read = read_at_1000();
    let payout = |address: String| Change::Payout { address };
    let change = payout(id(5).to_hex());
    let mut frozen = read.clone();
    frozen.record.frozen = true;
    for read in [&read, &frozen] {
        let planned = plan(game, read, &change, no_rate)?;
        let message = &planned.message;
        assert_eq!(
            message.to,
            TonAddress::new(0, tonlib_core::TonHash::from(game.0))
        );
        assert_eq!(message.value, u128::from(releases::SERVICE_VALUE));
        let mut parser = message.body.parser();
        assert_eq!(parser.load_u32(32)?, body::ops().set_payout);
        let expected = body::set_payout(parser.load_u64(64)?, &id(5))?;
        assert_eq!(message.body.cell_hash(), expected.cell_hash());
        assert_eq!(message.body.bit_len(), 352);
        assert_eq!((planned.signer, &planned.key), (Signer::Payout, &id(3)));
        let facts = planned.facts.join("\n");
        for part in [
            format!(
                "Адрес выплат: сейчас {}, станет {}.",
                crate::core::address_shown(&id(3), true),
                crate::core::address_shown(&id(5), true)
            ),
            "Действует сразу".to_owned(),
            "После смены выручка пойдёт на новый адрес; вернуть прежний сможет только новый адрес."
                .to_owned(),
            format!(
                "Подписывает нынешний адрес выплат записи: {}.",
                crate::core::address_shown(&id(3), true)
            ),
        ] {
            assert!(facts.contains(&part), "{part}\n{facts}");
        }
    }
    assert_eq!(
        status(game, &read, &BigUint::ZERO).payout,
        crate::core::address_shown(&id(3), true)
    );
    assert!(status(game, &read, &BigUint::ZERO)
        .payout_warning
        .contains("только новый адрес"));

    // Where the money would be locked and no read tells yet: the record
    // itself (the contract refuses it too, 427) and the profiles of its
    // keys — refused by the one rule before the plan (`steps::change`).
    let family = crate::ton_reads::family();
    let record = TonAddress::new(0, tonlib_core::TonHash::from(game.0));
    let own = record_own(vec![crate::releases::sale(game)], &read.record.keys)?;
    let unread = |_: &TonAddress| -> Result<bool> { panic!("read") };
    for locked in [
        record,
        family.vip_pass(&id(1))?,
        family.vip_pass(&id(2))?,
        family.vip_pass(&id(3))?,
    ] {
        assert!(
            !crate::core::payout_ok(&locked, None, &own, unread)?,
            "{locked}"
        );
    }
    assert!(refusal(&read, &payout(id(3).to_hex())).contains("менять нечего"));
    let chain = "-1:".to_owned() + &"5".repeat(64);
    assert!(refusal(&read, &payout(chain)).contains("цепи 0"));
    for bad in ["", "кошелёк", "0:12"] {
        assert!(
            refusal(&read, &payout(bad.into())).contains("не адрес TON"),
            "{bad}"
        );
    }

    // The launcher's wallet signs it only as the payout address; neither
    // the publisher nor the guardian can. A link is given to anyone.
    crate::core::TEST_ANSWER.set(Some(Box::new(|_| panic!("no window"))));
    for wallet in [None, Some(id(1)), Some(id(2)), Some(id(5))] {
        let refused = change_record(game, &read, wallet.as_ref(), &change, Sign::Wallet);
        let text = refused.unwrap_err().to_string();
        assert!(
            text.contains("подписывает адрес выплат записи")
                && text.contains(&crate::core::address_shown(&id(3), true))
                && text.contains("по ссылке (QR)"),
            "{text}"
        );
    }
    let signed = change_record(game, &read, None, &change, Sign::Link)?;
    assert!(signed.link.unwrap().starts_with("ton://transfer/"));
    assert!(signed
        .facts
        .iter()
        .any(|line| line.contains("только новый адрес")));
    // The payout address itself requires the native confirmation window:
    // declining cancels without signing; accepting reaches the wallet check
    // (this test has no wallet, so it stops there).
    let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let seen_declined = seen.clone();
    crate::core::TEST_ANSWER.set(Some(Box::new(move |text| {
        *seen_declined.lock().unwrap() = text.to_owned();
        None
    })));
    let declined = change_record(game, &read, Some(&id(3)), &change, Sign::Wallet);
    assert!(declined.unwrap_err().to_string().contains("Отправка отменена"));
    assert!(seen.lock().unwrap().contains("только новый адрес"));
    crate::core::TEST_ANSWER.set(Some(Box::new(|_| Some(()))));
    let unsigned = change_record(game, &read, Some(&id(3)), &change, Sign::Wallet);
    assert!(unsigned.unwrap_err().to_string().contains("Кошелёк"));
    Ok(())
}

/// The launcher's wallet signs the price only as the publisher and a
/// `Guard` only as the guardian; the others are told whose signature it is
/// and sent to the link. A link is given to anyone, without a window.
#[test]
fn the_wallet_signs_a_change_only_as_the_key_of_the_record() -> Result<()> {
    let game = GameKey([4; 32]);
    let read = read_at_1000();
    let off = Change::Listed { listed: false };
    crate::core::TEST_ANSWER.set(Some(Box::new(|_| panic!("no window"))));
    for (change, key, other, who) in [
        (price("0"), id(1), id(2), "издатель"),
        (off.clone(), id(2), id(1), "запасной кошелёк"),
    ] {
        for wallet in [None, Some(id(9)), Some(other)] {
            let refused = change_record(game, &read, wallet.as_ref(), &change, Sign::Wallet);
            let text = refused.unwrap_err().to_string();
            assert!(
                text.contains(&format!("подписывает {who} записи"))
                    && text.contains(&crate::core::address_shown(&key, true))
                    && text.contains("по ссылке (QR)"),
                "{text}"
            );
        }
        let signed = change_record(game, &read, None, &change, Sign::Link)?;
        assert!(signed.link.unwrap().starts_with("ton://transfer/"));
        assert!(signed.sent.is_none());
        assert!(signed.facts.iter().any(|line| line.contains(who)));
    }
    // The key of the record signs directly without a native window; this
    // test has no wallet, so it stops there.
    let unsigned = change_record(game, &read, Some(&id(2)), &off, Sign::Wallet);
    assert!(unsigned.unwrap_err().to_string().contains("Кошелёк"));
    Ok(())
}

/// What the contract would refuse, and a change that changes nothing, is
/// refused before anything is signed.
#[test]
fn a_change_the_contract_refuses_or_that_changes_nothing_is_refused() -> Result<()> {
    let read = read_at_1000();
    let mut frozen = read.clone();
    frozen.record.frozen = true;
    assert!(refusal(&frozen, &price("2")).contains("отказ 431"));
    // The guardian's changes go to a frozen record too.
    assert!(plan(
        GameKey([4; 32]),
        &frozen,
        &Change::Listed { listed: false },
        no_rate
    )
    .is_ok());
    let usd = usd_read_at_1000();
    let same = refusal(&usd, &price("2,5"));
    assert!(
        same.contains("уже 2,5 $; без курса сети — 1 GRAM: менять нечего"),
        "{same}"
    );
    let mut free = read.clone();
    free.record.price = BigUint::ZERO;
    assert!(refusal(&free, &price("")).contains("уже бесплатно"));
    for bad in ["abc", "-1", "1.0000001"] {
        assert!(
            refusal(&read, &price(bad)).contains("число долларов"),
            "{bad}"
        );
    }
    // The same dollars at another rate refresh the fallback price: a change.
    let three = || Ok(BigUint::from(3 * RATE));
    let refreshed = plan(GameKey([4; 32]), &usd, &price("2,5"), three)?;
    assert!(refreshed
        .facts
        .contains(&"Новая цена: 2,5 $; без курса сети — 3 GRAM.".to_owned()));
    // A pending price: the same price again would only restart the wait;
    // the price in force is allowed — it replaces the pending one.
    let mut pending = read.clone();
    pending.record.pending_price = Some(dodged_ton::read::PendingPrice {
        price: BigUint::from(2 * GRAM),
        price_usd: BigUint::from(5_000_000u32),
        usd_rate: crate::ton_reads::family().usd_rate.address.clone(),
        activation_at: 1000 + 3600,
    });
    assert!(refusal(&pending, &price("5")).contains("уже ожидает"));
    assert!(plan(GameKey([4; 32]), &pending, &price("1"), rate).is_ok());
    // Once its time came the pending price is the price: the contract moves
    // it before the message.
    pending.at = 1000 + 3600;
    assert!(refusal(&pending, &price("5")).contains("уже 5 $"));
    assert!(plan(GameKey([4; 32]), &pending, &price("1"), rate).is_ok());

    assert!(refusal(&read, &Change::Listed { listed: true }).contains("уже в продаже"));
    let key = |text: &str| Change::InvoiceKey { key: text.into() };
    for bad in ["ab", &"zz".repeat(32), &"ab".repeat(33)] {
        assert!(refusal(&read, &key(bad)).contains("64 hex-цифры"), "{bad}");
    }
    assert!(refusal(&read, &key("")).contains("уже такие: выключены"));
    assert!(refusal(&read, &key(&"00".repeat(32))).contains("уже такие: выключены"));
    let mut with_key = read.clone();
    with_key.record.invoice_key = BigUint::from_bytes_be(&[0xab; 32]);
    assert!(refusal(&with_key, &key(&"AB".repeat(32))).contains("уже такие: ключ abab"));
    Ok(())
}

/// The facts name the record, the old and the new value, when the change
/// starts — the delay of the family, not a number of the text — who signs
/// and what is sent.
#[test]
fn the_facts_of_a_change_say_what_changes_and_when() -> Result<()> {
    let game = GameKey([4; 32]);
    let read = read_at_1000();
    let hours = crate::ton_reads::family().constants.terms_delay / 3600;
    assert!(hours > 0);
    let facts = |read: &Read, change: &Change| -> Result<String> {
        let planned = plan(game, read, change, rate)?;
        Ok(planned.facts.join("\n"))
    };
    let text = facts(&read, &price("2.5"))?;
    for part in [
        format!("записи №7 (GameKey {})", "04".repeat(32)),
        "Цена сейчас: 1 GRAM.".to_owned(),
        "Новая цена: 2,5 $; без курса сети — 1 GRAM.".to_owned(),
        format!("начнёт действовать через {hours} ч после транзакции; до этого действует прежняя"),
        format!("заменит эту и начнёт отсчёт {hours} ч заново"),
        format!(
            "Подписывает издатель записи: {}.",
            crate::core::address_shown(&id(1), true)
        ),
        "Отправить 0,05 GRAM записи".to_owned(),
        "лишнее вернётся".to_owned(),
    ] {
        assert!(text.contains(&part), "{part}\n{text}");
    }
    let mut pending = read.clone();
    pending.record.pending_price = Some(dodged_ton::read::PendingPrice {
        price: BigUint::from(2 * GRAM),
        price_usd: BigUint::ZERO,
        usd_rate: crate::ton_reads::family().usd_rate.address.clone(),
        activation_at: 1000 + 3600 + 300,
    });
    let text = facts(&pending, &price("0"))?;
    for part in [
        "Цена сейчас: 1 GRAM.".to_owned(),
        "Новая цена: бесплатно.".to_owned(),
        format!("Ожидающая цена 2 GRAM (через 1 ч 05 мин) не начнёт действовать, если транзакция пройдёт раньше: это сообщение заменяет её, и отсчёт {hours} ч начинается заново."),
        "Бесплатно: лицензия не продаётся".to_owned(),
    ] {
        assert!(text.contains(&part), "{part}\n{text}");
    }
    // The price in force asked for again only takes the pending one away.
    let mut usd_pending = usd_read_at_1000();
    usd_pending.record.pending_price = Some(dodged_ton::read::PendingPrice {
        price: BigUint::from(2 * GRAM),
        price_usd: BigUint::from(5_000_000u32),
        usd_rate: crate::ton_reads::family().usd_rate.address.clone(),
        activation_at: 1000 + 3600 + 300,
    });
    let text = facts(&usd_pending, &price("2,5"))?;
    assert!(text.contains("Цена остаётся 2,5 $; без курса сети — 1 GRAM: ожидающая цена 5 $; без курса сети — 2 GRAM (через 1 ч 05 мин) отменяется, если транзакция пройдёт раньше её срока."), "{text}");
    assert!(
        !text.contains("Новая цена") && !text.contains("начнёт действовать"),
        "{text}"
    );
    // What that leaves — a pending price equal to the price in force — is
    // not a change: it is not shown, and nothing waits.
    let mut cancelled = usd_read_at_1000();
    cancelled.record.pending_price = Some(dodged_ton::read::PendingPrice {
        price: BigUint::from(GRAM),
        price_usd: BigUint::from(2_500_000u32),
        usd_rate: crate::ton_reads::family().usd_rate.address.clone(),
        activation_at: 1000 + 3600,
    });
    assert!(status(game, &cancelled, &BigUint::ZERO)
        .pending_price
        .is_none());
    let nothing = plan(game, &cancelled, &price("2,5"), rate).err().unwrap();
    assert!(nothing.to_string().contains("менять нечего"), "{nothing}");
    assert!(!facts(&cancelled, &price("5"))?.contains("жидающая"));
    let guardian = format!(
        "Подписывает запасной кошелёк записи: {}.",
        crate::core::address_shown(&id(2), true)
    );
    let text = facts(&read, &Change::Listed { listed: false })?;
    assert!(text.contains("Продажа: сейчас запись в продаже, станет снята с продажи."));
    assert!(text.contains("Действует сразу") && text.contains("Купленные лицензии остаются"));
    assert!(text.contains(&guardian));
    let key = Change::InvoiceKey {
        key: "ab".repeat(32),
    };
    let text = facts(&read, &key)?;
    assert!(text.contains(&format!(
        "Квитанции: сейчас выключены, станет ключ {}.",
        "ab".repeat(32)
    )));
    assert!(text.contains("Действует сразу") && text.contains(&guardian));
    // What the block shows: the price in force and the price that waits.
    let shown = status(game, &pending, &BigUint::from(RATE));
    assert_eq!((shown.price, shown.price_usd), (GRAM.to_string(), None));
    assert_eq!(
        shown.pending_price,
        Some(PendingView {
            price: (2 * GRAM).to_string(),
            price_usd: None,
            starts_at: 1000 + 3600 + 300,
        })
    );
    assert!(
        !shown.refresh,
        "a price in GRAM only has nothing to refresh"
    );
    assert_eq!(shown.price_delay, hours * 3600);
    assert_eq!(
        (shown.game_id, shown.listed, shown.frozen),
        (7, true, false)
    );
    assert_eq!(shown.invoice_key, None);
    pending.at = 1000 + 3600 + 300;
    let shown = status(game, &pending, &BigUint::ZERO);
    assert_eq!(
        (shown.price, shown.pending_price),
        ((2 * GRAM).to_string(), None)
    );
    Ok(())
}

/// A price in dollars is shown in dollars; its fallback in GRAM out of the
/// corridor ×2 of `usdToGram` at `lastRate`, or above the ceiling of a
/// payment (GRAM dearer by more than 10 %), asks for a refresh — of the last
/// price, the pending one when it waits.
#[test]
fn a_fallback_price_out_of_the_corridor_asks_for_a_refresh() {
    let game = GameKey([4; 32]);
    let read = usd_read_at_1000();
    let refresh = |read: &Read, rate: u64| status(game, read, &BigUint::from(rate)).refresh;
    let shown = status(game, &read, &BigUint::from(RATE));
    assert_eq!(
        (shown.price, shown.price_usd, shown.refresh),
        (GRAM.to_string(), Some("2500000".to_owned()), false)
    );
    // 2,5 $ at twice the rate is 2 GRAM: still inside; above it — out.
    assert!(!refresh(&read, 2 * RATE));
    assert!(refresh(&read, 2 * RATE + 1_000));
    // GRAM dearer: 1 GRAM is within ⌈est × 1,1⌉ down to est = 0,909090909
    // GRAM (rate 363 636 364); a nanogram lower the fallback is above the
    // ceiling and a payment without a rate of the network is refused.
    assert!(!refresh(&read, RATE * 10 / 11 + 1));
    assert!(refresh(&read, RATE * 10 / 11));
    assert!(refresh(&read, RATE / 2 - 1_000));
    assert!(!refresh(&read, 0), "no rate, no hint");
    assert!(!refresh(&read_at_1000(), 10 * RATE), "a price in GRAM only");
    // A pending price at the rate of today: nothing to refresh.
    let mut pending = read.clone();
    pending.record.pending_price = Some(dodged_ton::read::PendingPrice {
        price: BigUint::from(3 * GRAM),
        price_usd: BigUint::from(2_500_000u32),
        usd_rate: crate::ton_reads::family().usd_rate.address.clone(),
        activation_at: 1000 + 3600,
    });
    assert!(!refresh(&pending, 3 * RATE));
    assert!(refresh(&read, 3 * RATE));
}

// ---- a curator's list ----

const FIXTURE_MANIFEST: &[u8] = include_bytes!("../catalog/testnet/manifest.json");
const FIXTURE_LIST: &[u8] = include_bytes!("../catalog/testnet/list.json");

/// A proven read of a record: №`game_id`, free, without invoices.
fn read_of(game_id: u64, current: Option<(Hash, u32)>) -> Read {
    let mut record = releases::tests::record([0; 32], 0, 0);
    record.current = current.map(|(manifest, release_id)| Release {
        manifest_hash: BigUint::from_bytes_be(&manifest),
        release_id,
        activation_at: 0,
    });
    Read {
        game_id,
        record,
        at: 1000,
    }
}

/// `list::press` with what it builds of in a row.
fn pressed(
    root: &Path,
    id: &str,
    read: &Read,
    store: &Path,
    favorites: &std::collections::BTreeSet<String>,
    marks: &std::collections::BTreeSet<String>,
    page_title: impl Fn(GameKey) -> Option<String>,
) -> Result<Draft> {
    let press = list::Press {
        read,
        store,
        cover_stores: &[],
        favorites,
        launched: favorites,
        marks,
    };
    list::press(root, id, &press, |game| {
        (page_title(game).unwrap_or_default(), None)
    })
}

fn ids_of(ids: &[&str]) -> std::collections::BTreeSet<String> {
    ids.iter().map(|id| id.to_string()).collect()
}

/// The list of record `curator` as a seeder holds it: its root and
/// `list.json` in `store`. Returns the root.
fn seeded(
    store: &Path,
    curator: GameKey,
    version: u64,
    list: &dodged_package::CuratorList,
) -> Hash {
    use dodged_net::package::{author_list, stage_list, ListPage};
    let page = ListPage {
        title: "Куратор",
        summary: "",
    };
    let key = curator.to_hex();
    let (manifest, bytes) = author_list(&key, &version.to_string(), page, list, &[]).unwrap();
    let store = dodged_net::PackStore::open(store).unwrap();
    let (hash, _) = stage_list(&store, &manifest, &bytes, &[]).unwrap();
    *hash.as_bytes()
}

/// The testnet fixture is somebody else's published list: it holds a `note`
/// and a label `broken` this launcher never writes, and a verdict on a
/// launcher version. The launcher reads it without an error, and a press
/// over it writes no note and keeps every label that is not a mark of a game
/// as it is and in its order — the verdicts are the page «Лаунчер»'s.
#[test]
fn a_press_over_a_foreign_list_keeps_its_other_labels_and_writes_no_note() -> Result<()> {
    use dodged_package::{Label, Manifest, Review, LABELS};
    let fixture = Manifest::decode(FIXTURE_MANIFEST)?;
    let published = fixture.decode_list(FIXTURE_LIST)?;
    assert!(published.picks[0].note.is_some(), "the fixture has a note");
    assert_eq!(published.labels[0].val, "broken");
    assert_eq!(published.labels[1].review(), Some(Review::Approve));

    let kept = GameKey(published.picks[1].game);
    let (new, marked) = (GameKey([0xab; 32]), GameKey([0xcd; 32]));
    let titles = |game: GameKey| match game == kept {
        true => ("DODGED Test B".to_owned(), None),
        false => (String::new(), None),
    };
    let next = list::compose(Some(&published), &[kept, new], &[marked], titles);
    assert_eq!(next.labels[..2], published.labels[..], "kept as they are");
    assert_eq!(
        (next.labels[2].target, next.labels[2].val.as_str()),
        (marked.0, LABELS[0])
    );
    assert_eq!(next.labels.len(), 3);
    assert!(next
        .picks
        .iter()
        .all(|p| p.note.is_none() && p.cover.is_none()));
    let titles: Vec<_> = next.picks.iter().map(|p| p.title.as_str()).collect();
    assert_eq!(titles, ["DODGED Test B", ""]);

    // The mark of a game is the launcher's own: a press takes back the one
    // the user took back. A mark of one release and a verdict stay.
    let label = |target: u8, rel: Option<Hash>, val: &str| Label {
        target: [target; 32],
        rel,
        release: rel.map(|_| 5),
        val: val.to_owned(),
        built: None,
        at: Vec::new(),
    };
    let mut theirs = published.clone();
    theirs.labels = vec![
        label(1, None, LABELS[0]),
        label(2, Some([9; 32]), LABELS[0]),
        label(3, Some([9; 32]), "approve"),
        label(4, Some([8; 32]), "object"),
    ];
    let next = list::compose(Some(&theirs), &[], &[], |_| (String::new(), None));
    assert_eq!(next.labels[..], theirs.labels[1..]);
    assert!(next.picks.is_empty());
    // Without a published list: the favorites and the marks alone.
    let first = list::compose(None, &[new], &[marked], |_| (String::new(), None));
    assert_eq!((first.picks.len(), first.labels.len()), (1, 1));
    Ok(())
}

/// The one text a curator writes is the name of the collection: not empty,
/// within 32 characters and through the text filter. A card takes the title
/// of the game's page only while the showcase would show it; otherwise it
/// has none, and the format reads such a card back.
#[test]
fn the_name_passes_the_text_filter_and_a_card_takes_only_a_shown_title() -> Result<()> {
    let long = "я".repeat(33);
    for (typed, reason) in [
        ("  ", "Назовите подборку"),
        (long.as_str(), "не длиннее 32 знаков"),
        ("Лучшее на t.me/promo", "похоже на ссылку"),
        ("заходи example точка com", "похоже на ссылку"),
        ("Пишите @vasya_dev", "похоже на ссылку"),
        ("казино", "похоже на ссылку"),
    ] {
        let text = format!("{:#}", list::name(typed).unwrap_err());
        assert!(text.contains(reason), "{typed}: {text}");
    }
    assert_eq!(list::name("  Мой выбор ")?, "Мой выбор");
    assert_eq!(list::name(&"я".repeat(32))?.chars().count(), 32);
    list::name("DODGED · стенд подборки")?;

    // Only records of TON go into a list: a mock-up favorite is a word.
    let (hex, not_hex) = ("ab".repeat(32), "zz".repeat(32));
    let favorites = ids_of(&["deadline", hex.as_str(), not_hex.as_str()]);
    assert_eq!(list::records(&favorites), [GameKey([0xab; 32])]);
    // A card without a title is a list any client reads.
    let untitled = list::compose(None, &[GameKey([0xab; 32])], &[], |_| (String::new(), None));
    let root = seeded(
        &tempfile::tempdir()?.path().join("store"),
        GameKey([3; 32]),
        1,
        &untitled,
    );
    assert_ne!(root, [0; 32]);
    Ok(())
}

/// The path of a collection: one draft with the name, a curator record and
/// nothing else; a press builds the list of the favorites and the marks for
/// the next release of the record, it is staged into the role's store (the
/// root and `list.json`) and published by the wizard's rule — the launcher's
/// wallet signs only as the publisher, after the window that says what comes
/// and what goes. The next press goes over the published list and keeps the
/// verdict on a launcher version that list holds.
#[test]
fn a_collection_is_built_staged_and_published_by_its_publisher() -> Result<()> {
    use dodged_package::{Label, Manifest};
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("publish");
    let store = dir.path().join("store");
    let curator = GameKey([3; 32]);
    let (game, other, marked) = ("ab".repeat(32), "ef".repeat(32), "cd".repeat(32));
    let favorites = ids_of(&[game.as_str(), "deadline"]);
    let marks = ids_of(&[marked.as_str()]);
    let titled = |_: GameKey| Some("Игра".to_owned());

    // The page before anything is kept: nothing is written by looking.
    let empty = list::status(&root, &favorites, &favorites, &marks, -3, false);
    assert_eq!((empty.picks, empty.skipped_unlaunched, empty.marks, &empty.link), (1, 0, 1, &None));
    assert!(empty.name.is_empty() && !empty.registering && !root.exists());

    let (id, new) = list::own(&root, "Куратор")?;
    assert_eq!(id, list::LIST_ID);
    assert!(new.game_key.is_none() && new.folder.as_os_str().is_empty());
    assert_eq!(list::own(&root, "Куратор")?.0, id, "one collection");
    // Nothing is built or staged before the record.
    let free = read_of(3, None);
    assert!(pressed(&root, &id, &free, &store, &favorites, &marks, titled).is_err());
    assert!(stage(&root, &id, &store, None).is_err());

    // A curator record has price 0 and no invoice key (protocol §6): no other
    // is registered for a collection, and a collection is bound to no other.
    let keys = KeysForm {
        publisher: self::id(1).to_hex(),
        guardian: self::id(2).to_hex(),
        payout: self::id(3).to_hex(),
        price_usd: "0".into(),
        invoice_key: String::new(),
    };
    for terms in [
        KeysForm {
            price_usd: "1".into(),
            ..keys.clone()
        },
        KeysForm {
            invoice_key: "ab".repeat(32),
            ..keys
        },
    ] {
        let refused = register(&root, &id, &terms, Sign::Link).unwrap_err();
        let text = format!("{refused:#}");
        assert!(text.contains("с ценой 0 и без ключа квитанций"), "{text}");
    }
    let mut paid = read_of(3, None);
    paid.record.price = BigUint::from(GRAM);
    let text = format!("{:#}", list::bind(&root, &id, curator, &paid).unwrap_err());
    assert!(
        text.contains("запись №3") && text.contains("есть цена"),
        "{text}"
    );
    let mut invoices = read_of(3, None);
    invoices.record.invoice_key = BigUint::from(1u8);
    assert!(list::bind(&root, &id, curator, &invoices).is_err());
    assert!(load(&root, &id)?.game_key.is_none());
    list::bind(&root, &id, curator, &free)?;
    let rebound = list::bind(&root, &id, GameKey([5; 32]), &free).unwrap_err();
    assert!(rebound
        .to_string()
        .contains("уже связана с записью 03030303…"));
    let shown = list::status(&root, &favorites, &favorites, &marks, -3, false);
    assert_eq!(shown.name, "Куратор");
    assert_eq!(
        shown.link,
        Some(format!("dodged://-3/{}", curator.to_hex()))
    );

    // The first press: release 1 of the record.
    let sealed = pressed(&root, &id, &free, &store, &favorites, &marks, titled)?;
    let manifest = sealed.manifest.clone().unwrap();
    // A list takes effect at once: it is not published before it is seeded.
    crate::core::TEST_ANSWER.set(Some(Box::new(|_| panic!("no window"))));
    let publisher = self::id(1);
    let unseeded = release_draft(
        &sealed,
        3,
        &free.record,
        Some(&publisher),
        Sign::Link,
        |_, _| panic!("not journalled"),
    );
    assert!(unseeded.unwrap_err().to_string().contains("раздавать"));
    let staged = stage(&root, &id, &store, None)?;
    assert_eq!(hex::encode(staged), manifest);
    let published = read_of(3, Some((staged, 1)));
    // Published, the collection may take a place on the Board; before, not.
    on_board(curator, &published, &store)?;
    assert!(on_board(curator, &free, &store).is_err());
    let shown = list::published(curator, &published, &store)?.unwrap();
    let (name, first) = (shown.name, shown.list);
    assert_eq!(name, "Куратор");
    assert_eq!(first.picks.len(), 1, "the mock-up favorite is not a pick");
    let pick = &first.picks[0];
    assert_eq!(hex::encode(pick.game), game);
    assert_eq!((pick.title.as_str(), &pick.note), ("Игра", &None));
    assert_eq!(first.labels.len(), 1);
    assert_eq!(hex::encode(first.labels[0].target), marked);
    let bytes = dodged_net::sealed_object_bytes(&store, &staged, 1 << 20).unwrap();
    assert_eq!(Manifest::decode(&bytes)?.version, "1");
    let mut draft = load(&root, &id)?;
    draft.staged = Some(manifest.clone());
    save(&root, &id, &draft)?;

    // Signing: the wallet only as the publisher of the record; a link to
    // anyone, journalled first; neither opens a native window.
    crate::core::TEST_ANSWER.set(Some(Box::new(|_| panic!("no window"))));
    for wallet in [None, Some(self::id(9)), Some(self::id(2))] {
        let refused = release_draft(
            &draft,
            3,
            &free.record,
            wallet.as_ref(),
            Sign::Wallet,
            |_, _| panic!("not journalled"),
        );
        let text = refused.unwrap_err().to_string();
        assert!(text.contains("Издатель записи — не кошелёк"), "{text}");
    }
    let mut journalled = None;
    let link = release_draft(&draft, 3, &free.record, None, Sign::Link, |game, hash| {
        journalled = Some((game, hash));
        Ok(())
    })?;
    assert!(link.link.unwrap().starts_with("ton://transfer/"));
    assert_eq!(journalled, Some((curator, staged)));
    // Directly to the signature without a native window; this test has no wallet.
    let unsigned = release_draft(
        &draft,
        3,
        &free.record,
        Some(&publisher),
        Sign::Wallet,
        |_, _| Ok(()),
    );
    assert!(unsigned.unwrap_err().to_string().contains("Кошелёк"));

    // What a round keeps of the record: published by another device, the
    // collection does not publish itself; by the launcher's wallet, it does.
    let device = self::id(9);
    let (own, old) = note_shown(&root, &id, curator, &published, Some(&device), &store)?;
    assert!(!own && old.is_some());
    assert!(!list::auto(&root));
    let kept = load(&root, &id)?.list.unwrap().shown.unwrap();
    assert!(!kept.own);
    assert_eq!(kept.games, list::Games::of(&first));
    let (own, _) = note_shown(&root, &id, curator, &published, Some(&publisher), &store)?;
    assert!(own && list::auto(&root));

    // A press that changes nothing builds nothing.
    let same = pressed(&root, &id, &published, &store, &favorites, &marks, titled);
    assert_eq!(same.unwrap_err().to_string(), list::SAME);
    assert_eq!(load(&root, &id)?.manifest, Some(manifest.clone()));

    // The page «Лаунчер» put a verdict into the list (release 2). The next
    // press — another favorite, the mark taken back, a new name — publishes
    // release 3 over it and keeps the verdict as it is.
    let approve = Label {
        target: [4; 32],
        rel: Some([9; 32]),
        release: Some(33),
        val: "approve".to_owned(),
        built: None,
        at: Vec::new(),
    };
    let mut with_verdict = first.clone();
    with_verdict.labels.insert(0, approve.clone());
    let reviewed = read_of(3, Some((seeded(&store, curator, 2, &with_verdict), 2)));
    list::own(&root, "Новое имя")?;
    let favorites = ids_of(&[other.as_str()]);
    let next = pressed(
        &root,
        &id,
        &reviewed,
        &store,
        &favorites,
        &ids_of(&[]),
        |_| None,
    )?;
    assert!(next.staged.is_none(), "a new root is seeded again");
    let third = stage(&root, &id, &store, None)?;
    let shown = list::published(curator, &read_of(3, Some((third, 3))), &store)?.unwrap();
    let (name, list) = (shown.name, shown.list);
    assert_eq!(name, "Новое имя");
    assert_eq!(list.labels, [approve]);
    assert_eq!(list.picks.len(), 1);
    assert_eq!(
        (
            hex::encode(list.picks[0].game),
            list.picks[0].title.as_str()
        ),
        (other, "")
    );
    let bytes = dodged_net::sealed_object_bytes(&store, &third, 1 << 20).unwrap();
    assert_eq!(Manifest::decode(&bytes)?.version, "3");

    // A published list that is not in the role's store is not replaced: the
    // press would wipe labels it cannot see.
    let nowhere = dir.path().join("none");
    let blind = pressed(&root, &id, &reviewed, &nowhere, &favorites, &marks, titled);
    let text = format!("{:#}", blind.unwrap_err());
    assert!(
        text.contains("записи №3 (релиз 2) не найден на этом компьютере"),
        "{text}"
    );
    assert_eq!(load(&root, &id)?.manifest, Some(hex::encode(third)));
    // A record that sells is not a curator's.
    let mut paid = reviewed.clone();
    paid.record.price = BigUint::from(GRAM);
    assert!(pressed(&root, &id, &paid, &store, &favorites, &marks, titled).is_err());

    // A draft of the editor of 11.11 (a form in place of the name), kept
    // under an id of its own, is read: it moves to `LIST_ID` once with its
    // files, its record stays, the name is typed again.
    let old = dir.path().join("old");
    let kept = json!({"folder": "", "gameKey": curator.to_hex(),
        "list": {"form": {"title": "Старое", "picks": []}, "notes": [], "version": 1}});
    std::fs::create_dir_all(old.join("0123456789abcdef"))?;
    std::fs::write(
        old.join("0123456789abcdef/draft.json"),
        serde_json::to_vec(&kept)?,
    )?;
    std::fs::write(old.join("0123456789abcdef/list.json"), b"built")?;
    let (id, draft) = list::own(&old, "Имя")?;
    assert_eq!(
        (id.as_str(), draft.game_key),
        (list::LIST_ID, Some(curator))
    );
    assert!(!old.join("0123456789abcdef").exists());
    assert_eq!(
        std::fs::read(old.join(list::LIST_ID).join("list.json"))?,
        b"built"
    );
    assert_eq!(
        list::kept(&old).map(|(id, _)| id).as_deref(),
        Some(list::LIST_ID)
    );
    Ok(())
}

/// The kept list draft is changed only through `draft::update`: reading it
/// for a press or a vote writes nothing, so a `shown` or `sealed` written
/// meanwhile by the background is not rolled back.
#[test]
fn reading_the_kept_list_draft_writes_nothing() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (id, _) = list::own_kept(root)?;
    let file = root.join(&id).join("draft.json");
    let written = b"{ \"folder\": \"\", \"list\": { \"name\": \"kept as written\" } }".to_vec();
    std::fs::write(&file, &written)?;
    let (again, draft) = list::own_kept(root)?;
    assert_eq!(again, id);
    assert_eq!(draft.list.unwrap().name, "kept as written");
    assert_eq!(std::fs::read(&file)?, written);
    Ok(())
}

/// Policy §6: a favorite or a mark publishes itself only once the list is
/// in TON and its publisher is the launcher's wallet; before the first list
/// and with a publisher on another device the changes wait on this computer
/// for the button. The page sees how far the computer is from TON: the
/// games that come or go, «идёт публикация» while the queue runs. A press
/// keeps what the last read found.
#[test]
fn a_collection_publishes_itself_only_in_ton_and_signed_here() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (root, store) = (dir.path().join("publish"), dir.path().join("store"));
    let curator = GameKey([3; 32]);
    let (game, other, marked) = ("ab".repeat(32), "ef".repeat(32), "cd".repeat(32));
    let favorites = ids_of(&[game.as_str(), "deadline"]);
    let marks = ids_of(&[marked.as_str()]);
    type Ids = std::collections::BTreeSet<String>;
    let status = |favorites: &Ids, marks: &Ids, running| {
        list::status(&root, favorites, favorites, marks, -3, running)
    };

    // Never published: everything waits, nothing publishes itself.
    let (id, _) = list::own(&root, "Куратор")?;
    list::bind(&root, &id, curator, &read_of(3, None))?;
    let never = status(&favorites, &marks, false);
    assert_eq!(
        (never.publication, never.changes, never.auto),
        (list::Publication::Unpublished, 2, false)
    );
    assert!(!list::auto(&root));
    list::remember(&root, &id, None)?;
    assert!(!list::auto(&root));

    // In TON, signed on another device: the button and its link.
    let published = list::compose(None, &[GameKey([0xab; 32])], &[GameKey([0xcd; 32])], |_| {
        (String::new(), None)
    });
    let games = list::Games::of(&published);
    assert_eq!(games, list::Games::local(&favorites, &favorites, &marks));
    let elsewhere = list::Shown {
        games: games.clone(),
        own: false,
    };
    list::remember(&root, &id, Some(elsewhere))?;
    let linked = status(&favorites, &marks, false);
    assert_eq!(
        (linked.publication, linked.changes, linked.auto),
        (list::Publication::Published, 0, false)
    );
    assert!(!list::auto(&root));

    // Signed here: it publishes itself, and the page counts what waits.
    list::remember(&root, &id, Some(list::Shown { games, own: true }))?;
    assert!(list::auto(&root));
    let more = ids_of(&[game.as_str(), other.as_str()]);
    let waiting = status(&more, &ids_of(&[]), false);
    assert_eq!(
        (waiting.publication, waiting.changes, waiting.auto),
        (list::Publication::Unpublished, 2, true)
    );
    let running = status(&more, &ids_of(&[]), true);
    assert_eq!(running.publication, list::Publication::Publishing);

    // A press keeps what the last read found, and so does a vote's seal.
    let read = read_of(3, Some((seeded(&store, curator, 1, &published), 1)));
    pressed(&root, &id, &read, &store, &more, &marks, |_| None)?;
    assert!(list::auto(&root));
    assert_eq!(
        status(&favorites, &marks, false).publication,
        list::Publication::Published
    );
    Ok(())
}

/// The limit of a kind on this computer is 4096 games: a list of 4096
/// picks with the longest titles and 4096 marks is within the format, and
/// the native window names the first 12 games of each kind and the count of
/// the rest — not the whole list. The marks a press takes back leave the
/// verdicts on launcher versions as they are.
#[test]
fn a_list_of_4096_games_fits_the_format_and_its_window_stays_short() -> Result<()> {
    use dodged_package::Label;
    let dir = tempfile::tempdir()?;
    let (root, store) = (dir.path().join("publish"), dir.path().join("store"));
    let curator = GameKey([3; 32]);
    let keys: Vec<String> = (0..4096u32).map(|n| format!("{n:064x}")).collect();
    let all: std::collections::BTreeSet<String> = keys.iter().cloned().collect();
    let (id, _) = list::own(&root, "Куратор")?;
    list::bind(&root, &id, curator, &read_of(3, None))?;
    // A title of 128 bytes, the most a page has.
    let title = |_: GameKey| Some("я".repeat(64));
    let built = pressed(&root, &id, &read_of(3, None), &store, &all, &all, title)?;
    assert!(built.list.unwrap().sealed.is_some());
    let staged = stage(&root, &id, &store, None)?;
    let shown = list::published(curator, &read_of(3, Some((staged, 1))), &store)?.unwrap();
    assert_eq!(
        (shown.list.picks.len(), shown.list.labels.len()),
        (4096, 4096)
    );
    let bytes = shown.list.encode()?;
    assert!(bytes.len() < 2 << 20, "{} bytes", bytes.len());
    assert!((bytes.len() as u64) < dodged_package::MAX_CONTENT_BYTES);

    // A verdict stays when the old marks leave this computer.
    let approve = Label {
        target: [4; 32],
        rel: Some([9; 32]),
        release: Some(33),
        val: "approve".to_owned(),
        built: None,
        at: Vec::new(),
    };
    let mut reviewed = shown.list.clone();
    reviewed.labels.insert(0, approve.clone());
    let read = read_of(3, Some((seeded(&store, curator, 2, &reviewed), 2)));
    let fewer: std::collections::BTreeSet<String> = keys[..10].iter().cloned().collect();
    pressed(&root, &id, &read, &store, &fewer, &fewer, |_| None)?;
    let staged = stage(&root, &id, &store, None)?;
    let next = list::published(curator, &read_of(3, Some((staged, 3))), &store)?.unwrap();
    assert_eq!(next.list.labels[0], approve);
    assert_eq!((next.list.picks.len(), next.list.labels.len()), (10, 11));
    Ok(())
}

// ---- local repack and the testnet gate (`#[ignore]`) ----

/// The local repack of a ready game into a wizard draft of the user's
/// `publish/` (no record, no transaction): `DODGED_P2_FOLDER`; the
/// title and the EXE come from its `dodged.json`, the declaration is its
/// `original-assets.json`. The folder is only read. Prints the facts of §4 and the root for a
/// placeholder GameKey 00…00 (`manifest-gamekey-00.json` of the draft):
/// after `Register` the wizard writes the root again with the real key,
/// the content and the packs stay.
/// `cargo test -p dodged repack_a_ready_game -- --ignored --nocapture`
#[test]
#[ignore = "reads a game folder named by DODGED_P2_FOLDER"]
fn repack_a_ready_game_into_a_draft() -> Result<()> {
    let folder = std::env::var_os("DODGED_P2_FOLDER")
        .map(PathBuf::from)
        .context("DODGED_P2_FOLDER")?;
    let root = drafts_root()?;
    let (id, draft) = open_folder(&root, &folder)?;
    ensure!(
        draft.game_key.is_none(),
        "the draft is bound to a record already"
    );
    let base: Value = match found(&draft.folder, EXTRA) {
        Some(path) => serde_json::from_slice(&std::fs::read(path)?)?,
        None => json!({}),
    };
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let page = PageForm {
        title: text(&base["page"]["title"]),
        entrypoint: text(&base["payload"]["entrypoint"]),
        summary: text(&base["page"]["summary"]),
        genres: Vec::new(),
        require_seeding: false,
        requirements: None,
    };
    let started = std::time::Instant::now();
    let draft = pack(
        &root,
        &id,
        page,
        1,
        None,
        &[dodged_net::managed_pack_root()?],
    )?;
    let packed = draft.packed.clone().unwrap();
    let dir = draft_dir(&root, &id)?;
    let content = std::fs::read(dir.join("content.json"))?;
    let (bytes, package) = dodged_net::package::manifest_bytes(
        packed.template.clone(),
        &GameKey([0; 32]).to_hex(),
        &content,
        None,
    )?;
    dodged_package::replace_file(&dir.join("manifest-gamekey-00.json"), &bytes)?;
    let largest = package.objects().iter().map(|o| o.size).max().unwrap_or(0);
    let assets = declaration(&draft)?;
    let outputs = assets
        .as_deref()
        .map(|d| package.decode_original_assets(d))
        .transpose()?;
    let facts = json!({
        "draft": dir, "seconds": started.elapsed().as_secs(),
        "files": packed.files, "packs": packed.packs, "bytes": packed.bytes,
        "objects": packed.objects, "longestPath": packed.longest_path,
        "content": {"blake3": hex::encode(packed.content.blake3), "size": packed.content.size},
        "manifestForGameKey00": {"blake3": blake3::hash(&bytes).to_hex().as_str(), "size": bytes.len()},
        "largestObject": largest,
        "declaration": assets.as_ref().map(|d| json!({"blake3": blake3::hash(d).to_hex().as_str(), "size": d.len()})),
        "outputs": outputs.as_ref().map(|o| o.outputs.len()),
        "longestOutputPath": outputs.as_ref().and_then(|o| o.outputs.iter().map(|f| f.path.len()).max()),
        "permissions": package.manifest.permissions,
        "requires": package.manifest.requires,
        "limits": {"rootBytes": dodged_package::MAX_MANIFEST_BYTES, "contentBytes": dodged_package::MAX_CONTENT_BYTES,
                   "files": dodged_package::MAX_FILES, "pathBytes": dodged_package::MAX_PATH_BYTES, "objectBytes": dodged_package::MAX_OBJECT_BYTES},
    });
    println!("P2_REPACK {}", serde_json::to_string_pretty(&facts)?);
    Ok(())
}

/// The deployer of the family: the fixture record's guardian.
const DEPLOYER: &str = "kQCnN83Tg5-r-2oxrQlUR7bnmNy8rekwQGOTS2WA2MGkJUlY";

/// The game of the P2 gate: our own fixture EXE (`byoa_fixture`, built
/// by `cargo build -p dodged-roles --example byoa_fixture`), copied
/// once into `%TEMP%\dodged-p2-fixture\game`; its drafts are there
/// too, so a second run goes on from the first one.
fn p2_fixture() -> Result<(PathBuf, PathBuf)> {
    let base = std::env::temp_dir().join("dodged-p2-fixture");
    let game = base.join("game");
    let exe = game.join("Fixture.exe");
    if !exe.is_file() {
        let built =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/debug/examples/byoa_fixture.exe");
        std::fs::create_dir_all(&game)?;
        std::fs::copy(&built, &exe)
            .context("first run cargo build -p dodged-roles --example byoa_fixture")?;
        std::fs::write(
            game.join("readme.txt"),
            "DODGED P2: our own test fixture EXE, published by the wizard. Never a game.\n",
        )?;
    }
    Ok((game, base.join("publish")))
}

/// What `Register` sends on this network at the proven prices: what the new
/// record keeps, its budget and the rent ahead of StoreRoot — the stands take
/// it like the launcher (`fees::register_value`).
fn stand_register() -> Result<u128> {
    let family = crate::ton_reads::family();
    let prices = crate::ton_reads::prices()?;
    let due = crate::ton_reads::rent_due(&family.store_root, &prices)?;
    Ok(u128::try_from(&dodged_ton::fees::register_value(family, &prices, &due))?)
}

/// The P2 gate on testnet through the wizard's code: a new fixture
/// record (`Register`, the deposit of the family) and `Publish` of the fixture
/// release, journalled first; then the record read with proofs names
/// the published `manifestHash`. The wallet is a throwaway DPAPI wallet
/// in `%TEMP%\dodged-e2e-wallet-p2` (publisher and payout), the
/// guardian is the family deployer. A second run reuses the record.
/// The result is written to `p2-record.json` next to the drafts.
/// `cargo test -p dodged testnet_p2_publishes -- --ignored --nocapture`
#[test]
#[ignore = "real testnet: spends test GRAM (the register deposit and fees)"]
fn testnet_p2_publishes_the_fixture_through_the_wizard() -> Result<()> {
    let (game, root) = p2_fixture()?;
    let wallet_dir = std::env::temp_dir().join("dodged-e2e-wallet-p2");
    // `Register` (what the record keeps, its budget, the rent ahead of
    // StoreRoot) and `Publish`.
    let address = crate::core::e2e_wallet_in(&wallet_dir, stand_register()? + 70_000_000)?;
    // The stand answers the native windows: it prints them and confirms.
    crate::core::TEST_ANSWER.set(Some(Box::new(|question| {
        println!("native window:\n{question}\n");
        Some(Default::default())
    })));
    let page = PageForm {
        title: "DODGED · fixture P2".into(),
        entrypoint: "Fixture.exe".into(),
        summary: "Собственный fixture-EXE тестов.\nОпубликован мастером публикации P2.".into(),
        genres: Vec::new(),
        require_seeding: false,
        requirements: None,
    };
    let (id, _) = open_folder(&root, &game)?;
    pack(&root, &id, page, 1, None, &[root.join("store")])?;
    let mut register_tx = None;
    if load(&root, &id)?.game_key.is_none() {
        if load(&root, &id)?.registering.is_none() {
            let keys = KeysForm {
                publisher: address.to_hex(),
                guardian: DEPLOYER.into(),
                payout: address.to_hex(),
                price_usd: "0".into(),
                invoice_key: String::new(),
            };
            let signed = register(&root, &id, &keys, Sign::Wallet)?;
            println!(
                "Register message {:?}, warnings {:?}",
                signed.sent, signed.warnings
            );
            assert!(signed.warnings.is_empty());
            register_tx = signed.sent.map(|sent| sent.hash);
        }
        wait_for("the new record is found", || {
            Ok(record(&root, &id, None).is_ok())
        })?;
    }
    let draft = load(&root, &id)?;
    let game_key = draft.game_key.unwrap();
    let manifest = draft.manifest.clone().unwrap();
    let read_record = |game| read(game).map(|read| (read.game_id, read.record));
    let (game_id, before) = read_record(game_key)?;
    println!(
        "record №{game_id} GameKey {game_key} {}",
        crate::ton_reads::tests::explorer(&TonAddress::new(
            0,
            tonlib_core::TonHash::from(game_key.0)
        ))
    );
    assert_eq!(before.keys.publisher, address);
    // Seeding: our own store here; the launcher puts it into the role's.
    let staged = stage(&root, &id, &root.join("store"), None)?;
    assert_eq!(hex::encode(staged), manifest);
    let mut book = Book::open(root.join("releases.json"));
    let current = |r: &GameMutable| {
        r.current
            .as_ref()
            .map(|c| format!("{:064x}", c.manifest_hash))
    };
    let mut publish_tx = None;
    if current(&before).as_deref() != Some(manifest.as_str()) {
        let signed = release(&root, &id, Sign::Wallet, |g, m| book.journal_publish(g, m))?;
        println!("Publish message {:?}", signed.sent);
        publish_tx = signed.sent.map(|sent| sent.hash);
    }
    book.journal_publish(game_key, staged)?;
    wait_for("current = the published manifestHash", || {
        crate::ton_reads::forget_head()?;
        Ok(current(&read_record(game_key)?.1).as_deref() == Some(manifest.as_str()))
    })?;
    let read = crate::ton_reads::release_record(game_key)?;
    let (root_hash, activation_at) = read.current().unwrap();
    assert_eq!(root_hash, staged);
    assert!(releases::foreign_release(&read, &book.published(game_key)).is_none());
    let ours = |a: &TonAddress| crate::ton_reads::tests::last_transactions(a, 4);
    let result = json!({
        "gameId": game_id, "gameKey": game_key.to_hex(),
        "gameSale": crate::ton_reads::tests::friendly(&TonAddress::new(0, tonlib_core::TonHash::from(game_key.0))),
        "link": ids::link(crate::ton_reads::family().network_id, &game_key),
        "manifestHash": manifest, "releaseId": read.record.current.as_ref().unwrap().release_id,
        "activationAt": activation_at, "provenAt": read.at,
        "publisher": address.to_hex(), "guardian": dodged_ton::parse_address(DEPLOYER)?.to_hex(),
        "sellerPayout": address.to_hex(), "price": "0", "invoiceKey": "0",
        "wallet": {"dir": wallet_dir, "address": crate::ton_reads::tests::friendly(&address)},
        "messages": {"register": register_tx, "publish": publish_tx},
        "walletTransactions": ours(&address)?,
        "content": draft.packed.as_ref().map(|p| hex::encode(p.content.blake3)),
        "fixture": hex::encode(blake3::hash(&std::fs::read(game.join("Fixture.exe"))?).as_bytes()),
    });
    let path = root.join("p2-record.json");
    std::fs::write(&path, serde_json::to_vec_pretty(&result)?)?;
    println!("P2_RECORD {}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

/// The fixture record of `contracts/.deploy/open-1-testnet.json`
/// (`publishFixture`), read with proofs: its current release is the
/// `manifestHash` the wizard published. No money.
/// `cargo test -p dodged testnet_p2_fixture_record -- --ignored --nocapture`
#[test]
#[ignore = "real testnet: reads the P2 fixture record"]
fn testnet_p2_fixture_record_names_the_published_manifest() -> Result<()> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/.deploy/open-1-testnet.json");
    let record: Value = serde_json::from_slice(&std::fs::read(path)?)?;
    let fixture = &record["publishFixture"];
    let game = GameKey::from_hex(fixture["gameKey"].as_str().context("publishFixture")?)
        .context("gameKey")?;
    let read = crate::ton_reads::release_record(game)?;
    let (current, activation_at) = read.current().context("no release")?;
    println!(
        "record №{} {}: current {} activationAt {activation_at}, proven at {}",
        read.game_id,
        ids::link(crate::ton_reads::family().network_id, &game),
        hex::encode(current),
        read.at
    );
    assert_eq!(read.game_id, fixture["gameId"].as_u64().unwrap());
    assert_eq!(
        hex::encode(current),
        fixture["manifestHash"].as_str().unwrap()
    );
    assert_eq!(
        read.record.keys.publisher.to_hex(),
        fixture["publisher"].as_str().unwrap()
    );
    assert!(!read.record.frozen);
    Ok(())
}

// ---- «Управление записью» and «Список куратора» on testnet (`#[ignore]`) ----

/// The record of the P2 stand (`p2-record.json` next to its drafts; run that
/// stand first), the drafts' root and the stand's wallet — the publisher of
/// the record and the launcher's wallet of this test process. The stand
/// answers the native windows: it prints them and confirms.
fn b19_stand() -> Result<(PathBuf, GameKey, TonAddress)> {
    let (_, root) = p2_fixture()?;
    let record = std::fs::read(root.join("p2-record.json"))
        .context("first run testnet_p2_publishes_the_fixture_through_the_wizard")?;
    let record: Value = serde_json::from_slice(&record)?;
    let game =
        GameKey::from_hex(record["gameKey"].as_str().context("gameKey")?).context("gameKey")?;
    let wallet_dir = std::env::temp_dir().join("dodged-e2e-wallet-p2");
    let address = crate::core::e2e_wallet_in(&wallet_dir, stand_register()? + 80_000_000)?;
    crate::core::TEST_ANSWER.set(Some(Box::new(|question| {
        println!("native window:\n{question}\n");
        Some(Default::default())
    })));
    Ok((root, game, address))
}

/// The record at a new head: a message sent a moment ago shows only there.
fn fresh(game: GameKey) -> Result<Read> {
    crate::ton_reads::forget_head()?;
    read(game)
}

/// The guardian of the stand's records is the deployer of the family: its
/// wallet signs a link of the launcher as a wallet on another device would
/// (`tools/testnet-fixtures/send-link.mjs`, needs `node`). The link goes as
/// the launcher made it.
fn guardian_signs(link: &str) -> Result<()> {
    let tool =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/testnet-fixtures/send-link.mjs");
    let status = std::process::Command::new("node")
        .arg(tool)
        .arg(link)
        .status()
        .context("node")?;
    ensure!(
        status.success(),
        "the guardian's wallet did not send the link"
    );
    Ok(())
}

/// «Управление записью» on testnet through the launcher's code, on the
/// record of the P2 stand:
/// - the publisher — the stand's wallet — sends `SetPrice` after the native
///   window: the proven record holds the new price as a pending one that
///   starts `TERMS_DELAY` later, and the price in force stays; a second
///   `SetPrice` of 0 replaces it, so the fixture stays free;
/// - the guardian's changes are refused to the launcher's wallet; their links
///   are signed by the guardian (`guardian_signs`): off sale and back, the
///   invoice key on and off;
/// - the payout address — the stand's wallet — names the guardian's wallet
///   with `SetPayout` after the native window; then the stand's wallet is
///   refused, and the new payout address returns the former one by a link.
/// `cargo test -p dodged testnet_b19_record -- --ignored --nocapture`
#[test]
#[ignore = "real testnet: spends test GRAM (the fees of eight service messages)"]
fn testnet_b19_record_is_changed_through_the_launcher() -> Result<()> {
    let (_, game, address) = b19_stand()?;
    let delay = crate::ton_reads::family().constants.terms_delay;
    let waiting = |r: &Read| {
        let pending = r.record.pending_price.as_ref();
        pending.filter(|p| r.at < p.activation_at).cloned()
    };
    for price in ["0.2", "0"] {
        let before = fresh(game)?;
        let wanted = micro_usd(price)?;
        let change = Change::Price {
            price_usd: price.into(),
        };
        let signed = change_record(game, &before, Some(&address), &change, Sign::Wallet)?;
        println!(
            "SetPrice {price}: message {:?}\n{}\n",
            signed.sent,
            signed.facts.join("\n")
        );
        wait_for("the pending price is proven", || {
            Ok(waiting(&fresh(game)?).is_some_and(|p| p.price_usd == wanted))
        })?;
        let after = fresh(game)?;
        let pending = waiting(&after).unwrap();
        assert!(pending.activation_at >= before.at + delay, "{pending:?}");
        assert!(pending.activation_at <= after.at + delay, "{pending:?}");
        assert_eq!(
            after.record.effective_price(after.at),
            before.record.effective_price(before.at),
            "the price in force stays through the delay"
        );
        // «Управление записью» shows a pending price that changes the price;
        // the one a cancelled change leaves equals the price in force.
        let shown = status(game, &after, &BigUint::ZERO);
        let r = &after.record;
        let changes = (&pending.price, &pending.price_usd)
            != (r.effective_price(after.at), r.effective_price_usd(after.at));
        assert_eq!(
            shown.pending_price,
            changes.then(|| PendingView {
                price: pending.price.to_string(),
                price_usd: (wanted != BigUint::ZERO).then(|| wanted.to_string()),
                starts_at: pending.activation_at,
            })
        );
        assert_eq!(shown.price_delay, delay);
    }

    // The guardian's changes: the launcher's wallet is not the guardian.
    let read = fresh(game)?;
    assert_ne!(read.record.keys.guardian, address);
    let off = Change::Listed {
        listed: !read.record.listed,
    };
    let refused = change_record(game, &read, Some(&address), &off, Sign::Wallet);
    let text = refused.unwrap_err().to_string();
    assert!(text.contains("подписывает запасной кошелёк"), "{text}");
    let guard = |change: Change, proven: &dyn Fn(&Read) -> bool| -> Result<()> {
        let read = fresh(game)?;
        let signed = change_record(game, &read, Some(&address), &change, Sign::Link)?;
        println!("{change:?}\n{}\n", signed.facts.join("\n"));
        guardian_signs(signed.link.as_deref().context("no link")?)?;
        wait_for("the guardian's change is proven", || {
            Ok(proven(&fresh(game)?))
        })
    };
    // What a run that stopped half-way left is put back first.
    if !read.record.listed {
        guard(Change::Listed { listed: true }, &|r| r.record.listed)?;
    }
    if read.record.invoice_key != BigUint::ZERO {
        guard(Change::InvoiceKey { key: String::new() }, &|r| {
            r.record.invoice_key == BigUint::ZERO
        })?;
    }
    guard(Change::Listed { listed: false }, &|r| !r.record.listed)?;
    assert!(!status(game, &fresh(game)?, &BigUint::ZERO).listed);
    guard(Change::Listed { listed: true }, &|r| r.record.listed)?;
    let key = "5a".repeat(32);
    guard(Change::InvoiceKey { key: key.clone() }, &|r| {
        format!("{:064x}", r.record.invoice_key) == key
    })?;
    assert_eq!(
        status(game, &fresh(game)?, &BigUint::ZERO).invoice_key,
        Some(key)
    );
    guard(Change::InvoiceKey { key: String::new() }, &|r| {
        r.record.invoice_key == BigUint::ZERO
    })?;
    // The payout address changes itself: the stand's wallet hands it to the
    // guardian's wallet and gets it back from there.
    let guardian = fresh(game)?.record.keys.guardian;
    let payout = |to: &TonAddress| Change::Payout {
        address: to.to_hex(),
    };
    let paid_to = |to: &TonAddress| {
        let to = to.clone();
        move |r: &Read| r.record.keys.seller_payout == to
    };
    assert!(crate::ton_reads::payout_allowed(&guardian)?);
    // What a run that stopped half-way left is put back first.
    if fresh(game)?.record.keys.seller_payout == guardian {
        guard(payout(&address), &paid_to(&address))?;
    }
    let read = fresh(game)?;
    assert_eq!(read.record.keys.seller_payout, address);
    let signed = change_record(
        game,
        &read,
        Some(&address),
        &payout(&guardian),
        Sign::Wallet,
    )?;
    println!(
        "SetPayout: message {:?}\n{}\n",
        signed.sent,
        signed.facts.join("\n")
    );
    wait_for("the new payout address is proven", || {
        Ok(fresh(game)?.record.keys.seller_payout == guardian)
    })?;
    let read = fresh(game)?;
    assert_eq!(
        status(game, &read, &BigUint::ZERO).payout,
        crate::core::address_shown(&guardian, true)
    );
    let refused = change_record(game, &read, Some(&address), &payout(&address), Sign::Wallet);
    let text = refused.unwrap_err().to_string();
    assert!(text.contains("подписывает адрес выплат"), "{text}");
    guard(payout(&address), &paid_to(&address))?;
    let last = status(game, &fresh(game)?, &BigUint::ZERO);
    assert!(last.listed && !last.frozen && last.invoice_key.is_none());
    assert_eq!(last.payout, crate::core::address_shown(&address, true));
    println!(
        "B19_RECORD {}",
        serde_json::to_string_pretty(&json!({
            "record": last,
            "walletTransactions": crate::ton_reads::tests::last_transactions(&address, 4)?,
        }))?
    );
    Ok(())
}

/// «Подборка куратора» on testnet through the launcher's code, the path of
/// the one button: the favorites — the fixture records A and B and a mock-up
/// name — and the mark «flagged» on B; a new curator record
/// (`Register`: price 0, no invoices, every key the stand's wallet, the
/// deposit of the family) and `Publish` of the list built from them by that wallet.
/// Then the record read with proofs names the root of the list, the list
/// read back holds the two records without a note and the one mark, and a
/// second press changes nothing and is refused. A second run publishes
/// nothing. The result is written to `b19-curator.json` next to the drafts.
/// `cargo test -p dodged testnet_b19_curator -- --ignored --nocapture`
#[test]
#[ignore = "real testnet: spends test GRAM (the register deposit and fees)"]
fn testnet_b19_curator_list_is_published_through_the_launcher() -> Result<()> {
    let (root, _, address) = b19_stand()?;
    let store = root.join("store");
    let key = crate::ton_reads::game_key_by_id;
    let (a, b) = (key(1)?, key(2)?);
    let favorites = ids_of(&[a.to_hex().as_str(), b.to_hex().as_str(), "deadline"]);
    let marks = ids_of(&[b.to_hex().as_str()]);
    // The showcase of the stand holds the page of A only.
    let titles = |game: GameKey| (game == a).then(|| "Тестовая игра A".to_owned());
    let name = list::name("DODGED · стенд подборки")?;
    let (id, draft) = list::own(&root, &name)?;

    let mut register_tx = None;
    if draft.game_key.is_none() {
        if draft.registering.is_none() {
            let signed = register(&root, &id, &KeysForm::default(), Sign::Wallet)?;
            assert_eq!(signed.warnings.len(), 1, "the guardian is this wallet");
            register_tx = signed.sent.map(|sent| sent.hash);
        }
        wait_for("the new curator record is found", || {
            Ok(record(&root, &id, None).is_ok())
        })?;
    }
    let curator = load(&root, &id)?.game_key.unwrap();
    let before = fresh(curator)?;
    list::curator_record(&before)?;
    let keys = &before.record.keys;
    for key in [&keys.publisher, &keys.guardian, &keys.seller_payout] {
        assert_eq!(key, &address);
    }
    let current = |r: &Read| {
        let current = r.record.current.as_ref();
        current.map(|c| format!("{:064x}", c.manifest_hash))
    };
    let unchanged = |error: &anyhow::Error| error.to_string().contains("уже такая");
    let mut publish_tx = None;
    match pressed(&root, &id, &before, &store, &favorites, &marks, titles) {
        Ok(sealed) => {
            let manifest = sealed.manifest.clone().unwrap();
            // Seeding: our own store here; the launcher puts it into the role's.
            let staged = stage(&root, &id, &store, None)?;
            assert_eq!(hex::encode(staged), manifest);
            let mut draft = load(&root, &id)?;
            draft.staged = Some(manifest.clone());
            save(&root, &id, &draft)?;
            let mut book = Book::open(root.join("releases.json"));
            let signed = release(&root, &id, Sign::Wallet, |g, m| book.journal_publish(g, m))?;
            println!("Publish message {:?}", signed.sent);
            publish_tx = signed.sent.map(|sent| sent.hash);
            wait_for("current = the root of the list", || {
                Ok(current(&fresh(curator)?).as_deref() == Some(manifest.as_str()))
            })?;
        }
        Err(error) if unchanged(&error) => println!("the list is published already"),
        Err(error) => return Err(error),
    }

    let read = fresh(curator)?;
    let manifest = load(&root, &id)?.manifest.unwrap();
    assert_eq!(current(&read).as_deref(), Some(manifest.as_str()));
    list::curator_record(&read)?;
    let shown = list::published(curator, &read, &store)?.context("no published list")?;
    let (published_name, published) = (shown.name, shown.list);
    assert_eq!(published_name, name);
    let picks: Vec<_> = published.picks.iter().collect();
    assert_eq!(picks.len(), 2);
    assert_eq!(
        (picks[0].game, picks[0].title.as_str()),
        (a.0, "Тестовая игра A")
    );
    assert_eq!((picks[1].game, picks[1].title.as_str()), (b.0, ""));
    assert!(picks.iter().all(|pick| pick.note.is_none()));
    assert_eq!(published.labels.len(), 1);
    let mark = &published.labels[0];
    assert_eq!((mark.target, mark.val.as_str()), (b.0, "unacceptable"));
    // The same press again: nothing to publish.
    let again = pressed(&root, &id, &read, &store, &favorites, &marks, titles);
    assert!(unchanged(&again.unwrap_err()));
    let result = json!({
        "gameId": read.game_id, "gameKey": curator.to_hex(),
        "link": ids::link(crate::ton_reads::family().network_id, &curator),
        "manifestHash": manifest,
        "releaseId": read.record.current.as_ref().unwrap().release_id,
        "publisher": address.to_hex(), "guardian": address.to_hex(),
        "name": published_name,
        "picks": [a.to_hex(), b.to_hex()], "unacceptable": [b.to_hex()],
        "messages": {"register": register_tx, "publish": publish_tx},
        "walletTransactions": crate::ton_reads::tests::last_transactions(&address, 4)?,
    });
    std::fs::write(
        root.join("b19-curator.json"),
        serde_json::to_vec_pretty(&result)?,
    )?;
    println!("B19_CURATOR {}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
/// «Занять место» on testnet through the code of `publish_board_place`
/// (`steps::place`: `Quote{Propose}` to the UsdRate, the ceiling of
/// `PlacePrice`): the collection of the fixture curator takes a place on
/// the Board; the place is read with proofs, its price is within the
/// ceiling and in the Treasury, and the change came back. The wallet is `%TEMP%\dodged-e2e-wallet-usd`.
/// `cargo test -p dodged testnet_board_place -- --ignored --nocapture`
#[test]
#[ignore = "real testnet: buys a place on the Board (0.1 $) through the UsdRate"]
fn testnet_board_place_through_the_rate() -> Result<()> {
    const GRAM: u128 = 1_000_000_000;
    use crate::ton_reads::tests::{explorer, gram, last_transactions};
    let dir = std::env::temp_dir().join("dodged-e2e-wallet-usd");
    // The window shows about 0.2 GRAM to send: 0.1 $ at the rate, gas,
    // `rateFees()` and the rent ahead of a full Board (what the Board does
    // not lack comes back).
    let payer = crate::core::e2e_wallet_in(&dir, GRAM * 25 / 100)?;
    // The collection of the testnet fixture curator, if `placeable` (the rule
    // of `place`) lets it take a place now: not while its place is live. Its
    // manifest and list must be in the role's store of the stand profile
    // (`managed_pack_root`: the launcher of that profile has read that
    // curator), else `on_board` refuses before the window and nothing goes.
    let fixture: serde_json::Value =
        serde_json::from_slice(include_bytes!("../catalog/testnet/manifest.json"))?;
    let game = GameKey::from_hex(
        fixture["gameKey"]
            .as_str()
            .context("testnet curator fixture names no gameKey")?,
    )
    .context("invalid testnet curator gameKey")?;
    let id = crate::ton_reads::release_record(game)?.game_id;
    let (_, price) = placeable(game)?;
    let family = crate::ton_reads::family();
    let rate = crate::ton_reads::usd_rate(crate::ton_reads::Freshness::Action)?
        .value
        .last_rate;
    println!(
        "record №{id} {}: lastRate {rate}, est {}, cap {}",
        explorer(&TonAddress::new(0, tonlib_core::TonHash::from(game.0))),
        gram(u128::try_from(&price.est)?),
        gram(u128::try_from(&price.cap)?)
    );
    // The window names the estimate and the ceiling of this price and the
    // amount sent; any other window is refused, and nothing goes.
    let shown = std::rc::Rc::new(std::cell::Cell::new(None::<u128>));
    let (est, cap, seen) = (
        crate::core::grams(&price.est),
        crate::core::grams(&price.cap),
        shown.clone(),
    );
    crate::core::TEST_ANSWER.set(Some(Box::new(move |question| {
        println!("native window:\n{question}\n");
        // The sum sent — the line `send_after_window` adds for the message.
        let line = question.lines().find(|l| l.starts_with("Отправка: "))?;
        let amount = line.strip_prefix("Отправка: ")?.split_once(" GRAM → ")?.0;
        let (whole, fraction) = amount.split_once(',').unwrap_or((amount, ""));
        let nano =
            whole.parse::<u128>().ok()? * GRAM + format!("{fraction:0<9}").parse::<u128>().ok()?;
        let named = question.contains(&format!("≈ {est} GRAM"))
            && question.contains(&format!("В отправке: не больше {cap} GRAM за место"));
        seen.set(Some(nano));
        named.then_some(())
    })));
    let parties = [&payer, &family.treasury, &family.board.address];
    let balances = || -> Result<Vec<u128>> {
        crate::ton_reads::forget_head()?;
        parties
            .iter()
            .map(|a| crate::ton_reads::proven_balance(a))
            .collect()
    };
    let before = balances()?;
    let signed = place(game)?;
    let hash = signed.sent.context("not sent")?.hash;
    println!("Quote(Propose) {hash}");
    // The amount of the message that went, as its window named it.
    let value = shown.get().context("the window")?;
    let placed = || -> Result<Option<dodged_ton::board::Proposal>> {
        crate::ton_reads::forget_head()?;
        let (state, at) = crate::ton_reads::board()?;
        Ok(state
            .live(at)
            .proposals
            .into_iter()
            .find(|p| p.record == game.0))
    };
    wait_for("the place is on the Board", || Ok(placed()?.is_some()))?;
    let taken = placed()?.context("the place")?;
    std::thread::sleep(std::time::Duration::from_secs(20)); // the change lands
    let after = balances()?;
    let paid = u128::try_from(&taken.paid)?;
    let (spent, treasury) = (before[0] - after[0], after[1].saturating_sub(before[1]));
    let kept = after[2].saturating_sub(before[2]);
    println!(
        "place until {}, paid {}; payer spent {} of {} sent, change {}; treasury +{}, Board +{} (balance {})",
        taken.expires_at,
        gram(paid),
        gram(spent),
        gram(value),
        gram(value - spent),
        gram(treasury),
        gram(kept),
        gram(after[2])
    );
    // The Board charged the floor at the rate of the moment: within the
    // ceiling the window showed, at least half the fallback (the corridor).
    assert!(
        taken.paid <= price.cap,
        "paid {} above the ceiling",
        gram(paid)
    );
    assert!(&taken.paid * 2u8 >= family.board.prices.floor_gram);
    // Of the price the Board keeps only what it lacks to its keep and 100
    // writes of its nodes (protocol §3.12): it never holds more than that
    // after a part of a price, and the rest is in the Treasury, less the
    // gas of its receipt; the place names the node key of this wallet.
    let prices = crate::ton_reads::prices()?;
    let full = dodged_ton::fees::rent_ahead(family, &prices, &family.rent.board)
        + prices.budget(&family.board.nodes_budget) * 100u8;
    let full = u128::try_from(&full)?;
    assert!(kept <= paid, "Board +{}", gram(kept));
    assert!(
        kept == 0 || after[2] <= full,
        "the fund over {}",
        gram(full)
    );
    let to_treasury = paid - kept;
    assert!(
        treasury <= to_treasury && to_treasury - treasury < GRAM / 100,
        "treasury +{}",
        gram(treasury)
    );
    assert_eq!(Some(taken.node_key), crate::core::nodes_key());
    // The change came back: the payer spent the price and a part of the gas.
    assert!(spent > paid && spent < value, "spent {}", gram(spent));
    for link in last_transactions(&payer, 3)? {
        println!("payer transaction {link}");
    }
    Ok(())
}

/// «Занять место» / «Продлить»: the message is `Propose` of the record to
/// the Board of the family, with the price of a place and the gas; its
/// question names the price that does not come back.
#[test]
fn a_place_on_the_board_is_a_propose_of_the_record_with_its_price() -> Result<()> {
    let family = crate::ton_reads::family();
    let board = &family.board;
    let game = GameKey([0x5a; 32]);
    let prices = dodged_ton::fees::Prices {
        flat_gas_limit: 100,
        flat_gas_price: 6_667,
        gas_price: 4_369_067,
        lump_price: 66_667,
        bit_price: 4_369_067,
        cell_price: 436_906_667,
        bit_price_ps: 0,
        cell_price_ps: 135,
        storage: Vec::new(),
    };
    // A place of twice the floor: a freed one right at the end of its term;
    // no rate makes it dearer, so the ceiling is the price itself.
    let floor = &board.prices.floor_gram;
    let place = crate::ton_reads::PlacePrice::of(floor * 2u8, floor * 2u8, floor);
    assert_eq!(place.cap, place.est);
    // An empty place at the floor: the ceiling is the estimate + 10 %.
    let empty = crate::ton_reads::PlacePrice::of(floor.clone(), floor.clone(), floor);
    assert_eq!(empty.cap, (floor * 11u8 + 9u8) / 10u8);
    // What the Board owes (`fees::due_at` of its proven read) comes on top,
    // and what the UsdRate owes with the fees of the Quote.
    let (owed, rate_owed) = (2_000u128, BigUint::from(300u32));
    let node_key = [0x6e; 32];
    let message = place_message(
        game,
        &node_key,
        &prices,
        &place,
        &BigUint::from(owed),
        &rate_owed,
    )?;
    // The Propose goes in a Quote to the UsdRate, the target the Board.
    assert_eq!(message.to, family.usd_rate.address);
    let mut parser = message.body.parser();
    parser.load_u32(32)?;
    assert_eq!(parser.load_address()?, board.address);
    let propose = parser.next_reference()?;
    let mut inner = propose.parser();
    inner.load_u32(32)?;
    let query = inner.load_u64(64)?;
    // The node key of the wallet names who writes the nodes of the place.
    assert_eq!(
        propose,
        dodged_ton::board::propose(query, &game.0, &node_key)?
    );
    assert_eq!(
        message.body,
        dodged_ton::usd_rate::quote(&board.address, &propose)?
    );
    let fees = u128::try_from(&dodged_ton::fees::quote_fees(
        family,
        &prices,
        &message.body,
        &rate_owed,
    )?)?;
    assert!(fees > u128::try_from(&dodged_ton::fees::rate_fees(family, &prices))?);
    let price = u128::try_from(&place.cap)?;
    // The rent ahead of a full Board on top (§3.9): what it does not lack
    // comes back with the change.
    let rent = u128::try_from(&dodged_ton::fees::rent_ahead(family, &prices, &family.rent.board))?;
    assert!(rent > 0);
    assert_eq!(
        message.value,
        price + u128::from(releases::SERVICE_VALUE) + rent + owed + fees
    );
    // Under elevated gas prices above SERVICE_VALUE, the dynamic budget scales.
    let mut high = prices.clone();
    high.gas_price *= 1_000;
    let scaled = place_message(
        game,
        &node_key,
        &high,
        &place,
        &BigUint::ZERO,
        &BigUint::ZERO,
    )?;
    let expected_gas = u128::try_from(&high.budget(&board.propose_budget))?;
    assert!(expected_gas > u128::from(releases::SERVICE_VALUE));
    let high_fees = dodged_ton::fees::quote_fees(family, &high, &scaled.body, &BigUint::ZERO)?;
    let high_fees = u128::try_from(&high_fees)?;
    assert_eq!(scaled.value, price + expected_gas + rent + high_fees);
    let question = place_question(7, &place);
    // The sum sent is named once, by the line `send_after_window` adds.
    assert!(
        !question.contains(&crate::core::gram(message.value)),
        "{question}"
    );
    let cost = format!("стоит ≈ {} GRAM", crate::core::grams(&place.est));
    let floor_usd = format!(
        "не меньше {} $ по курсу сети; лишнее вернётся",
        crate::core::dollars(&board.prices.floor_usd)
    );
    assert!(
        question.contains("№7") && question.contains(&cost) && question.contains(&floor_usd),
        "{question}"
    );
    assert!(question.contains("14 дн.") && question.ends_with("Отправить?"));
    let fallback = format!(
        "Без курса сети — {} GRAM.",
        crate::core::grams(&place.fallback)
    );
    assert!(question.contains(&fallback), "{question}");
    // GRAM dearer by more than 10 %: the price without a rate is above the
    // ceiling, and the window says such a payment fails.
    let dear = crate::ton_reads::PlacePrice::of(floor * 8u8 / 10u8, floor.clone(), floor);
    assert!(dear.cap < dear.fallback);
    let question = place_question(7, &dear);
    assert!(
        question.contains("оплата не пройдёт и деньги вернутся"),
        "{question}"
    );

    // Registration refuses the next GameSale slots, the profiles of the
    // keys and of the launcher's wallet without a read; the singletons are
    // the proven read's (`ton_reads::payout_allowed`).
    let ok_keys = Keys {
        publisher: id(1),
        guardian: id(2),
        seller_payout: id(3),
    };
    let slots = vec![family.game_sale(10)?, family.game_sale(11)?];
    let own = record_own(slots, &ok_keys)?;
    let unread = |_: &TonAddress| -> Result<bool> { panic!("read") };
    assert!(crate::core::payout_ok(&id(3), Some(&id(9)), &own, |_| Ok(
        true
    ))?);
    for bad in [
        family.game_sale(10)?,
        family.game_sale(11)?,
        family.vip_pass(&id(1))?,
        family.vip_pass(&id(2))?,
        family.vip_pass(&id(9))?,
    ] {
        assert!(
            !crate::core::payout_ok(&bad, Some(&id(9)), &own, unread)?,
            "should refuse {bad}"
        );
    }
    Ok(())
}

/// A game's sources are the text of its project: binary files and the paths
/// its `.gitignore` files leave out stay out; the release names its parent
/// and is staged with them. Without sources it names neither.
#[test]
fn a_game_draft_carries_the_text_of_its_project() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("drafts");
    let store = dir.path().join("store");
    let build = dir.path().join("build");
    std::fs::create_dir_all(&build)?;
    std::fs::write(build.join("Game.exe"), dodged_core::game::pe::fixture(&[]))?;
    let project = dir.path().join("project");
    std::fs::create_dir_all(project.join("Library"))?;
    std::fs::write(project.join(".gitignore"), b"/Library/\n")?;
    std::fs::write(project.join("main.gd"), b"extends Node\n")?;
    std::fs::write(project.join("Library/cache.txt"), b"cache")?;
    std::fs::write(project.join("hero.png"), b"\x89PNG\0binary")?;
    let (id, _) = open_folder(&root, &build)?;
    let chosen = set_source(&root, &id, Some(&project))?;
    assert!(chosen.source.is_some() && !launcher(&chosen));
    let packed = pack(&root, &id, page(), 2, Some([7; 32]), &[store.clone()])?;
    let p = packed.packed.as_ref().unwrap();
    assert_eq!((p.source_files, p.binary_files), (Some(2), 1));
    let manifest = |root: &Path| -> Result<dodged_package::Manifest> {
        bind(root, &id, GameKey([5; 32]))?;
        let bytes = std::fs::read(draft_dir(root, &id)?.join("manifest.json"))?;
        dodged_package::Manifest::decode(&bytes)
    };
    let with = manifest(&root)?;
    assert_eq!(with.kind, dodged_package::Kind::Game);
    assert_eq!(with.parent(), Some([7; 32]));
    assert!(with.source().is_some());
    stage(&root, &id, &store, None)?;
    set_source(&root, &id, None)?;
    pack(&root, &id, page(), 3, Some([7; 32]), &[store.clone()])?;
    let without = manifest(&root)?;
    assert_eq!((without.source(), without.parent()), (None, None));
    Ok(())
}

/// The pack of a collection (policy §8): a card takes the cover of its
/// game's page while the role's store holds it, and the cover lies in the
/// release of the list — one root for the whole collection; a cover the
/// store does not hold is left out of its card. A vote keeps the cards with
/// their covers, and a cover that left the store refuses the staging.
#[test]
fn the_covers_of_a_collection_go_in_its_release() -> Result<()> {
    use dodged_package::{Manifest, ObjectRef};
    let dir = tempfile::tempdir()?;
    let (root, store) = (dir.path().join("publish"), dir.path().join("store"));
    let curator = GameKey([3; 32]);
    let (game, gone) = (GameKey([0xab; 32]), GameKey([0xcd; 32]));
    let bytes = b"cover of the page";
    let cover = ObjectRef {
        blake3: *blake3::hash(bytes).as_bytes(),
        size: bytes.len() as u64,
    };
    let objects = dodged_net::PackStore::open(&store)?.with_free_space_reserve(0);
    let object = dodged_net::ObjectId::from_bytes(cover.blake3);
    objects.create(object, cover.size)?;
    objects.write_range(object, 0, bytes)?;

    let (id, _) = list::own(&root, "Куратор")?;
    let free = read_of(3, None);
    list::bind(&root, &id, curator, &free)?;
    let favorites = ids_of(&[game.to_hex().as_str(), gone.to_hex().as_str()]);
    let marks = ids_of(&[]);
    let press = list::Press {
        read: &free,
        store: &store,
        cover_stores: &[],
        favorites: &favorites,
        launched: &favorites,
        marks: &marks,
    };
    let missing = ObjectRef {
        blake3: [7; 32],
        size: 9,
    };
    let card = |key: GameKey| match key == game {
        true => ("Игра".to_owned(), Some(cover)),
        false => (String::new(), Some(missing)),
    };
    list::press(&root, &id, &press, card)?;
    let staged = stage(&root, &id, &store, None)?;
    let read = read_of(3, Some((staged, 1)));
    let shown = list::published(curator, &read, &store)?.unwrap();
    let covers: Vec<_> = shown.list.picks.iter().map(|pick| pick.cover).collect();
    assert_eq!(covers, [Some(cover), None]);
    let named = |root: &Hash| -> Result<Vec<ObjectRef>> {
        let bytes = dodged_net::sealed_object_bytes(&store, root, 1 << 20).context("root")?;
        Ok(Manifest::decode(&bytes)?
            .list()
            .context("list")?
            .objects
            .clone())
    };
    assert_eq!(named(&staged)?, [cover]);

    // The cover left the store: the root would name what nobody here holds.
    std::fs::remove_file(dodged_net::sealed_object_path(&store, object))?;
    let refused = stage(&root, &id, &store, None).unwrap_err();
    assert!(format!("{refused:#}").contains("обложка"), "{refused:#}");
    Ok(())
}

/// A second `Register` of a draft whose first one still waits for its native
/// window is refused before anything is read: two records would take two
/// deposits. «Опубликовать подборку» without a record goes the same way.
#[test]
fn a_second_register_of_a_busy_draft_is_refused() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let first = busy("5167a15167a15167")?;
    let second = register(
        dir.path(),
        "5167a15167a15167",
        &KeysForm::default(),
        Sign::Wallet,
    );
    let error = second.err().context("the second press went on")?;
    ensure!(
        format!("{error:#}").contains("дождитесь конца"),
        "{error:#}"
    );
    drop(first);
    // Free again, the press reads the draft (none here).
    let error = register(
        dir.path(),
        "5167a15167a15167",
        &KeysForm::default(),
        Sign::Wallet,
    )
    .err()
    .context("no draft")?;
    ensure!(
        !format!("{error:#}").contains("дождитесь конца"),
        "{error:#}"
    );
    Ok(())
}

/// Developer = curator flow: a developer's own bound game draft provides the
/// filtered title and cover when sealing a curator list before the showcase
/// fetches the game from TON; covers stored in an added library PackStore or
/// still in the draft's `images/` folder are preserved; and `remember_own_game`
/// adds a newly published game to favorites once without re-triggering on updates.
#[test]
fn own_game_draft_fills_title_and_cover_across_stores_and_preferences() -> Result<()> {
    use dodged_package::ObjectRef;
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("publish");
    let store0 = dir.path().join("store0");
    let lib_store = dir.path().join("lib-store");
    let app_data = dir.path().join("app-data");
    std::fs::create_dir_all(&app_data)?;

    let game_a = GameKey([0xa1; 32]);
    let game_b = GameKey([0xb2; 32]);
    let spam_game = GameKey([0xc3; 32]);
    let curator = GameKey([0xd4; 32]);

    // Cover A lives only in the draft's `images/` folder; Cover B lives only in
    // an added library's PackStore (not default store0).
    let cover_a_bytes = b"draft cover bytes A";
    let cover_a = ObjectRef {
        blake3: *blake3::hash(cover_a_bytes).as_bytes(),
        size: cover_a_bytes.len() as u64,
    };
    let cover_b_bytes = b"library packstore cover bytes B";
    let cover_b = ObjectRef {
        blake3: *blake3::hash(cover_b_bytes).as_bytes(),
        size: cover_b_bytes.len() as u64,
    };
    let lib_packs = dodged_net::PackStore::open(&lib_store)?.with_free_space_reserve(0);
    let obj_b = dodged_net::ObjectId::from_bytes(cover_b.blake3);
    lib_packs.create(obj_b, cover_b.size)?;
    lib_packs.write_range(obj_b, 0, cover_b_bytes)?;

    // Save two clean game drafts and one draft whose title fails the text filter.
    let id_a = "1111111111111111";
    let id_b = "2222222222222222";
    let id_spam = "3333333333333333";
    save(
        &root,
        id_a,
        &Draft {
            game_key: Some(game_a),
            page: Some(PageForm {
                title: "Моя игра А".into(),
                entrypoint: "Game.exe".into(),
                summary: "Инди порт".into(),
                genres: vec!["Порт".into()],
                require_seeding: false,
                requirements: None,
            }),
            images: PageImages {
                cover: Some(cover_a),
                ..PageImages::default()
            },
            ..Draft::default()
        },
    )?;
    let img_dir = draft_dir(&root, id_a)?.join("images");
    std::fs::create_dir_all(&img_dir)?;
    std::fs::write(img_dir.join(hex::encode(cover_a.blake3)), cover_a_bytes)?;

    save(
        &root,
        id_b,
        &Draft {
            game_key: Some(game_b),
            page: Some(PageForm {
                title: "Моя игра Б".into(),
                entrypoint: "Game.exe".into(),
                ..PageForm::default()
            }),
            images: PageImages {
                cover: Some(cover_b),
                ..PageImages::default()
            },
            ..Draft::default()
        },
    )?;
    save(
        &root,
        id_spam,
        &Draft {
            game_key: Some(spam_game),
            page: Some(PageForm {
                title: "Заходи на t.me/promo".into(),
                entrypoint: "Game.exe".into(),
                ..PageForm::default()
            }),
            ..Draft::default()
        },
    )?;

    assert_eq!(own_pick_card(&root, game_a), ("Моя игра А".into(), Some(cover_a)));
    assert_eq!(own_pick_card(&root, game_b), ("Моя игра Б".into(), Some(cover_b)));
    assert_eq!(
        own_pick_card(&root, spam_game),
        (String::new(), None),
        "spam title stays hidden just like Showcase::pick_card"
    );

    // Seal & stage the curator list with both games: both covers survive even
    // though store0 itself is empty before staging!
    let (list_id, _) = list::own(&root, "Студия")?;
    let free = read_of(9, None);
    list::bind(&root, &list_id, curator, &free)?;
    let favorites = ids_of(&[game_a.to_hex().as_str(), game_b.to_hex().as_str()]);
    let marks = ids_of(&[]);
    let cover_stores = vec![lib_store.clone()];
    let press = list::Press {
        read: &free,
        store: &store0,
        cover_stores: &cover_stores,
        favorites: &favorites,
        launched: &favorites,
        marks: &marks,
    };
    list::press(&root, &list_id, &press, |g| own_pick_card(&root, g))?;
    let staged = stage_with_covers(&root, &list_id, &store0, None, &cover_stores)?;
    let published = list::published(curator, &read_of(9, Some((staged, 1))), &store0)?.unwrap();
    let picks: Vec<_> = published
        .list
        .picks
        .iter()
        .map(|p| (GameKey(p.game), p.title.as_str(), p.cover))
        .collect();
    assert_eq!(
        picks,
        vec![
            (game_a, "Моя игра А", Some(cover_a)),
            (game_b, "Моя игра Б", Some(cover_b)),
        ]
    );

    // `remember_own_game`: first publish adds to favorites, update is a no-op.
    assert!(remember_own_game(&app_data, game_a)?);
    assert!(!remember_own_game(&app_data, game_a)?);
    let prefs = dodged_core::PreferencesService::new(&app_data)?.status()?;
    assert!(prefs.favorites.contains(&game_a.to_hex()));

    // Regression H4 & M4:
    // 1) Multiple drafts for one GameKey: staged draft with committed manifest.json
    //    wins over an older unstaged draft, and spam in manifest.json's summary/genres
    //    hides the title even if draft.page itself looks clean.
    // 2) `draft_image_bytes` skips a draft whose image file is missing and finds
    //    the matching verified image in another draft.
    let multi_game = GameKey([0xe5; 32]);
    let old_id = "0000000000000001";
    let new_id = "0000000000000002";
    save(
        &root,
        old_id,
        &Draft {
            game_key: Some(multi_game),
            page: Some(PageForm {
                title: "Старый черновик".into(),
                entrypoint: "Game.exe".into(),
                ..PageForm::default()
            }),
            images: PageImages {
                cover: Some(cover_a),
                ..PageImages::default()
            },
            ..Draft::default()
        },
    )?;
    // Deliberately no image file in `old_id/images` — `draft_image_bytes` must
    // keep scanning and still find `cover_a` in `id_a/images`!
    assert_eq!(
        draft_image_bytes(&root, &cover_a.blake3, cover_a.size).as_deref(),
        Some(cover_a_bytes.as_slice())
    );
    let manifest_bytes = serde_json::to_vec(&json!({
        "format": 3,
        "kind": "game",
        "gameKey": multi_game.to_hex(),
        "version": "2",
        "requires": [NATIVE_WINDOWS_X64],
        "permissions": { "internet": true, "lan": false, "clipboard": false },
        "page": {
            "title": "Чистое название",
            "summary": "подписывайтесь на t.me/spam",
            "genres": ["Экшен"],
            "cover": cover_a
        },
        "payload": {
            "entrypoint": "Game.exe",
            "content": { "blake3": "11".repeat(32), "size": 10 }
        }
    }))?;
    let manifest_hex = hex::encode(blake3::hash(&manifest_bytes).as_bytes());
    save(
        &root,
        new_id,
        &Draft {
            game_key: Some(multi_game),
            manifest: Some(manifest_hex.clone()),
            staged: Some(manifest_hex),
            page: Some(PageForm {
                title: "Чистое название".into(),
                entrypoint: "Game.exe".into(),
                summary: "".into(),
                ..PageForm::default()
            }),
            ..Draft::default()
        },
    )?;
    std::fs::write(draft_dir(&root, new_id)?.join("manifest.json"), &manifest_bytes)?;
    assert_eq!(
        own_pick_card(&root, multi_game),
        (String::new(), Some(cover_a)),
        "staged manifest.json wins and filters merged summary/genres"
    );
    Ok(())
}

/// Only games launched on (or published from) this computer enter a curator's
/// published picks; unlaunched favorites stay personal bookmarks and are
/// reported in `skipped_unlaunched`, while marks require no launch.
#[test]
fn unlaunched_favorites_stay_out_of_curator_picks_while_marks_and_own_games_pass() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (root, store) = (dir.path().join("publish"), dir.path().join("store"));
    let curator = GameKey([0x77; 32]);
    let played_game = GameKey([0x11; 32]);
    let unplayed_game = GameKey([0x22; 32]);
    let flagged_game = GameKey([0x33; 32]);
    let own_game = GameKey([0x44; 32]);

    let favorites = ids_of(&[
        played_game.to_hex().as_str(),
        unplayed_game.to_hex().as_str(),
    ]);
    let launched = ids_of(&[played_game.to_hex().as_str()]);
    let marks = ids_of(&[flagged_game.to_hex().as_str()]);

    let col = list::status(&root, &favorites, &launched, &marks, -3, false);
    assert_eq!((col.picks, col.skipped_unlaunched, col.marks), (1, 1, 1));

    let (id, _) = list::own(&root, "Проверенное")?;
    let free = read_of(7, None);
    list::bind(&root, &id, curator, &free)?;
    let press = list::Press {
        read: &free,
        store: &store,
        cover_stores: &[],
        favorites: &favorites,
        launched: &launched,
        marks: &marks,
    };
    list::press(&root, &id, &press, |_| ("Игра".to_owned(), None))?;
    let staged = stage(&root, &id, &store, None)?;
    let published = list::published(curator, &read_of(7, Some((staged, 1))), &store)?.unwrap();
    let picks: Vec<GameKey> = published.list.picks.iter().map(|p| GameKey(p.game)).collect();
    let labels: Vec<GameKey> = published.list.labels.iter().map(|l| GameKey(l.target)).collect();
    assert_eq!(picks, vec![played_game], "unlaunched favorite excluded");
    assert_eq!(labels, vec![flagged_game], "mark requires no launch");

    // A developer's own published game is marked both favorite and launched.
    assert!(super::steps::remember_own_game(dir.path(), own_game)?);
    let prefs = dodged_core::PreferencesService::new(dir.path())?.status()?;
    assert!(prefs.favorites.contains(&own_game.to_hex()));
    assert!(prefs.launched.contains(&own_game.to_hex()));
    let own_col = list::status(&root, &prefs.favorites, &prefs.launched, &ids_of(&[]), -3, false);
    assert_eq!((own_col.picks, own_col.skipped_unlaunched), (1, 0));
    Ok(())
}

/// System requirements: every built-in GPU/CPU/OS/RAM/API reference passes the
/// spam filter, spam in requirements is rejected, and `reuse_previous` /
/// `prefill_if_empty` copy metadata, requirements and images into a new build
/// folder bound to the same record.
#[test]
fn system_requirements_filter_and_reuse_previous_across_build_folders() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("publish");
    let store = dir.path().join("store");
    let v1_folder = folder(&dir.path().join("v1"));
    let v2_folder = folder(&dir.path().join("v2"));
    let game = GameKey([0x5a; 32]);

    // Every built-in hardware reference passes the spam filter.
    for sample in [
        "Windows 10 (64-bit)",
        "Windows 11 (64-bit)",
        "Windows 10 / 11 (64-bit)",
        "Intel Core i3-8100 / AMD Ryzen 3 2200G",
        "Intel Core i5-8400 / AMD Ryzen 5 2600",
        "Intel Core i5-10400 / AMD Ryzen 5 3600",
        "Intel Core i5-12400F / AMD Ryzen 5 5600",
        "Intel Core i5-13400F / AMD Ryzen 5 7600",
        "Intel Core i7-12700K / AMD Ryzen 7 5800X",
        "Intel Core i7-13700K / AMD Ryzen 7 7800X3D",
        "Встроенная графика (Intel UHD / AMD Vega)",
        "NVIDIA GeForce GTX 1050 Ti / AMD Radeon RX 570",
        "NVIDIA GeForce GTX 1060 (6 ГБ) / AMD Radeon RX 580",
        "NVIDIA GeForce GTX 1660 Super / AMD Radeon RX 5600 XT",
        "NVIDIA GeForce RTX 2060 / AMD Radeon RX 6600",
        "NVIDIA GeForce RTX 3060 / AMD Radeon RX 6700 XT",
        "NVIDIA GeForce RTX 4060 / AMD Radeon RX 7600",
        "NVIDIA GeForce RTX 4070 / AMD Radeon RX 7800 XT",
        "NVIDIA GeForce RTX 4080 / AMD Radeon RX 7900 XTX",
        "Intel Arc B580",
        "DirectX 11",
        "DirectX 12",
        "Vulkan",
        "OpenGL 4.6",
        "16 ГБ",
        "25 ГБ SSD",
    ] {
        assert_eq!(crate::catalog::fails(sample), None, "false positive: {sample}");
    }

    // Spam in requirements is refused before packing.
    let mut bad_page = page();
    bad_page.requirements = Some(dodged_package::SystemRequirements {
        minimum: Some(dodged_package::RequirementsTier {
            gpu: Some("RTX 4060 · заходи на example.com".into()),
            ..Default::default()
        }),
        recommended: None,
    });
    let err = format!("{:#}", template(None, &bad_page, 1, None).unwrap_err());
    assert!(err.contains("системных требованиях (видеокарта)"), "{err}");

    // Pack, bind, and stage release v1 with requirements and a cover image.
    let (id1, _) = open_folder(&root, &v1_folder)?;
    let mut cover_bytes =
        b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\0\0\0\x9D\x01\x2A\x58\x02\x84\x03".to_vec();
    cover_bytes.resize(64, 0x11);
    let cover_ref = reference(&cover_bytes);
    let img_dir = draft_dir(&root, &id1)?.join("images");
    std::fs::create_dir_all(&img_dir)?;
    std::fs::write(img_dir.join(hex::encode(cover_ref.blake3)), &cover_bytes)?;
    update(&root, &id1, |d| {
        d.images.cover = Some(cover_ref);
        Ok(())
    })?;

    let reqs = dodged_package::SystemRequirements {
        minimum: Some(dodged_package::RequirementsTier {
            os: Some("Windows 10 (64-bit)".into()),
            cpu: Some("Intel Core i5-10400 / AMD Ryzen 5 3600".into()),
            ram: Some("8 ГБ".into()),
            gpu: Some("NVIDIA GeForce GTX 1060 (6 ГБ) / AMD Radeon RX 580".into()),
            directx: Some("DirectX 11".into()),
            storage: Some("20 ГБ SSD".into()),
            notes: None,
        }),
        recommended: Some(dodged_package::RequirementsTier {
            ram: Some("16 ГБ".into()),
            gpu: Some("NVIDIA GeForce RTX 3060 / AMD Radeon RX 6700 XT".into()),
            ..Default::default()
        }),
    };
    let mut form1 = page();
    form1.title = "Космос".into();
    form1.genres = vec!["Экшен".into()];
    form1.requirements = Some(reqs.clone());
    pack(&root, &id1, form1.clone(), 1, None, &[store.clone()])?;
    bind(&root, &id1, game)?;
    let manifest1 = stage(&root, &id1, &store, None)?;

    // New build folder v2 bound to the same record pre-fills everything cleanly.
    let (id2, _) = open_folder(&root, &v2_folder)?;
    bind(&root, &id2, game)?;
    let filled = prefill_if_empty(&root, &id2, Some(manifest1), &[store.clone()])?;
    assert_eq!(filled.page.as_ref().unwrap().title, "Космос");
    assert_eq!(filled.page.as_ref().unwrap().requirements, Some(reqs.clone()));
    assert_eq!(filled.images.cover, Some(cover_ref));
    assert!(draft_dir(&root, &id2)?
        .join("images")
        .join(hex::encode(cover_ref.blake3))
        .is_file());

    // Selective reuse: changing title & requirements, then reverting only requirements keeps the new title.
    update(&root, &id2, |d| {
        let p = d.page.as_mut().unwrap();
        p.title = "Космос 2".into();
        p.requirements = None;
        Ok(())
    })?;
    let partial = reuse_previous(
        &root,
        &id2,
        Some(manifest1),
        &[store.clone()],
        ReuseScope::Requirements,
    )?;
    assert_eq!(partial.page.as_ref().unwrap().title, "Космос 2");
    assert_eq!(partial.page.as_ref().unwrap().requirements, Some(reqs));
    Ok(())
}
