//! Automatic continuation uses the existing operation lifetime. All original
//! bytes below are ours; no executable runs.
use super::super::consent::*;
use super::super::plan::*;
use super::super::*;
use crate::delivery::{test_game, Delivery, InstallTrigger, Phase, Step};
use dodged_core::originals::{self, SourceBinding};
use dodged_core::Paths;
use dodged_package::Hash;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::time::Duration;

fn fixture(with_original: bool) -> anyhow::Result<(tempfile::TempDir, Games, Hash)> {
    fixture_of(with_original, false)
}

/// `preparer`: the release names a preparer (`payload.prepare`); its
/// declaration has no outputs, so the preparation never starts it.
fn fixture_of(
    with_original: bool,
    preparer: bool,
) -> anyhow::Result<(tempfile::TempDir, Games, Hash)> {
    fixture_on(Delivery::alone(), with_original, preparer)
}

/// For the test of the wiring in `main`: the games on `delivery`, with a
/// release of `test_game(7)` downloaded into its library and not prepared.
pub(crate) fn downloaded_release(delivery: Delivery) -> anyhow::Result<(tempfile::TempDir, Games)> {
    let (temp, games, _) = fixture_on(delivery, false, false)?;
    Ok((temp, games))
}

fn fixture_on(
    delivery: Delivery,
    with_original: bool,
    preparer: bool,
) -> anyhow::Result<(tempfile::TempDir, Games, Hash)> {
    let temp = tempfile::tempdir()?;
    let state = Games::new(delivery);
    state
        .delivery
        .open_library(&Paths::for_test(temp.path()))
        .map_err(anyhow::Error::msg)?;
    let own_bytes = b"synthetic executable; not executed";
    let own_hash = *blake3::hash(own_bytes).as_bytes();
    let source_bytes = b"synthetic original input";
    std::fs::create_dir_all(temp.path().join("original"))?;
    std::fs::write(temp.path().join("original/input.bin"), source_bytes)?;
    let declaration = serde_json::to_vec(&json!({"schema":1,"profile":"fixture","sources":[{
        "id":"original","product":{"provider":"steam","appId":7},"variants":[{
            "id":"fixture","files":[{"path":"input.bin","size":source_bytes.len(),
                "blake3":blake3::hash(source_bytes).to_hex().to_string()}]
        }]
    }]}))?;
    let declaration_hash = *blake3::hash(&declaration).as_bytes();
    let mut page = json!({"title": "Fixture"});
    if with_original {
        page["attribution"] = json!({"independentProject":true,"sources":[{
            "source":"original","title":"Original fixture","studio":"Own fixture studio"}]});
    }
    let own: &[u8] = own_bytes;
    let mut files = vec![("Game.exe", own)];
    if preparer {
        files.push(("prepare/helper.exe", own));
    }
    let (mut bytes, content) = crate::delivery::v3_package(
        &crate::ton_reads::game_identity(test_game(7)).game_key()?,
        &files,
        with_original.then_some(declaration.as_slice()),
        page,
    );
    if preparer {
        let mut root: serde_json::Value = serde_json::from_slice(&bytes)?;
        root["permissions"] = json!({"clipboard": true});
        root["payload"]["prepare"] =
            json!({"directory": "prepare", "entrypoint": "prepare/helper.exe", "abi": 1});
        bytes = serde_json::to_vec(&root)?;
    }
    let manifest = *blake3::hash(&bytes).as_bytes();
    let content_hash = *blake3::hash(&content).as_bytes();
    state
        .delivery
        .library_mut(|library| {
            library.bind_identity(test_game(7), crate::ton_reads::game_identity(test_game(7)))?;
            library.start_release(test_game(7), manifest, 1)?;
            let mut objects = vec![
                (manifest, bytes.len() as u64),
                (content_hash, content.len() as u64),
                (own_hash, own_bytes.len() as u64),
            ];
            std::fs::write(library.pack_path(&manifest), &bytes)?;
            std::fs::write(library.pack_path(&content_hash), &content)?;
            std::fs::write(library.pack_path(&own_hash), own_bytes)?;
            if with_original {
                std::fs::write(library.pack_path(&declaration_hash), &declaration)?;
                objects.push((declaration_hash, declaration.len() as u64));
            }
            library.set_packs(test_game(7), objects)
        })
        .map_err(anyhow::Error::msg)?;
    Ok((temp, state, manifest))
}

