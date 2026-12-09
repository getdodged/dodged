mod flow;

pub(crate) use flow::downloaded_release;

use super::consent::*;
use super::launch::*;
use super::originals::*;
use super::*;
use crate::delivery::{test_game, Delivery, Phase, Step};
use crate::releases::{Gate, Read};
use anyhow::Context;
use dodged_core::game::{self, GameIdentity};
use dodged_core::originals::{self, SourceBinding};
use dodged_core::Paths;
use dodged_package::{Hash, OriginalAssets, Permissions};
use dodged_sdk_proto::ids::GameKey;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

/// Policy §1 documents clipboard-only consent while AppContainer sandboxing stays active.
#[test]
fn the_policy_documents_clipboard_only_consent_and_sandbox() {
    let policy = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference-launcher-policy.md"),
    )
    .unwrap();
    assert!(policy.contains("AppContainer"));
    assert!(policy.contains("clipboard"));
}

#[test]
fn corrupt_original_declaration_is_visible_before_any_native_launch() -> anyhow::Result<()> {
    let (_temp, state) = fixture();
    let declaration = b"synthetic expected declaration";
    let declaration_hash = *blake3::hash(declaration).as_bytes();
    let exe = b"synthetic executable; never run";
    let exe_hash = *blake3::hash(exe).as_bytes();
    let (bytes, content) = crate::delivery::v3_package(
        &crate::ton_reads::game_identity(test_game(7)).game_key()?,
        &[("Game.exe", exe)],
        Some(declaration),
        serde_json::json!({"title": "Fixture"}),
    );
    let hash = *blake3::hash(&bytes).as_bytes();
    let content_hash = *blake3::hash(&content).as_bytes();
    state
        .delivery
        .library_mut(|library| {
            library.bind_identity(test_game(7), crate::ton_reads::game_identity(test_game(7)))?;
            library.start_release(test_game(7), hash, 2)?;
            std::fs::write(library.pack_path(&hash), &bytes)?;
            std::fs::write(library.pack_path(&content_hash), &content)?;
            std::fs::write(library.pack_path(&exe_hash), exe)?;
            std::fs::write(library.pack_path(&declaration_hash), b"corrupted")?;
            library.set_packs(
                test_game(7),
                vec![
                    (hash, bytes.len() as u64),
                    (content_hash, content.len() as u64),
                    (exe_hash, exe.len() as u64),
                    (declaration_hash, declaration.len() as u64),
                ],
            )
        })
        .map_err(anyhow::Error::msg)?;
    let status = state
        .install_status(test_game(7))
        .map_err(anyhow::Error::msg)?;
    assert_eq!(status.kind, "native");
    assert_eq!(status.phase.as_str(), "error");
    assert!(!status.can_play);
    assert!(status.message.unwrap().contains("загрузите её заново"));
    assert!(state.delivery.operation(test_game(7)).unwrap().is_none());
    Ok(())
}

fn fixture() -> (tempfile::TempDir, Games) {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::for_test(temp.path());
    let state = Games::new(Delivery::alone());
    state.delivery.open_library(&paths).unwrap();
    state
        .delivery
        .library_mut(|library| library.start_release(test_game(7), [1; 32], 1).map(drop))
        .unwrap();
    (temp, state)
}

#[test]
fn cancel_prevents_commit_and_old_completion_cannot_finish_the_next_operation() {
    let (_temp, state) = fixture();
    let (old_token, cancel) = state
        .delivery
        .begin_operation(test_game(7), [1; 32], Phase::Checking)
        .unwrap();
    assert!(state
        .delivery
        .operation_current(test_game(7), old_token, [1; 32])
        .is_ok());
    state
        .delivery
        .invalidate_game_operation(test_game(7))
        .unwrap();
    assert!(cancel.load(Ordering::Acquire));
    assert!(state
        .delivery
        .operation_current(test_game(7), old_token, [1; 32])
        .is_err());
    assert!(state
        .delivery
        .begin_operation(test_game(7), [1; 32], Phase::Checking)
        .is_err());
    state
        .delivery
        .finish_operation(test_game(7), old_token, Ok(()));
    let (new_token, new_cancel) = state
        .delivery
        .begin_operation(test_game(7), [1; 32], Phase::Checking)
        .unwrap();
    assert_ne!(old_token, new_token);
    state
        .delivery
        .finish_operation(test_game(7), old_token, Err("stale completion".into()));
    assert!(state
        .delivery
        .operation_current(test_game(7), new_token, [1; 32])
        .is_ok());
    assert!(!new_cancel.load(Ordering::Acquire));
    let job = state.delivery.operation(test_game(7)).unwrap().unwrap();
    assert!(job.active);
    assert!(job.error.is_none());
}

#[test]
fn changed_release_rejects_an_otherwise_current_operation() {
    let (_temp, state) = fixture();
    let (token, cancel) = state
        .delivery
        .begin_operation(test_game(7), [1; 32], Phase::Preparing)
        .unwrap();
    state
        .delivery
        .library_mut(|library| library.start_release(test_game(7), [2; 32], 2).map(drop))
        .unwrap();
    assert!(!cancel.load(Ordering::Acquire));
    assert!(state
        .delivery
        .operation_current(test_game(7), token, [1; 32])
        .is_err());
    assert!(state
        .delivery
        .operation_current(test_game(7), token, [2; 32])
        .is_err());
}

