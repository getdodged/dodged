//! «Обновлять лаунчер автоматически»: off by default; when opted in, the own
//! record's offered release (past the 24-hour hold) is staged without the
//! window and switched at exit only while every fail-closed check still holds.

use super::*;

/// A stand with the setting `on` whose own record's release (past its 24h hold)
/// a pass has offered; every native window would answer «Нет».
fn offered(on: bool) -> (Stand, Hash) {
    let s = stand();
    s.updater.set_auto(on);
    let manifest = release(&s.objects(), R, FIXTURE_EXE, "0.0.2", "launcher");
    s.publish(R, 4, manifest, 1, HOLD);
    s.updater.check();
    (s, manifest)
}

/// On: staged without the window, journaled, tried once; at the exit it
/// takes the place of the running version, on trial.
#[test]
fn on_the_own_offered_release_is_staged_without_the_window() -> Result<()> {
    let (s, manifest) = offered(true);
    assert!(s.updater.install_by_itself()?);
    let staged = s.install().staged().cloned().context("staged")?;
    assert_eq!(
        (staged.record, staged.manifest.clone()),
        (Some(R), hex::encode(manifest))
    );
    let journal = Journal::open(&s.dir.path().join("state"))?;
    assert!(journal.entry(&hex::encode(manifest)).is_some());
    s.updater.check();
    assert!(matches!(s.updater.status(), Status::Ready { .. }));
    assert!(!s.updater.install_by_itself()?, "not again");
    s.updater.switch_at_exit();
    let install = s.install();
    assert_eq!(install.current().manifest, hex::encode(manifest));
    assert!(install.trial().is_some());
    Ok(())
}

/// Off (the default): only the button and the native window install.
#[test]
fn off_nothing_is_installed_without_the_window() -> Result<()> {
    let (s, _) = offered(false);
    assert!(!s.updater.install_by_itself()?);
    assert!(s.install().staged().is_none());
    assert_eq!(s.updater.status(), Status::Offered { installable: true });
    Ok(())
}

/// While the alarm «Издатель записи сменился» is up (even after A→X→A restores
/// the embedded keys), auto-install and switch-at-exit stay blocked.
#[test]
fn on_nothing_is_installed_by_itself_under_the_alarm() -> Result<()> {
    let s = stand();
    let v1 = step_release(&s.objects(), R, "0.0.1", None, SOURCES_1);
    s.run(R, v1, 1)?;
    s.updater.set_auto(true);
    let v2 = step_release(&s.objects(), R, "0.0.2", Some(v1), SOURCES_2);
    s.publish(R, 4, v2, 2, HOLD);
    // Transiently observe another publisher key (A -> X -> A).
    s.records.lock().unwrap().get_mut(&R).unwrap().record.keys.publisher = key_of(9);
    s.updater.check();
    assert_eq!(s.updater.versions().versions[0].offer, Some(Offer::KeysChanged));
    s.records.lock().unwrap().get_mut(&R).unwrap().record.keys.publisher = key_of(1);
    s.updater.check();
    assert!(s.updater.view().publisher_changed.is_some());
    assert_eq!(s.updater.versions().versions[0].offer, Some(Offer::Offered));
    assert!(!s.updater.install_by_itself()?);
    assert!(s.install().staged().is_none());
    Ok(())
}