fn validated_binding(temp: &tempfile::TempDir, plan: &Plan) -> anyhow::Result<SourceBinding> {
    Ok(originals::validate_source(
        &plan.assets.as_ref().unwrap().sources[0],
        &temp.path().join("original"),
    )?
    .binding)
}

#[test]
fn installed_release_remains_eligible_for_explicit_integrity_check() -> anyhow::Result<()> {
    let (temp, state, manifest) = fixture(true)?;
    let plan = state.game_plan(test_game(7), false).unwrap();
    let binding = validated_binding(&temp, &plan)?;
    state
        .delivery
        .library_mut(|library| {
            library.bind_source(test_game(7), manifest, binding)?;
            library.mark_prepared(test_game(7), manifest, "1".repeat(64))
        })
        .map_err(anyhow::Error::msg)?;
    let plan = state.game_plan(test_game(7), false).unwrap();
    assert!(plan.release.installed);
    assert!(local_preparation_ready(&plan));
    Ok(())
}

#[test]
fn a_launch_failure_is_reported_separately_and_keeps_the_installation() -> anyhow::Result<()> {
    let (_temp, state, manifest) = fixture(false)?;
    state
        .delivery
        .library_mut(|library| library.mark_prepared(test_game(7), manifest, "1".repeat(64)))
        .map_err(anyhow::Error::msg)?;
    let (token, _) = state
        .delivery
        .begin_operation(test_game(7), manifest, Phase::Running)
        .unwrap();
    state
        .delivery
        .finish_operation(test_game(7), token, Err("game exited: 0xc0000005".into()));
    let status = state.install_status(test_game(7)).unwrap();
    assert_eq!(status.phase.as_str(), "launchError");
    assert_eq!(status.message.as_deref(), Some("game exited: 0xc0000005"));
    assert!(!status.running);
    assert!(
        state
            .game_plan(test_game(7), true)
            .unwrap()
            .release
            .installed
    );
    Ok(())
}

#[test]
fn launch_checks_stay_visible_and_cancellable_until_the_process_is_created() -> anyhow::Result<()> {
    let (_temp, state, manifest) = fixture(false)?;
    let (token, cancel) = state
        .delivery
        .begin_operation(test_game(7), manifest, Phase::Running)
        .unwrap();
    let checking = state.install_status(test_game(7)).unwrap();
    assert_eq!(checking.phase.as_str(), "launching");
    assert!(checking.running);
    assert!(state.delivery.native_game_running());
    assert_eq!(
        checking.message.as_deref(),
        Some("Проверяем файлы и запускаем игру…")
    );
    assert!(state.delivery.advance(test_game(7), token, Step::Launched));
    assert_eq!(
        state.install_status(test_game(7)).unwrap().phase.as_str(),
        "running"
    );
    cancel.store(true, Ordering::Release);
    state.delivery.finish_operation(test_game(7), token, Ok(()));
    assert!(!state.install_status(test_game(7)).unwrap().running);
    Ok(())
}

#[test]
fn failure_of_the_active_game_is_visible_while_an_update_is_pending() -> anyhow::Result<()> {
    let (_temp, state, active, _) = active_with_candidate()?;
    let (token, _) = state
        .delivery
        .begin_operation(test_game(7), active, Phase::Running)
        .unwrap();
    state
        .delivery
        .finish_operation(test_game(7), token, Err("active game crashed".into()));
    let status = state.install_status(test_game(7)).unwrap();
    assert_eq!(status.phase.as_str(), "launchError");
    assert_eq!(status.message.as_deref(), Some("active game crashed"));
    assert!(status.has_update);
    Ok(())
}

fn active_with_candidate() -> anyhow::Result<(tempfile::TempDir, Games, Hash, Hash)> {
    let (temp, state, active) = fixture(false)?;
    let candidate = state
        .delivery
        .library_mut(|library| {
            library.mark_prepared(test_game(7), active, "1".repeat(64))?;
            let mut bytes: serde_json::Value =
                serde_json::from_slice(&std::fs::read(library.pack_path(&active))?)?;
            bytes["version"] = json!("next-fixture");
            let bytes = serde_json::to_vec(&bytes)?;
            let hash = *blake3::hash(&bytes).as_bytes();
            let mut packs = library.releases()[&test_game(7)].packs.clone();
            packs.retain(|(root, _)| root != &active);
            packs.push((hash, bytes.len() as u64));
            std::fs::write(library.pack_path(&hash), bytes)?;
            library.start_release(test_game(7), hash, 2)?;
            library.set_packs(test_game(7), packs)?;
            Ok(hash)
        })
        .map_err(anyhow::Error::msg)?;
    Ok((temp, state, active, candidate))
}