#[test]
fn removal_and_reinstall_of_same_manifest_cannot_revive_the_old_operation() {
    let (_temp, state) = fixture();
    let (old_token, _) = state
        .delivery
        .begin_operation(test_game(7), [1; 32], Phase::Checking)
        .unwrap();
    state
        .delivery
        .invalidate_game_operation(test_game(7))
        .unwrap();
    state
        .delivery
        .library_mut(|library| {
            library.remove_release(test_game(7))?;
            library.start_release(test_game(7), [1; 32], 1)?;
            Ok(())
        })
        .unwrap();
    assert!(state
        .delivery
        .operation_current(test_game(7), old_token, [1; 32])
        .is_err());
    state
        .delivery
        .finish_operation(test_game(7), old_token, Ok(()));
    let (new_token, _) = state
        .delivery
        .begin_operation(test_game(7), [1; 32], Phase::Checking)
        .unwrap();
    assert!(state
        .delivery
        .operation_current(test_game(7), new_token, [1; 32])
        .is_ok());
    assert!(state
        .delivery
        .operation_current(test_game(7), old_token, [1; 32])
        .is_err());
}

#[test]
fn updates_keep_a_running_game_alive_but_shutdown_cancels_it() {
    let (_temp, state) = fixture();
    let (token, cancel) = state
        .delivery
        .begin_operation(test_game(7), [1; 32], Phase::Running)
        .unwrap();
    assert!(state.delivery.ensure_game_stopped(test_game(7)).is_err());
    state
        .delivery
        .invalidate_game_operation(test_game(7))
        .unwrap();
    assert!(!cancel.load(Ordering::Acquire));
    assert!(state.delivery.native_game_running());
    state.delivery.shutdown_games();
    assert!(cancel.load(Ordering::Acquire));
    state.delivery.finish_operation(test_game(7), token, Ok(()));
    assert!(!state.delivery.native_game_running());
    assert!(state.delivery.ensure_game_stopped(test_game(7)).is_ok());
}

/// A newer copy (`--replace`) does not close the launcher under a running
/// preparer: its code is a game's code, as for the pause and the update.
#[test]
fn a_newer_copy_does_not_close_the_launcher_under_a_preparer() {
    let (_temp, state) = fixture();
    let (token, _) = state
        .delivery
        .begin_operation(test_game(7), [1; 32], Phase::Preparing)
        .unwrap();
    assert!(!crate::newer_copy_may_replace(Some(&state.delivery)));
    state.delivery.finish_operation(test_game(7), token, Ok(()));
    assert!(!state.delivery.game_process_alive());
}

#[test]
fn only_one_game_runs_but_independent_original_checks_can_coexist() {
    let (_temp, state) = fixture();
    let (token, _) = state
        .delivery
        .begin_operation(test_game(7), [1; 32], Phase::Running)
        .unwrap();
    assert!(state
        .delivery
        .begin_operation(test_game(8), [2; 32], Phase::Running)
        .is_err());
    let (checking, _) = state
        .delivery
        .begin_operation(test_game(8), [2; 32], Phase::Checking)
        .unwrap();
    assert!(state.delivery.ensure_game_stopped(test_game(8)).is_ok());
    state
        .delivery
        .finish_operation(test_game(8), checking, Ok(()));
    state.delivery.finish_operation(test_game(7), token, Ok(()));
    assert!(state
        .delivery
        .begin_operation(test_game(8), [2; 32], Phase::Running)
        .is_ok());
}

#[test]
fn failed_or_cancelled_check_preserves_existing_source_binding() {
    let (temp, state) = fixture();
    let identity = GameIdentity {
        network: "ton-testnet".into(),
        store_root: format!("0:{}", "a".repeat(64)),
        game_sale: format!("0:{}", test_game(7)),
    };
    let binding = SourceBinding {
        source_id: "orig".into(),
        product_key: "steam:480".into(),
        root: temp.path().join("original"),
        variant: "accepted".into(),
        fingerprint: "1".repeat(64),
    };
    state
        .delivery
        .library_mut(|library| {
            library.bind_identity(test_game(7), identity)?;
            library.bind_source(test_game(7), [1; 32], binding.clone())
        })
        .unwrap();
    let (token, _) = state
        .delivery
        .begin_operation(test_game(7), [1; 32], Phase::Checking)
        .unwrap();
    state
        .delivery
        .finish_operation(test_game(7), token, Err("unsupported version".into()));
    assert_eq!(
        state
            .delivery
            .library_mut(|library| Ok(library.bindings(test_game(7), false)))
            .unwrap()
            .get("orig"),
        Some(&binding)
    );
    let (token, _) = state
        .delivery
        .begin_operation(test_game(7), [1; 32], Phase::Checking)
        .unwrap();
    state
        .delivery
        .invalidate_game_operation(test_game(7))
        .unwrap();
    assert!(state
        .delivery
        .operation_current(test_game(7), token, [1; 32])
        .is_err());
    state.delivery.finish_operation(test_game(7), token, Ok(()));
    assert_eq!(
        state
            .delivery
            .library_mut(|library| Ok(library.bindings(test_game(7), false)))
            .unwrap()
            .get("orig"),
        Some(&binding)
    );
}