/// `switch_at_exit` fails closed when the staged release is frozen, has a
/// local build mismatch, or when the last pass is no longer fresh.
#[test]
fn switch_at_exit_refuses_frozen_or_mismatched_staged_release() -> Result<()> {
    let (s, manifest) = offered(true);
    assert!(s.updater.install_by_itself()?);
    s.updater.check();
    assert!(matches!(s.updater.status(), Status::Ready { .. }));

    // A local build mismatch recorded after staging blocks switch_at_exit.
    let wrong: [(&str, &[u8]); 1] = [("bin/dodged.exe", b"not this exe")];
    let built = folder(&s.dir.path().join("built"), &wrong);
    assert!(!s.updater.compare_build(manifest, &built)?.matched);
    s.updater.switch_at_exit();
    assert_ne!(
        s.install().current().manifest,
        hex::encode(manifest),
        "mismatched build must not switch at exit"
    );

    // Fix local build, then freeze the record: check() drops Ready -> no switch.
    std::fs::write(built.join("bin/dodged.exe"), FIXTURE_EXE)?;
    assert!(s.updater.compare_build(manifest, &built)?.matched);
    s.freeze(R, true);
    s.updater.check();
    assert!(!matches!(s.updater.status(), Status::Ready { .. }));
    s.updater.switch_at_exit();
    assert_ne!(
        s.install().current().manifest,
        hex::encode(manifest),
        "frozen record must not switch at exit"
    );

    // Unfreeze: next check restores Ready, and switch_at_exit succeeds.
    s.freeze(R, false);
    s.updater.check();
    assert!(matches!(s.updater.status(), Status::Ready { .. }));
    s.updater.switch_at_exit();
    assert_eq!(s.install().current().manifest, hex::encode(manifest));
    Ok(())
}

/// When automatic updates are enabled and a canonical release is staged
/// (`Status::Ready`), `should_auto_restart` is true and the `on_ready` hook
/// fires; turning auto-update off or raising the publisher-change alarm keeps
/// auto-restart blocked.
#[test]
fn auto_update_triggers_on_ready_when_staged_and_not_under_alarm() -> Result<()> {
    let (s, _manifest) = offered(true);
    let fired = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = fired.clone();
    s.updater.on_ready(move || {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
    assert!(!s.updater.should_auto_restart(), "not staged yet");
    assert!(s.updater.install_by_itself()?);
    s.updater.check();
    assert!(s.updater.should_auto_restart());
    s.updater.trigger_ready();
    assert_eq!(fired.load(std::sync::atomic::Ordering::SeqCst), 1);
    // Turning auto-update off disables automatic restart.
    s.updater.set_auto(false);
    assert!(!s.updater.should_auto_restart());
    s.updater.set_auto(true);
    assert!(s.updater.should_auto_restart());
    // Transient publisher key change raises the alarm and blocks auto-restart.
    s.records.lock().unwrap().get_mut(&R).unwrap().record.keys.publisher = key_of(9);
    s.updater.check();
    s.records.lock().unwrap().get_mut(&R).unwrap().record.keys.publisher = key_of(1);
    s.updater.check();
    assert!(s.updater.view().publisher_changed.is_some());
    assert!(!s.updater.should_auto_restart());
    Ok(())
}

/// A transient download failure during automatic staging clears `tried` so the
/// next pass retries silently instead of leaving the session stuck on the old
/// version. Also verifies `View` exposes `auto_update`, `offered_record`,
/// `offered_version`, and omits the Authenticode subtitle on unsigned builds.
#[test]
fn transient_download_error_clears_tried_and_view_exposes_offered_fields() -> Result<()> {
    let (s, manifest) = offered(true);
    let view = s.updater.view();
    assert!(view.auto_update);
    assert_eq!(view.offered_record, Some(R));
    assert_eq!(view.offered_version.as_deref(), Some("0.0.2"));
    assert!(
        !view.message.contains("Authenticode"),
        "unsigned status should not clutter UI with Authenticode jargon: {}",
        view.message
    );
    // Remove the EXE object from the local store to simulate a transient P2P download miss.
    let exe_hash = *blake3::hash(FIXTURE_EXE).as_bytes();
    let exe_obj = object_path(&s.objects(), &exe_hash);
    assert!(exe_obj.is_file());
    std::fs::remove_file(&exe_obj)?;
    // First auto-install attempt fails transiently; `tried` must be cleared.
    assert!(s.updater.install_by_itself().is_err());
    assert!(s.install().staged().is_none());
    // Restore the EXE object and verify the very next pass succeeds automatically.
    std::fs::write(&exe_obj, FIXTURE_EXE)?;
    assert!(s.updater.install_by_itself()?);
    let staged = s.install().staged().cloned().context("staged after retry")?;
    assert_eq!(staged.manifest, hex::encode(manifest));
    s.updater.check();
    let ready_view = s.updater.view();
    assert!(!ready_view.message.contains("Authenticode"));
    assert!(ready_view.message.contains("0.0.2"));
    Ok(())
}