#[test]
fn playing_active_release_does_not_forget_cancelled_candidate_install() -> anyhow::Result<()> {
    let (_temp, state, active, _) = active_with_candidate()?;
    let (_, preparing, _) = state
        .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
        .unwrap()
        .unwrap();
    state
        .delivery
        .invalidate_game_operation(test_game(7))
        .unwrap();
    state
        .delivery
        .finish_operation(test_game(7), preparing, Ok(()));
    let (running, _) = state
        .delivery
        .begin_operation(test_game(7), active, Phase::Running)
        .unwrap();
    state
        .delivery
        .finish_operation(test_game(7), running, Ok(()));
    assert!(state
        .reserve_local_install(test_game(7), InstallTrigger::Idle)
        .unwrap()
        .is_none());
    assert!(state
        .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
        .unwrap()
        .is_none());
    assert!(state
        .reserve_local_install(test_game(7), InstallTrigger::Requested)
        .unwrap()
        .is_some());
    Ok(())
}

#[test]
fn game_exit_after_restart_does_not_start_a_previously_downloaded_candidate() -> anyhow::Result<()>
{
    let (temp, state, active, _) = active_with_candidate()?;
    drop(state);
    let resumed = Games::new(Delivery::alone());
    resumed
        .delivery
        .open_library(&Paths::for_test(temp.path()))
        .map_err(anyhow::Error::msg)?;
    let (running, _) = resumed
        .delivery
        .begin_operation(test_game(7), active, Phase::Running)
        .unwrap();
    resumed
        .delivery
        .finish_operation(test_game(7), running, Ok(()));
    assert!(resumed
        .reserve_local_install(test_game(7), InstallTrigger::Idle)
        .unwrap()
        .is_none());
    assert!(!resumed.delivery.intends(test_game(7)));
    Ok(())
}

#[test]
fn completed_download_waits_for_game_exit_and_queued_install_can_be_cancelled() -> anyhow::Result<()>
{
    for cancel in [false, true] {
        let (_temp, state, active, candidate) = active_with_candidate()?;
        let (running, running_cancel) = state
            .delivery
            .begin_operation(test_game(7), active, Phase::Running)
            .unwrap();
        assert!(state
            .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
            .unwrap()
            .is_none());
        if cancel {
            state
                .delivery
                .invalidate_game_operation(test_game(7))
                .unwrap();
        }
        assert!(!running_cancel.load(Ordering::Acquire));
        state
            .delivery
            .finish_operation(test_game(7), running, Ok(()));
        let next = state
            .reserve_local_install(test_game(7), InstallTrigger::Idle)
            .unwrap();
        assert_eq!(next.is_none(), cancel);
        if let Some((plan, _, _)) = next {
            assert_eq!(plan.release.manifest, candidate);
        }
    }
    Ok(())
}

#[test]
fn download_completion_reserves_once_and_cancel_waits_for_explicit_retry() -> anyhow::Result<()> {
    let (_temp, state, manifest) = fixture(false)?;
    let missing = state
        .delivery
        .library_mut(|library| {
            let (hash, _) = library.chain(test_game(7)).unwrap().packs[1];
            Ok(library.pack_path(&hash))
        })
        .map_err(anyhow::Error::msg)?;
    let bytes = std::fs::read(&missing)?;
    std::fs::remove_file(&missing)?;
    assert!(state
        .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
        .unwrap()
        .is_none());
    assert!(state.delivery.operation(test_game(7)).unwrap().is_none());
    std::fs::write(missing, bytes)?;
    let (_, token, cancel) = state
        .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
        .unwrap()
        .unwrap();
    assert!(state
        .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
        .unwrap()
        .is_none());
    state
        .delivery
        .invalidate_game_operation(test_game(7))
        .unwrap();
    state.delivery.finish_operation(test_game(7), token, Ok(()));
    assert!(cancel.load(Ordering::Acquire));
    // A background page/update check uses false and must not resurrect it.
    assert!(state
        .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
        .unwrap()
        .is_none());
    let (_, next, _) = state
        .reserve_local_install(test_game(7), InstallTrigger::Requested)
        .unwrap()
        .unwrap();
    assert_ne!(next, token);
    assert!(state
        .delivery
        .operation_current(test_game(7), next, manifest)
        .is_ok());
    Ok(())
}