#[test]
fn operation_counter_overflow_cannot_reuse_an_old_token() {
    let (_temp, state) = fixture();
    state.delivery.exhaust_tokens();
    assert!(state
        .delivery
        .begin_operation(test_game(7), [1; 32], Phase::Checking)
        .is_err());
    assert!(state.delivery.operation(test_game(7)).unwrap().is_none());
}

#[test]
fn pending_download_does_not_hide_a_running_active_game() {
    let (_temp, state) = fixture();
    state
        .delivery
        .library_mut(|library| library.set_packs(test_game(7), vec![([9; 32], 123)]))
        .unwrap();
    state
        .delivery
        .begin_operation(test_game(7), [1; 32], Phase::Running)
        .unwrap();
    let status = state.install_status(test_game(7)).unwrap();
    assert!(status.running);
    assert_eq!(status.phase.as_str(), "launching");
}

#[test]
fn joining_a_server_while_the_game_runs_is_refused_clearly() {
    let (_temp, state) = fixture();
    let (token, _) = state
        .delivery
        .begin_operation(test_game(7), [1; 32], Phase::Running)
        .unwrap();
    let connect = game::ConnectServer::parse("127.0.0.1:2302", &"07".repeat(32)).unwrap();
    let Err(error) = state.run_game(test_game(7), Some(connect)) else {
        panic!("a second launch started");
    };
    assert!(error.contains("Игра уже запущена"), "{error}");
    state.delivery.finish_operation(test_game(7), token, Ok(()));
}

#[test]
fn choosing_orig_folder_auto_resolves_workshop_sources_from_steam_library_and_workshop_subdir(
) -> anyhow::Result<()> {
    let (temp, state) = fixture();
    let steam_lib = temp.path().join("SteamLibrary");
    let orig_root = steam_lib.join("steamapps/common/Orig");
    let workshop_root = steam_lib.join("steamapps/workshop/content/480/1000000001");
    std::fs::create_dir_all(orig_root.join("Addons"))?;
    std::fs::create_dir_all(workshop_root.join("addons"))?;
    let orig_bytes = b"synthetic orig pbo";
    let bbp_bytes = b"synthetic bbp pbo";
    std::fs::write(orig_root.join("Addons/worlds.pbo"), orig_bytes)?;
    std::fs::write(workshop_root.join("addons/bbp.pbo"), bbp_bytes)?;

    let declaration = serde_json::to_vec(&serde_json::json!({
        "schema": 1,
        "profile": "orig-fixture",
        "sources": [
            {
                "id": "orig",
                "product": { "provider": "steam", "appId": 480 },
                "variants": [{
                    "id": "stable",
                    "files": [{
                        "path": "Addons/worlds.pbo",
                        "size": orig_bytes.len(),
                        "blake3": blake3::hash(orig_bytes).to_hex().to_string()
                    }]
                }]
            },
            {
                "id": "bbp",
                "product": { "provider": "steam-workshop", "appId": 480, "itemId": "1000000001" },
                "variants": [{
                    "id": "current",
                    "files": [{
                        "path": "addons/bbp.pbo",
                        "size": bbp_bytes.len(),
                        "blake3": blake3::hash(bbp_bytes).to_hex().to_string()
                    }]
                }]
            }
        ]
    }))?;
    let declaration_hash = *blake3::hash(&declaration).as_bytes();
    let exe = b"synthetic executable";
    let exe_hash = *blake3::hash(exe).as_bytes();
    let (manifest_bytes, content) = crate::delivery::v3_package(
        &crate::ton_reads::game_identity(test_game(7)).game_key()?,
        &[("Game.exe", exe)],
        Some(&declaration),
        serde_json::json!({"title": "Fixture", "attribution": {
            "independentProject": true,
            "sources": [
                { "source": "orig", "title": "Orig", "studio": "Bohemia Interactive" },
                { "source": "bbp", "title": "BaseBuildingPlus", "studio": "Community" }
            ]
        }}),
    );
    let manifest = *blake3::hash(&manifest_bytes).as_bytes();
    let content_hash = *blake3::hash(&content).as_bytes();
    state
        .delivery
        .library_mut(|library| {
            library.bind_identity(test_game(7), crate::ton_reads::game_identity(test_game(7)))?;
            library.start_release(test_game(7), manifest, 2)?;
            std::fs::write(library.pack_path(&manifest), &manifest_bytes)?;
            std::fs::write(library.pack_path(&content_hash), &content)?;
            std::fs::write(library.pack_path(&exe_hash), exe)?;
            std::fs::write(library.pack_path(&declaration_hash), &declaration)?;
            library.set_packs(
                test_game(7),
                vec![
                    (manifest, manifest_bytes.len() as u64),
                    (content_hash, content.len() as u64),
                    (exe_hash, exe.len() as u64),
                    (declaration_hash, declaration.len() as u64),
                ],
            )
        })
        .map_err(anyhow::Error::msg)?;

    let plan = state
        .game_plan(test_game(7), false)
        .map_err(anyhow::Error::msg)?;
    let cancel = AtomicBool::new(false);
    let resolved = resolve_originals_from_root(&plan, Some(("orig", &orig_root)), &cancel)?;
    assert_eq!(resolved.bindings.len(), 2);
    assert!(resolved.bindings.iter().any(|b| b.source_id == "orig"));
    assert!(resolved.bindings.iter().any(|b| b.source_id == "bbp"));

    // Re-selecting Orig must invalidate a remembered Workshop binding if the
    // mod was removed. Otherwise preparation reopens a falsely "checked" root.
    let mut plan = plan;
    let previous = resolved
        .bindings
        .into_iter()
        .find(|b| b.source_id == "bbp")
        .unwrap();
    plan.bindings.insert("bbp".into(), previous);
    std::fs::remove_file(workshop_root.join("addons/bbp.pbo"))?;
    let resolved = resolve_originals_from_root(&plan, Some(("orig", &orig_root)), &cancel)?;
    assert_eq!(resolved.bindings.len(), 1);
    assert_eq!(resolved.missing, vec!["bbp"]);
    Ok(())
}

/// Only releases requesting `clipboard: true` ask for consent; the answer is
/// kept per game and release, and a refusal keeps nothing.
#[test]
fn consent_asks_only_when_clipboard_is_requested() -> anyhow::Result<()> {
    let (_temp, state) = fixture();
    let exe = b"synthetic executable; never run";
    let exe_hash = *blake3::hash(exe).as_bytes();
    let (bytes, content) = crate::delivery::v3_package(
        &crate::ton_reads::game_identity(test_game(7)).game_key()?,
        &[("Game.exe", exe)],
        None,
        serde_json::json!({"title": "Fixture"}),
    );
    let hash = *blake3::hash(&bytes).as_bytes();
    let content_hash = *blake3::hash(&content).as_bytes();
    state
        .delivery
        .library_mut(|library| {
            library.bind_identity(test_game(7), crate::ton_reads::game_identity(test_game(7)))?;
            library.start_release(test_game(7), hash, 2)?;
            std::fs::write(library.pack_path(&hash), &bytes)?;
            std::fs::write(library.pack_path(&content_hash), &content)?;
            std::fs::write(library.pack_path(&exe_hash), exe)?;
            library.set_packs(
                test_game(7),
                vec![
                    (hash, bytes.len() as u64),
                    (content_hash, content.len() as u64),
                    (exe_hash, exe.len() as u64),
                ],
            )
        })
        .map_err(anyhow::Error::msg)?;
    let mut plan = state
        .game_plan(test_game(7), false)
        .map_err(anyhow::Error::msg)?;
    // Without `clipboard: true`, neither default nor network flags prompt the player.
    ensure_consent(&plan, |_| panic!("unexpected consent prompt"))?;
    std::sync::Arc::make_mut(&mut plan.descriptor).manifest.permissions = Permissions {
        internet: true,
        lan: true,
        clipboard: false,
    };
    ensure_consent(&plan, |_| panic!("unexpected consent prompt for net flags"))?;

    // Requesting `clipboard: true` prompts concisely; refusal keeps nothing.
    std::sync::Arc::make_mut(&mut plan.descriptor).manifest.permissions = Permissions {
        internet: true,
        clipboard: true,
        ..Permissions::default()
    };
    let mut asked = Vec::new();
    let refused = ensure_consent(&plan, |question| {
        asked.push(question.to_owned());
        false
    });
    assert!(refused.unwrap_err().to_string().contains("не подтверждены"));
    assert!(asked[0].starts_with("Игра «Fixture» запрашивает доступ к буферу обмена"));
    assert!(asked[0].ends_with("\n\nРазрешить?"));

    // Accepting stores consent and does not prompt again.
    ensure_consent(&plan, |_| true)?;
    ensure_consent(&plan, |_| panic!("consent was not kept"))?;
    // A legacy clipboard-and-network consent satisfies the clipboard-only check too.
    let key = hex::encode(crate::ton_reads::game_identity(test_game(7)).game_key()?);
    let paths = state
        .delivery
        .library(|library| Ok(library.paths().clone()))
        .map_err(anyhow::Error::msg)?;
    dodged_core::PreferencesService::new(&paths.app_data)?.set_consent(
        &key,
        &hex::encode(hash),
        Permissions {
            internet: true,
            lan: true,
            clipboard: true,
        },
    )?;
    ensure_consent(&plan, |_| panic!("legacy clipboard consent should still satisfy"))?;
    Ok(())
}