#[test]
fn a_failed_local_attempt_does_not_loop_on_duplicate_completion() -> anyhow::Result<()> {
    let (_temp, state, _) = fixture(false)?;
    let (_, token, _) = state
        .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
        .unwrap()
        .unwrap();
    state
        .delivery
        .finish_operation(test_game(7), token, Err("own fixture failure".into()));
    assert!(state
        .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
        .unwrap()
        .is_none());
    assert!(state
        .reserve_local_install(test_game(7), InstallTrigger::Requested)
        .unwrap()
        .is_some());
    Ok(())
}

#[test]
fn cancelling_handoff_consumes_local_intent_and_explicit_partial_retry_restores_it(
) -> anyhow::Result<()> {
    let (_temp, state, manifest) = fixture(false)?;
    let pack = state
        .delivery
        .library_mut(|library| {
            Ok(library.pack_path(&library.chain(test_game(7)).unwrap().packs[1].0))
        })
        .map_err(anyhow::Error::msg)?;
    let bytes = std::fs::read(&pack)?;
    std::fs::remove_file(&pack)?;
    state
        .delivery
        .install_due(test_game(7), manifest, InstallTrigger::Downloaded)
        .unwrap();
    state
        .delivery
        .invalidate_game_operation(test_game(7))
        .unwrap();
    std::fs::write(&pack, &bytes)?;
    assert!(state
        .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
        .unwrap()
        .is_none());
    std::fs::remove_file(&pack)?;
    assert!(state
        .reserve_local_install(test_game(7), InstallTrigger::Requested)
        .unwrap()
        .is_none());
    std::fs::write(&pack, bytes)?;
    assert!(state
        .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
        .unwrap()
        .is_some());
    Ok(())
}

#[test]
fn removal_epoch_rejects_late_completion_even_when_manifest_is_identical() -> anyhow::Result<()> {
    let (_temp, state, manifest) = fixture(false)?;
    let (_, old, _) = state
        .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
        .unwrap()
        .unwrap();
    state.delivery.bump_removal(test_game(7));
    assert!(state
        .delivery
        .operation_current(test_game(7), old, manifest)
        .is_err());
    state.delivery.finish_operation(test_game(7), old, Ok(()));
    let (_, next, _) = state
        .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
        .unwrap()
        .unwrap();
    assert_ne!(old, next);
    assert!(state
        .delivery
        .operation_current(test_game(7), next, manifest)
        .is_ok());
    Ok(())
}

#[test]
fn missing_original_waits_for_selection_and_forgets_the_stale_path() -> anyhow::Result<()> {
    let (temp, state, manifest) = fixture(true)?;
    let plan = state.game_plan(test_game(7), false).unwrap();
    let binding = validated_binding(&temp, &plan)?;
    state
        .delivery
        .library_mut(|library| library.bind_source(test_game(7), manifest, binding))
        .map_err(anyhow::Error::msg)?;
    let (_, token, cancel) = state
        .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
        .unwrap()
        .unwrap();
    state
        .complete_source_check(
            test_game(7),
            manifest,
            token,
            &cancel,
            SourceResolution {
                declared: vec!["original".into()],
                bindings: vec![],
                missing: vec!["original".into()],
            },
        )
        .unwrap();
    state.delivery.finish_operation(test_game(7), token, Ok(()));
    let plan = state.game_plan(test_game(7), false).unwrap();
    assert!(plan.bindings.is_empty());
    assert!(!local_preparation_ready(&plan));
    assert!(state.install_status(test_game(7)).unwrap().sources[0]
        .root
        .is_none());
    assert!(state
        .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
        .unwrap()
        .is_none());
    Ok(())
}