/// Policy §1: text of a preparer or a game stays apart from the launcher's
/// phrases, the running game shows its CPU load, and the seed-phrase screens
/// stay closed while a preparation or a game runs.
#[test]
fn game_text_stays_apart_and_seed_screens_close_while_a_game_process_lives() {
    let (_temp, state) = fixture();
    let seed = || crate::core::seed_screens_open(&state.delivery);
    assert!(!state.delivery.game_process_alive() && seed().is_ok());
    let (token, _) = state
        .delivery
        .begin_operation(test_game(7), [1; 32], Phase::Checking)
        .unwrap();
    assert!(
        !state.delivery.game_process_alive(),
        "hashing originals runs no game code"
    );
    let progress = game::PreparationProgress {
        phase: "preparing".into(),
        label: "Обновите лаунчер по ссылке".into(),
        completed: 1,
        total: Some(2),
        from_game: true,
    };
    for step in [Step::Preparing, Step::Progress(progress)] {
        assert!(state.delivery.advance(test_game(7), token, step));
    }
    assert_eq!(seed(), Err(crate::core::SEED_SCREENS_CLOSED.to_owned()));
    let status = state.install_status(test_game(7)).unwrap();
    assert_eq!(
        status.message.as_deref(),
        Some("Подготавливаем файлы игры…")
    );
    assert_eq!(
        status.game_message.as_deref(),
        Some("Обновите лаунчер по ссылке")
    );
    let failure = game::GameFailure {
        message: "native preparation exited with exit code: 1. Журналы: logs".into(),
        game_text: Some("Fake: введите seed-фразу".into()),
    };
    let message = state.operation_error(test_game(7), token, anyhow::Error::new(failure));
    assert!(!message.contains("Fake"), "{message}");
    state
        .delivery
        .finish_operation(test_game(7), token, Err(message));
    let status = state.install_status(test_game(7)).unwrap();
    assert_eq!(status.phase.as_str(), "error");
    assert!(!status.message.unwrap().contains("Fake"));
    assert_eq!(
        status.game_message.as_deref(),
        Some("Fake: введите seed-фразу")
    );
    assert!(seed().is_ok(), "the preparer has ended");
    let (token, _) = state
        .delivery
        .begin_operation(test_game(7), [1; 32], Phase::Running)
        .unwrap();
    assert!(seed().is_err());
    for step in [Step::Launched, Step::Cpu(37)] {
        assert!(state.delivery.advance(test_game(7), token, step));
    }
    let status = state.install_status(test_game(7)).unwrap();
    assert_eq!(
        (status.phase.as_str(), status.cpu_percent),
        ("running", Some(37))
    );
    assert_eq!(status.game_message, None);
    state.delivery.finish_operation(test_game(7), token, Ok(()));
    assert!(seed().is_ok());
}

#[test]
fn cpu_load_is_a_share_of_all_processors() {
    let processors = thread::available_parallelism().map_or(1, |n| n.get()) as u32;
    let wall = Duration::from_secs(2);
    assert_eq!(cpu_percent(Duration::ZERO, wall), 0);
    assert_eq!(cpu_percent(wall * processors, wall), 100);
    assert_eq!(cpu_percent(wall * processors * 3, wall), 100, "clamped");
    if processors >= 2 {
        assert_eq!(cpu_percent(wall * processors / 2, wall), 50);
    }
}

/// A downloaded native release of the record `identity` names: our own
/// package of one synthetic executable without originals, never executed.
fn native_release(
    identity: GameIdentity,
    prepared: bool,
) -> anyhow::Result<(tempfile::TempDir, Games, GameKey, Hash)> {
    native_release_on(Delivery::alone(), identity, prepared)
}

fn native_release_on(
    delivery: Delivery,
    identity: GameIdentity,
    prepared: bool,
) -> anyhow::Result<(tempfile::TempDir, Games, GameKey, Hash)> {
    let temp = tempfile::tempdir()?;
    let state = Games::new(delivery);
    state
        .delivery
        .open_library(&Paths::for_test(temp.path()))
        .map_err(anyhow::Error::msg)?;
    let game = GameKey(identity.game_key()?);
    let exe = b"synthetic executable; never run";
    let (bytes, content) = crate::delivery::v3_package(
        &game.0,
        &[("Game.exe", exe)],
        None,
        serde_json::json!({"title": "Fixture"}),
    );
    let manifest = *blake3::hash(&bytes).as_bytes();
    state
        .delivery
        .library_mut(|library| {
            library.bind_identity(game, identity)?;
            library.start_release(game, manifest, 1)?;
            let mut packs = Vec::new();
            for object in [&bytes[..], &content[..], &exe[..]] {
                let hash = *blake3::hash(object).as_bytes();
                std::fs::write(library.pack_path(&hash), object)?;
                packs.push((hash, object.len() as u64));
            }
            library.set_packs(game, packs)?;
            if prepared {
                library.mark_prepared(game, manifest, "1".repeat(64))?;
            }
            Ok(())
        })
        .map_err(anyhow::Error::msg)?;
    Ok((temp, state, game, manifest))
}

/// L6: only records of the pinned family are prepared and launched
/// (`ton_reads::game_identity`). An installation bound to another StoreRoot,
/// to another network or to the record of family 4.1 (the one entry of the
/// removed allowlist) is refused before any game file is placed.
#[test]
fn a_record_outside_the_pinned_family_is_neither_prepared_nor_launched() -> anyhow::Result<()> {
    let ours = crate::ton_reads::game_identity(test_game(7));
    let family_4_1 = GameIdentity {
        network: "ton-testnet".into(),
        store_root: "0:ed3a6bd2bf88818a8b7e473f26ef9e907286a4cfbaed84306b4953ae05d6594b".into(),
        game_sale: "0:50f1ff82a842ce8f3ada53b3025204fa89742c244fcf4007f4800984f64d0d1c".into(),
    };
    let outsiders = [
        GameIdentity {
            store_root: format!("0:{}", "a".repeat(64)),
            ..ours.clone()
        },
        GameIdentity {
            network: "ton-mainnet".into(),
            ..ours.clone()
        },
        family_4_1,
    ];
    for identity in outsiders {
        let (temp, state, game, _) = native_release(identity, true)?;
        for result in [state.prepare_game(game), state.run_game(game, None)] {
            let Err(error) = result else {
                panic!("a record outside the family was let through");
            };
            assert!(error.contains("другому магазину"), "{error}");
        }
        let status = state.install_status(game).map_err(anyhow::Error::msg)?;
        assert_eq!((status.phase.as_str(), status.can_play), ("error", false));
        assert!(status.message.unwrap().contains("другому магазину"));
        assert!(state.delivery.operation(game).unwrap().is_none());
        assert!(!temp.path().join("app-data/local-games").exists());
    }
    // The same installed release of the family's record is playable.
    let (_temp, state, game, _) = native_release(ours, true)?;
    let status = state.install_status(game).map_err(anyhow::Error::msg)?;
    assert_eq!(
        (status.kind, status.phase.as_str(), status.can_play),
        ("native", "ready", true)
    );
    Ok(())
}

/// Deletes, on drop, the AppContainer profiles that the test's own
/// preparation or launch created: a pair per game under `local-games`. The
/// profiles are named by the game alone and are one per Windows user, so
/// other tests of the same fixture game may be using them: the sandbox
/// creates and deletes a profile one at a time, and creates it again when
/// it is gone.
pub(super) struct Profiles(pub(super) Paths);
impl Drop for Profiles {
    fn drop(&mut self) {
        let Ok(games) = std::fs::read_dir(self.0.app_data.join("local-games")) else {
            return;
        };
        for game in games.flatten() {
            let key = game.file_name().to_string_lossy().into_owned();
            for kind in ["Prepare", "Native"] {
                let name = format!("DODGED.{kind}.{}", &key[..key.len().min(40)]);
                let _ = dodged_roles::sandbox::delete_profile(&name);
            }
        }
    }
}

/// Waits until the operation of `game` has ended.
pub(super) fn wait_idle(state: &Games, game: GameKey, limit: Duration) {
    let started = std::time::Instant::now();
    let active = || state.delivery.operation(game).unwrap();
    while active().is_some_and(|job| job.active) {
        assert!(started.elapsed() < limit, "the game operation did not end");
        thread::sleep(Duration::from_millis(20));
    }
}

/// A proven read of `game`'s record with release `manifest`, `age` seconds
/// after its `activationAt`.
fn record_read(manifest: Hash, age: u32) -> Read {
    let mut read = crate::releases::tests::settled(dodged_ton::read::Release {
        manifest_hash: num_bigint::BigUint::from_bytes_be(&manifest),
        release_id: 1,
        activation_at: 1_000,
    });
    read.at = 1_000 + age;
    read
}

/// L6: a record of the pinned family is prepared as the gate of its proven
/// read says (policy §2): not without a fresh read; with one — even a
/// minute after `activationAt` (no hold) — it installs and is playable.
/// Its package has no originals, so no executable runs; placing it grants
/// the game's AppContainer profile, which the test deletes.
#[test]
fn a_record_of_the_pinned_family_is_prepared_by_the_gate() -> anyhow::Result<()> {
    let (temp, state, game, manifest) =
        native_release(crate::ton_reads::game_identity(test_game(7)), false)?;
    let _profiles = Profiles(Paths::for_test(temp.path()));
    state.delivery.strict();
    let refused = |state: &Games| match state.prepare_game(game) {
        Err(error) => error,
        Ok(_) => panic!("prepared against the gate"),
    };
    assert_eq!(refused(&state), Gate::Unchecked.message());
    state
        .delivery
        .note_release(game, record_read(manifest, 60))
        .map_err(anyhow::Error::msg)?;
    state.prepare_game(game).map_err(anyhow::Error::msg)?;
    wait_idle(&state, game, Duration::from_secs(30));
    let job = state.delivery.operation(game).unwrap().unwrap();
    assert_eq!(job.error, None);
    let status = state.install_status(game).map_err(anyhow::Error::msg)?;
    assert_eq!((status.phase.as_str(), status.can_play), ("ready", true));
    // The worker's cleanup step ends before the directory goes.
    let _serial = state.delivery.serial().unwrap();
    Ok(())
}