/// A complete selection is kept; the preparation itself still waits for the
/// release gate (here: no fresh proven read of the record).
#[test]
fn source_selection_advances_only_when_complete() -> anyhow::Result<()> {
    let (temp, state, manifest) = fixture(true)?;
    let (plan, token, cancel) = state
        .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
        .unwrap()
        .unwrap();
    assert!(!local_preparation_ready(&plan));
    let binding = validated_binding(&temp, &plan)?;
    state.delivery.strict();
    state
        .complete_source_check(
            test_game(7),
            manifest,
            token,
            &cancel,
            SourceResolution {
                declared: vec!["original".into()],
                bindings: vec![binding],
                missing: vec![],
            },
        )
        .unwrap();
    let plan = state.game_plan(test_game(7), false).unwrap();
    assert!(local_preparation_ready(&plan));
    assert!(!plan.release.installed);
    assert!(plan.release.preparation.is_none());
    assert_eq!(
        state
            .delivery
            .operation(test_game(7))
            .unwrap()
            .unwrap()
            .phase,
        Phase::Checking
    );
    assert_eq!(
        state.install_status(test_game(7)).unwrap().sources[0].product,
        "Original fixture"
    );
    Ok(())
}

#[test]
fn cancelled_source_check_never_commits_its_binding_or_starts_preparation() -> anyhow::Result<()> {
    let (temp, state, manifest) = fixture(true)?;
    let (plan, token, cancel) = state
        .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
        .unwrap()
        .unwrap();
    let binding = validated_binding(&temp, &plan)?;
    state
        .delivery
        .invalidate_game_operation(test_game(7))
        .unwrap();
    assert!(state
        .complete_source_check(
            test_game(7),
            manifest,
            token,
            &cancel,
            SourceResolution {
                declared: vec!["original".into()],
                bindings: vec![binding],
                missing: vec![]
            }
        )
        .is_err());
    let plan = state.game_plan(test_game(7), false).unwrap();
    assert!(plan.bindings.is_empty());
    assert!(plan.release.preparation.is_none());
    Ok(())
}

/// Policy §1: the player agrees before any code of a release runs, its
/// preparer too. The preparation that follows a download by itself shows no
/// window: it stops before the preparer, and the status names the button.
#[test]
fn an_automatic_preparation_waits_for_the_consent_before_the_preparer() -> anyhow::Result<()> {
    let (temp, state, manifest) = fixture_of(true, true)?;
    crate::core::TEST_ANSWER.set(Some(Box::new(|_| panic!("a window nobody asked for"))));
    let (plan, token, cancel) = state
        .reserve_local_install(test_game(7), InstallTrigger::Downloaded)
        .unwrap()
        .unwrap();
    let binding = validated_binding(&temp, &plan)?;
    state
        .complete_source_check(
            test_game(7),
            manifest,
            token,
            &cancel,
            SourceResolution {
                declared: vec!["original".into()],
                bindings: vec![binding],
                missing: vec![],
            },
        )
        .unwrap();
    // The originals are bound and the release may be enabled (the test Book
    // is lenient): only the missing consent keeps the preparation back.
    assert_eq!(
        state
            .delivery
            .operation(test_game(7))
            .unwrap()
            .unwrap()
            .phase,
        Phase::Checking
    );
    state.delivery.finish_operation(test_game(7), token, Ok(()));
    let plan = state.game_plan(test_game(7), false).unwrap();
    assert!(local_preparation_ready(&plan) && !plan.release.installed);
    assert!(preparer_awaits_consent(&plan)?);
    let status = state.install_status(test_game(7)).unwrap();
    assert_eq!(
        (status.phase.as_str(), status.message.as_deref()),
        ("readyToPrepare", Some(CONSENT_BEFORE_PREPARER))
    );
    assert!(
        !temp.path().join("app-data/local-games").exists(),
        "no file of the release was placed"
    );
    Ok(())
}

/// The window of «Подготовить игру» holds nothing back: a game removed
/// while it is open (its consent forgotten) keeps no consent from the «Да»
/// that comes after, so a new install asks again.
#[test]
fn a_consent_given_after_the_game_was_removed_is_not_kept() -> anyhow::Result<()> {
    let (_temp, state, _manifest) = fixture_of(true, true)?;
    let game = test_game(7);
    let plan = state.game_plan(game, false).unwrap();
    let removing = state.clone();
    crate::core::TEST_ANSWER.set(Some(Box::new(move |_| {
        removing
            .delivery
            .library_mut(|library| library.remove_release(game))
            .unwrap();
        removing.forget_consent(game);
        Some(())
    })));
    assert!(state.prepare_game(game).is_err());
    assert!(preparer_awaits_consent(&plan)?);
    Ok(())
}