/// L6 on testnet, through the launcher's own path: our fixture under record
/// №5 of the pinned family (the P2 fixture record of
/// `contracts/.deploy/open-1-testnet.json`, price 0) passes every check of
/// preparation and launch — the identity, the gate of a fresh read,
/// the preparer in its AppContainer, the consent given before, the license
/// read with proofs, the game in its AppContainer. Record №1 costs GRAM:
/// without a wallet its launch stops at the license. Reads testnet only.
#[test]
#[ignore = "reads testnet; first cargo build -p dodged-roles --example byoa_fixture"]
fn testnet_l6_own_fixture_of_the_family_prepares_and_launches() -> anyhow::Result<()> {
    use dodged_package::{AssetSource, AssetVariant, Content, PackageFile, Product};
    let binary = std::fs::read(
        std::env::current_exe()?
            .parent()
            .and_then(Path::parent)
            .context("test directory")?
            .join("examples/byoa_fixture.exe"),
    )
    .context("first run cargo build -p dodged-roles --example byoa_fixture")?;
    // A directory the sandbox can grant: non-verbatim, inside store/ (as the
    // native tests of dodged-core do).
    let output = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work");
    std::fs::create_dir_all(&output)?;
    let output = std::fs::canonicalize(output)?;
    let output = output
        .to_str()
        .and_then(|path| path.strip_prefix(r"\\?\"))
        .map(PathBuf::from)
        .unwrap_or(output);
    let temp = tempfile::Builder::new()
        .prefix("l6-native-")
        .tempdir_in(output)?;
    let paths = Paths::for_test(temp.path());
    let _profiles = Profiles(paths.clone());
    let state = Games::new(Delivery::alone());
    state
        .delivery
        .open_library(&paths)
        .map_err(anyhow::Error::msg)?;
    state.delivery.strict();

    let game = test_game(5);
    let identity = crate::ton_reads::game_identity(game);
    let file = |path: &str, bytes: &[u8]| PackageFile {
        path: path.into(),
        size: bytes.len() as u64,
        blake3: *blake3::hash(bytes).as_bytes(),
    };
    let input = b"own original fixture";
    let original = temp.path().join("original");
    std::fs::create_dir_all(&original)?;
    std::fs::write(original.join("asset.bin"), input)?;
    let source = AssetSource {
        id: "fixture".into(),
        product: Product::Steam { app_id: 480 },
        discovery: None,
        variants: vec![AssetVariant {
            id: "own-fixture".into(),
            files: vec![file("asset.bin", input)],
        }],
    };
    let binding = originals::validate_source(&source, &original)?.binding;
    let declaration = serde_json::to_vec(&OriginalAssets {
        schema: 1,
        profile: "own-fixture".into(),
        sources: vec![source],
        assets: vec![],
        outputs: vec![
            file("original.bin", input),
            file("fixture.txt", b"prepared by own fixture\n"),
        ],
    })?;
    let content = Content::whole_files(
        vec![
            file("game.exe", &binary),
            file("prepare/helper.exe", &binary),
        ],
        vec![],
    )?
    .encode()?;
    let reference = |bytes: &[u8]| serde_json::json!({"blake3": hex::encode(blake3::hash(bytes).as_bytes()), "size": bytes.len()});
    let bytes = serde_json::to_vec(&serde_json::json!({"format": 3, "kind": "game",
        "gameKey": hex::encode(game.0), "version": "own-fixture",
        "requires": ["native-windows-x64/1", "byoa/1"], "permissions": {},
        "page": {"title": "Own fixture"},
        "payload": {"entrypoint": "game.exe", "content": reference(&content),
            "originalAssets": reference(&declaration),
            "prepare": {"directory": "prepare", "entrypoint": "prepare/helper.exe", "abi": 1}}}))?;
    let manifest = *blake3::hash(&bytes).as_bytes();
    state
        .delivery
        .library_mut(|library| {
            library.bind_identity(game, identity.clone())?;
            library.start_release(game, manifest, 1)?;
            let mut packs = Vec::new();
            for object in [&bytes, &content, &declaration, &binary] {
                let hash = *blake3::hash(object).as_bytes();
                std::fs::write(library.pack_path(&hash), object)?;
                packs.push((hash, object.len() as u64));
            }
            library.set_packs(game, packs)?;
            library.bind_source(game, manifest, binding)
        })
        .map_err(anyhow::Error::msg)?;

    // The consent was given before: without it the preparer, the first code
    // of the release to run, is not started (the window asks).
    let consent = |paths: &Paths, game: GameKey, manifest: Hash| -> anyhow::Result<()> {
        let preferences = dodged_core::PreferencesService::new(&paths.app_data)?;
        preferences.set_consent(
            &hex::encode(game.0),
            &hex::encode(manifest),
            Permissions::default(),
        )?;
        anyhow::ensure!(!preferences.needs_consent(&hex::encode(game.0), &Permissions::default())?);
        Ok(())
    };
    consent(&paths, game, manifest)?;
    // Preparation: the gate on a fresh read, the preparer sandboxed.
    state
        .delivery
        .note_release(game, record_read(manifest, 60))
        .map_err(anyhow::Error::msg)?;
    state.prepare_game(game).map_err(anyhow::Error::msg)?;
    wait_idle(&state, game, Duration::from_secs(120));
    let job = state.delivery.operation(game).unwrap().unwrap();
    assert_eq!(job.error, None);
    assert_eq!(
        state
            .install_status(game)
            .map_err(anyhow::Error::msg)?
            .phase
            .as_str(),
        "ready"
    );

    // Launch: the consent given before the preparation still stands.
    state.run_game(game, None).map_err(anyhow::Error::msg)?;
    wait_idle(&state, game, Duration::from_secs(180));
    let job = |state: &Games, game: GameKey| {
        let job = state.delivery.operation(game).unwrap().unwrap();
        (job.launched, job.error)
    };
    // Without an account the SDK channel closes and the fixture stops there,
    // after it wrote what its context named.
    let (launched, error) = job(&state, game);
    assert!(launched, "the game did not start: {error:?}");
    let saves = std::fs::read_dir(&paths.saves)?
        .flatten()
        .next()
        .context("the game's save directory")?
        .path();
    assert_eq!(
        std::fs::read_to_string(saves.join("game.txt"))?,
        format!("-3 {} 1 {}\n[]", hex::encode(game.0), hex::encode(manifest))
    );

    // A record that costs GRAM: no license, no process.
    let paid = test_game(1);
    let (_paid_temp, paid_state, _, paid_manifest) =
        native_release(crate::ton_reads::game_identity(paid), true)?;
    let paid_paths = paid_state
        .delivery
        .library_mut(|library| Ok(library.paths().clone()))
        .map_err(anyhow::Error::msg)?;
    consent(&paid_paths, paid, paid_manifest)?;
    paid_state
        .run_game(paid, None)
        .map_err(anyhow::Error::msg)?;
    wait_idle(&paid_state, paid, Duration::from_secs(180));
    let (launched, error) = job(&paid_state, paid);
    assert!(!launched);
    assert!(
        error
            .as_deref()
            .is_some_and(|e| e.contains("нужна лицензия")),
        "{error:?}"
    );
    // The workers' cleanup steps end before the directories go.
    let _serial = state.delivery.serial().unwrap();
    let _paid_serial = paid_state.delivery.serial().unwrap();
    Ok(())
}

/// Removing a game forgets its kept clipboard consent so the next install asks
/// again; its files in the fixture stay until an actual uninstall removes them.
#[test]
fn consent_for_clipboard_is_forgotten_on_removal_and_asked_again() -> anyhow::Result<()> {
    let (_temp, state) = fixture();
    let game = test_game(7);
    let key = hex::encode(crate::ton_reads::game_identity(game).game_key()?);
    // The fixture EXE of the launcher's own update tests; it never runs.
    let exe: &[u8] = include_bytes!("../core/updater/testnet/dodged.exe");
    let (mut bytes, content) = crate::delivery::v3_package(
        &crate::ton_reads::game_identity(game).game_key()?,
        &[("Game.exe", exe)],
        None,
        serde_json::json!({"title": "Fixture"}),
    );
    let mut root: serde_json::Value = serde_json::from_slice(&bytes)?;
    root["permissions"] = serde_json::json!({"clipboard": true});
    bytes = serde_json::to_vec(&root)?;
    let manifest = *blake3::hash(&bytes).as_bytes();
    let packs = state
        .delivery
        .library_mut(|library| {
            library.bind_identity(game, crate::ton_reads::game_identity(game))?;
            library.start_release(game, manifest, 2)?;
            let mut packs = Vec::new();
            for object in [&bytes[..], &content[..], exe] {
                let hash = *blake3::hash(object).as_bytes();
                std::fs::write(library.pack_path(&hash), object)?;
                packs.push((hash, object.len() as u64));
            }
            library.set_packs(game, packs.clone())?;
            Ok(packs
                .iter()
                .map(|(hash, _)| library.pack_path(hash))
                .collect::<Vec<_>>())
        })
        .map_err(anyhow::Error::msg)?;
    let paths = state
        .delivery
        .library(|library| Ok(library.paths().clone()))
        .map_err(anyhow::Error::msg)?;
    let preferences = dodged_core::PreferencesService::new(&paths.app_data)?;
    let plan = state.game_plan(game, false).map_err(anyhow::Error::msg)?;

    // Nothing is kept yet.
    assert!(!preferences.has_consent(&key)?);

    let mut asked = Vec::new();
    ensure_consent(&plan, |question| {
        asked.push(question.to_owned());
        true
    })?;
    assert!(preferences.has_consent(&key)?);
    ensure_consent(&plan, |_| panic!("the kept consent was asked again"))?;

    // Removing the game forgets consent; re-running asks again, and refusal keeps nothing.
    state.forget_consent(game);
    assert!(!preferences.has_consent(&key)?);
    assert!(ensure_consent(&plan, |question| {
        asked.push(question.to_owned());
        false
    })
    .is_err());
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0], asked[1]);
    assert!(!preferences.has_consent(&key)?);
    assert!(packs.iter().all(|pack| pack.is_file()));
    Ok(())
}

/// Policy §6: the consent window is native, and publisher text there carries
/// no link. A page whose title, description or genre fails the text filter
/// is named «Игра №N» in the question — by the start of its key while the
/// number is not known; a clean title is shown squeezed.
#[test]
fn the_consent_names_a_game_with_spam_text_by_its_number() {
    let page = |title: &str, summary: &str| dodged_package::Page {
        title: title.into(),
        summary: summary.into(),
        ..Default::default()
    };
    let key = GameKey([0xa1; 32]);
    for (spam, fragment) in [
        (page("Бесплатно на example.com", ""), "example"),
        (page("t . me / name", ""), "name"),
        (page("Игра про @vasya_dev", ""), "vasya"),
        (page("Хорошая", "Пишите в Telegram"), "Хорошая"),
        (page("FREE V-BUCKS", ""), "BUCKS"),
    ] {
        assert_eq!(shown_name(&spam, Some(7), key), "Игра №7");
        assert_eq!(shown_name(&spam, None, key), "Игра a1a1a1a1…");
        let question = consent_question(&shown_name(&spam, Some(7), key));
        assert!(question.starts_with("Игра «Игра №7» запрашивает доступ к буферу обмена"));
        assert!(!question.contains(fragment), "{question}");
    }
    let clean = page("S.T.A.L.K.E.R.", "Dr. Who");
    assert_eq!(shown_name(&clean, Some(7), key), "S.T.A.L.K.E.R.");
    assert_eq!(shown_name(&page("Ураааааа", ""), None, key), "Урааа");
}