/// The other path: «Подготовить игру» asks with the policy's texts. «Нет»
/// starts nothing and keeps nothing; after «Да» the consent is kept and the
/// preparation runs to the end (placing the files grants the game's
/// AppContainer profile, which the test deletes).
#[test]
fn the_prepare_button_asks_for_the_consent_before_the_preparer() -> anyhow::Result<()> {
    let (temp, state, manifest) = fixture_of(true, true)?;
    let _profiles = super::Profiles(Paths::for_test(temp.path()));
    let game = test_game(7);
    let plan = state.game_plan(game, false).unwrap();
    let binding = validated_binding(&temp, &plan)?;
    state
        .delivery
        .library_mut(|library| library.bind_source(game, manifest, binding))
        .map_err(anyhow::Error::msg)?;
    crate::core::TEST_ANSWER.set(Some(Box::new(|_| None)));
    let Err(refused) = state.prepare_game(game) else {
        panic!("prepared without the consent");
    };
    assert!(refused.contains("не подтверждены"), "{refused}");
    assert!(state.delivery.operation(test_game(7)).unwrap().is_none());
    assert!(preparer_awaits_consent(&plan)?);
    crate::core::TEST_ANSWER.set(Some(Box::new(|question| {
        let policy = question.starts_with("Игра «Fixture» запрашивает доступ к буферу обмена")
            && question.ends_with("\n\nРазрешить?");
        policy.then(Default::default)
    })));
    state.prepare_game(game).map_err(anyhow::Error::msg)?;
    super::wait_idle(&state, game, Duration::from_secs(30));
    assert_eq!(
        state
            .delivery
            .operation(test_game(7))
            .unwrap()
            .unwrap()
            .error,
        None
    );
    assert!(!preparer_awaits_consent(&plan)?);
    let status = state.install_status(game).map_err(anyhow::Error::msg)?;
    assert_eq!((status.phase.as_str(), status.can_play), ("ready", true));
    // The worker's cleanup step ends before the directory goes.
    let _serial = state.delivery.serial().unwrap();
    Ok(())
}

/// Owner's decision 11.11, policy §2: the installed release runs after a
/// newer one appeared. The page only offers the newer release — with no
/// button when the record is frozen — and nothing of it is downloaded.
#[test]
fn the_installed_release_runs_while_a_newer_one_is_only_offered() -> anyhow::Result<()> {
    let (_temp, state, active) = fixture(false)?;
    let game = test_game(7);
    state
        .delivery
        .library_mut(|library| library.mark_prepared(game, active, "1".repeat(64)))
        .map_err(anyhow::Error::msg)?;
    state.delivery.strict();
    for frozen in [false, true] {
        let mut read = crate::releases::tests::settled(dodged_ton::read::Release {
            manifest_hash: num_bigint::BigUint::from_bytes_be(&[9; 32]),
            release_id: 5,
            activation_at: 1_000,
        });
        read.record.frozen = frozen;
        state
            .delivery
            .check_release(game, |_| Ok(read))
            .map_err(anyhow::Error::msg)?;
        let status = state.install_status(game).map_err(anyhow::Error::msg)?;
        assert_eq!(
            (status.phase.as_str(), status.can_play, status.has_update),
            ("ready", true, false)
        );
        let offer = status.update.expect("the newer release is offered");
        assert_eq!((offer.release_id, offer.published_at), (5, 1_000));
        assert_eq!(offer.gate == Gate::Frozen, frozen);
        // The launch asks nothing of the record's current release.
        assert_eq!(state.delivery.candidate_gate(game, &active), Gate::Enable);
        let (token, _) = state
            .delivery
            .begin_operation(game, active, Phase::Running)
            .unwrap();
        state.delivery.finish_operation(game, token, Ok(()));
    }
    let untouched = state.delivery.library(|library| {
        Ok(library.updates().is_empty() && library.releases()[&game].manifest == active)
    });
    assert!(untouched.unwrap());
    Ok(())
}

#[test]
fn launch_is_blocked_during_verification_installation_and_active_update() -> anyhow::Result<()> {
    let (_temp, state, active) = fixture(false)?;
    let game = test_game(7);
    state
        .delivery
        .library_mut(|library| library.mark_prepared(game, active, "1".repeat(64)))
        .map_err(anyhow::Error::msg)?;

    let ready = state.install_status(game).map_err(anyhow::Error::msg)?;
    assert_eq!((ready.phase.as_str(), ready.can_play), ("ready", true));

    // Pending post-handoff install blocks launch and flips `can_play` false.
    state.delivery.mark_install_pending(game, active);
    let pending = state.install_status(game).map_err(anyhow::Error::msg)?;
    assert!(!pending.can_play);
    let err = state.run_game(game, None).err().expect("pending install blocks launch");
    assert!(err.contains("Дождитесь"), "{err}");
    state.delivery.clear_install_pending(game, active);

    // Active Checking / Preparing operation blocks launch.
    let (token, _) = state
        .delivery
        .begin_operation(game, active, Phase::Checking)
        .map_err(anyhow::Error::msg)?;
    let checking = state.install_status(game).map_err(anyhow::Error::msg)?;
    assert!(!checking.can_play);
    assert!(state.run_game(game, None).is_err());
    state.delivery.finish_operation(game, token, Ok(()));

    // Started update in library blocks launch of the old release until update finishes.
    state
        .delivery
        .library_mut(|library| library.start_release(game, [9; 32], 2))
        .map_err(anyhow::Error::msg)?;
    let updating = state.install_status(game).map_err(anyhow::Error::msg)?;
    assert!(updating.has_update && !updating.can_play);
    let err = state.run_game(game, None).err().expect("active update blocks launch");
    assert!(err.contains("обновления"), "{err}");
    Ok(())
}

#[test]
fn preparer_without_clipboard_permission_does_not_block_on_consent() -> anyhow::Result<()> {
    let (_temp, state, manifest) = fixture(true)?;
    let game = test_game(7);
    let mut plan = state.game_plan(game, false).unwrap();
    if let dodged_package::Payload::Game(ref mut game_payload) =
        std::sync::Arc::make_mut(&mut plan.descriptor).manifest.payload
    {
        game_payload.prepare = Some(dodged_package::Prepare {
            directory: "prepare".into(),
            entrypoint: "prepare/helper.exe".into(),
            abi: 1,
        });
    }
    assert!(!plan.descriptor.manifest.permissions.clipboard);
    assert!(!preparer_awaits_consent(&plan)?);
    ensure_consent(&plan, |_| panic!("unexpected consent prompt without clipboard"))?;
    let _ = manifest;
    Ok(())
}

#[test]
fn pending_prepare_is_cleared_when_gate_freezes_or_plan_fails() -> anyhow::Result<()> {
    // 1. Gate::Frozen clears `pending_prepare` when `may_prepare` skips the candidate.
    let (_frozen_temp, frozen_state, frozen_manifest) = fixture(false)?;
    let frozen_game = test_game(7);
    let mut read = crate::releases::tests::settled(dodged_ton::read::Release {
        manifest_hash: num_bigint::BigUint::from_bytes_be(&frozen_manifest),
        release_id: 2,
        activation_at: 1_000,
    });
    read.record.frozen = true;
    frozen_state.delivery.strict();
    frozen_state
        .delivery
        .check_release(frozen_game, |_| Ok(read))
        .map_err(anyhow::Error::msg)?;
    frozen_state
        .delivery
        .mark_install_pending(frozen_game, frozen_manifest);
    assert!(frozen_state.delivery.is_install_pending(frozen_game));
    frozen_state.may_prepare(frozen_game);
    assert!(!frozen_state.delivery.is_install_pending(frozen_game));

    // 2. A corrupt manifest causing `game_plan` to fail also clears `pending_prepare`.
    let (_plan_temp, plan_state, bad_manifest) = fixture(false)?;
    let bad_game = test_game(7);
    plan_state
        .delivery
        .library_mut(|library| {
            std::fs::write(library.pack_path(&bad_manifest), b"corrupt manifest")?;
            Ok(())
        })
        .map_err(anyhow::Error::msg)?;
    plan_state
        .delivery
        .mark_install_pending(bad_game, bad_manifest);
    assert!(plan_state.delivery.is_install_pending(bad_game));
    assert!(plan_state
        .reserve_local_install(bad_game, InstallTrigger::Downloaded)
        .is_err());
    assert!(!plan_state.delivery.is_install_pending(bad_game));
    Ok(())
}
