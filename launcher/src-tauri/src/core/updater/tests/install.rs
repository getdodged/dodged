//! Install, restart, trial and rollback in a temporary install folder.

use super::*;

/// Release №1 of launcher record №4 `key`, as an install stages it.
fn origin(key: GameKey) -> Origin {
    Origin {
        record: key,
        game_id: 4,
        release_id: 1,
        author: None,
        activation_at: None,
    }
}

/// The installer's build stands among the releases of the own record by
/// the version of its file: a release that is not newer is not offered, a
/// newer one is.
#[test]
fn a_release_not_newer_than_the_installers_build_is_not_offered() -> Result<()> {
    let mut s = stand();
    Arc::get_mut(&mut s.updater.source).unwrap().version = "0.0.2";
    let manifest = release(&s.objects(), R, FIXTURE_EXE, "0.0.2", "launcher");
    s.publish(R, 4, manifest, 1, HOLD);
    s.updater.check();
    assert_eq!(s.updater.versions().versions[0].offer, Some(Offer::Older));
    assert_ne!(s.updater.status(), Status::Offered { installable: true });
    assert!(s.updater.install_checked(R).is_err());
    // A newer file of the release: offered.
    Arc::get_mut(&mut s.updater.source).unwrap().version = "0.0.1";
    s.updater.check();
    assert_eq!(s.updater.status(), Status::Offered { installable: true });
    Ok(())
}

/// A canonical release past its 24-hour hold is offered and installed directly
/// by the button without a native confirmation window.
#[test]
fn an_offered_version_is_installed_by_the_button() -> Result<()> {
    let key = R;
    let s = stand();
    let manifest = release(&s.objects(), key, FIXTURE_EXE, "0.0.2", "launcher");
    s.publish(key, 4, manifest, 1, HOLD);
    s.updater.check();
    assert_eq!(s.updater.status(), Status::Offered { installable: true });
    let versions = s.updater.versions();
    let version = &versions.versions[0];
    assert_eq!(version.offer, Some(Offer::Offered));
    assert_eq!(version.version.as_deref(), Some("0.0.2"));
    assert!(
        s.install().staged().is_none(),
        "nothing is installed without the button"
    );
    crate::core::TEST_ANSWER.set(Some(Box::new(|_| panic!("no native window"))));
    s.updater.install_checked(key)?;
    assert_eq!(
        s.updater.status(),
        Status::Ready {
            label: "лаунчер №4, релиз №1".into(),
            signature: Signature::Unsigned
        }
    );
    let staged = s
        .dir
        .path()
        .join("DODGED/versions")
        .join(hex::encode(manifest))
        .join("bin/dodged.exe");
    assert_eq!(std::fs::read(&staged)?, FIXTURE_EXE);
    let view = s.updater.view();
    assert_eq!(
        (view.state, view.installed.as_deref(), view.installable),
        ("ready", Some("версия из установщика"), true)
    );
    Ok(())
}

/// No button installs a version the rule does not offer (frozen, changed keys,
/// foreign record, or over-long version).
#[test]
fn a_version_that_is_not_offered_is_not_installed() -> Result<()> {
    let key = R;
    let s = stand();
    let manifest = release(&s.objects(), key, FIXTURE_EXE, "0.0.2", "launcher");
    // Frozen: never offered.
    s.publish(key, 4, manifest, 1, HOLD);
    s.freeze(key, true);
    s.updater.check();
    assert_eq!(s.updater.versions().versions[0].offer, Some(Offer::Frozen));
    let refused = s.updater.install_checked(key).unwrap_err();
    assert!(refused.to_string().contains("не предлагается"), "{refused}");
    // Unfrozen, but keys rotated: refused.
    s.freeze(key, false);
    s.records.lock().unwrap().get_mut(&key).unwrap().record.keys.publisher = key_of(9);
    s.updater.check();
    assert_eq!(
        s.updater.versions().versions[0].offer,
        Some(Offer::KeysChanged)
    );
    assert!(s.updater.install_checked(key).is_err());
    s.records.lock().unwrap().get_mut(&key).unwrap().record.keys.publisher = key_of(1);
    // A foreign record is always refused by `install_checked`.
    let fork = GameKey([6; 32]);
    let other = release(&s.objects(), fork, FIXTURE_EXE, "0.0.3", "launcher");
    s.publish(fork, 7, other, 1, HOLD);
    let foreign = s.updater.install_checked(fork).unwrap_err();
    assert!(foreign.to_string().contains("своей записи"), "{foreign}");
    // A `version` longer than 32 bytes: the manifest is refused (protocol §4).
    let long = release(&s.objects(), key, FIXTURE_EXE, &"9".repeat(33), "launcher");
    s.publish(key, 4, long, 2, HOLD);
    s.updater.check();
    let problem = s.updater.versions().versions[0].problem.clone().unwrap();
    assert!(
        problem.contains("version is longer than 32 bytes"),
        "{problem}"
    );
    Ok(())
}

#[test]
fn objects_that_do_not_match_the_record_are_refused() -> Result<()> {
    let key = R;
    let s = stand();
    let objects = s.objects();
    // A root naming another record.
    let other = release(&objects, GameKey([5; 32]), FIXTURE_EXE, "1", "launcher");
    s.publish(key, 4, other, 1, HOLD);
    s.updater.check();
    let problem = s.updater.versions().versions[0].problem.clone().unwrap();
    assert!(problem.contains("другой записью"), "{problem}");
    assert!(s.updater.install_checked(key).is_err());
    // A game manifest at the root of a launcher record.
    let game = release(&objects, key, FIXTURE_EXE, "1", "game");
    s.publish(key, 4, game, 1, HOLD);
    s.updater.check();
    let problem = s.updater.versions().versions[0].problem.clone().unwrap();
    assert!(problem.contains("launcher"), "{problem}");
    // An EXE whose bytes differ from the content's BLAKE3.
    let manifest = release(&objects, key, FIXTURE_EXE, "1", "launcher");
    let exe = *blake3::hash(FIXTURE_EXE).as_bytes();
    std::fs::write(object_path(&objects, &exe), b"MZ forged")?;
    s.publish(key, 4, manifest, 1, HOLD);
    let error = s.updater.install_checked(key).unwrap_err();
    assert!(format!("{error:#}").contains("BLAKE3"), "{error:#}");
    assert!(s.install().staged().is_none());
    Ok(())
}

/// «Перезапустить» runs the rule again: a freeze or key change since the
/// install cancels the switch. The new version runs on trial.
#[test]
fn the_restart_runs_the_rule_again() -> Result<()> {
    let key = R;
    let s = stand();
    let manifest = release(&s.objects(), key, FIXTURE_EXE, "2", "launcher");
    s.publish(key, 4, manifest, 1, HOLD);
    s.updater.install_checked(key)?;
    let top = s.dir.path().join("DODGED/dodged.exe");
    s.freeze(key, true);
    let refused = s.updater.restart_checked().unwrap_err();
    assert!(refused.to_string().contains("заморожена"), "{refused}");
    assert_eq!(std::fs::read(&top)?, b"the running launcher");
    // Unfrozen, but keys rotated: refused.
    s.freeze(key, false);
    s.records.lock().unwrap().get_mut(&key).unwrap().record.keys.publisher = key_of(9);
    let refused = s.updater.restart_checked().unwrap_err();
    assert!(
        refused.to_string().contains("больше не предлагается"),
        "{refused}"
    );
    assert_eq!(std::fs::read(&top)?, b"the running launcher");
    // Keys match again: the switch runs, on trial.
    s.records.lock().unwrap().get_mut(&key).unwrap().record.keys.publisher = key_of(1);
    s.updater.restart_checked()?;
    assert_eq!(std::fs::read(&top)?, FIXTURE_EXE);
    let install = s.install();
    assert_eq!(install.current().game_id, Some(4));
    assert_eq!(install.previous().map(|p| p.release_id), Some(0));
    assert_eq!(install.trial(), Some(Trial { starts: 0 }));
    // The installed version is not offered again.
    s.updater.check();
    assert_eq!(s.updater.status(), Status::Nothing);
    assert!(s.updater.versions().versions[0].installed);
    Ok(())
}

/// A build without its own record offers nothing and refuses installs.
#[test]
fn no_own_record_offers_nothing() -> Result<()> {
    let s = stand_with(None, None);
    let manifest = release(&s.objects(), R, FIXTURE_EXE, "2", "launcher");
    s.publish(R, 4, manifest, 1, HOLD);
    s.updater.check();
    assert!(s.updater.versions().versions.is_empty());
    assert_eq!(s.updater.status(), Status::Nothing);
    assert!(s.updater.install_checked(R).is_err());
    Ok(())
}

/// A new version on trial: two starts that did not open the window, and
/// the third start switches back before Tauri; a start that opened the
/// window ends the trial. `--rollback` of the previous EXE does the same.
#[test]
fn a_version_on_trial_comes_back_after_two_failed_starts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = dir.path().join("Local");
    let folder = local.join("Programs").join("DODGED");
    std::fs::create_dir_all(&folder)?;
    std::fs::write(folder.join("dodged.exe"), b"old")?;
    let objects = dir.path().join("objects");
    let key = GameKey([4; 32]);
    let manifest = release(&objects, key, FIXTURE_EXE, "1", "launcher");
    let package = dodged_core::game::read_package(std::slice::from_ref(&objects), &manifest)?;
    let mut install = Install::open(&folder, "dodged.exe")?;
    install.stage(origin(key), &manifest, &package, &objects)?;
    install.switch_to_staged()?;
    let top = folder.join("dodged.exe");
    // Two starts without a window.
    for starts in 1..=TRIAL_STARTS {
        assert_eq!(early(&top, &local, false, |_| true)?, None);
        let install = Install::open(&folder, "dodged.exe")?;
        assert_eq!(install.trial(), Some(Trial { starts }));
    }
    // The third start switches back and starts the previous version.
    assert_eq!(
        early(&top, &local, false, |_| true)?,
        Some(folder.canonicalize()?.join("dodged.exe"))
    );
    assert_eq!(std::fs::read(&top)?, b"old");
    let install = Install::open(&folder, "dodged.exe")?;
    assert_eq!(install.trial(), None);
    assert_eq!(install.current().release_id, 0);
    // The failed version is named, not kept as the previous one, and its
    // folder goes.
    assert!(install.previous().is_none());
    assert_eq!(install.failed(), Some(hex::encode(manifest).as_str()));
    assert!(!folder.join("versions").join(hex::encode(manifest)).exists());
    // Forward again by the player's own install; this time the window opens.
    let mut install = install;
    install.stage(origin(key), &manifest, &package, &objects)?;
    install.switch_to_staged()?;
    assert_eq!(std::fs::read(&top)?, FIXTURE_EXE);
    let mut install = Install::open(&folder, "dodged.exe")?;
    install.trial_passed()?;
    assert_eq!(early(&top, &local, false, |_| true)?, None);
    assert_eq!(Install::open(&folder, "dodged.exe")?.trial(), None);
    // `--rollback` of the previous EXE in its version folder.
    let previous = folder.join("versions").join("0").join("dodged.exe");
    assert_eq!(std::fs::read(&previous)?, b"old");
    assert!(early(&previous, &local, true, |_| true)?.is_some());
    assert_eq!(std::fs::read(&top)?, b"old");
    // An EXE outside the per-user folder does nothing.
    assert_eq!(
        early(&dir.path().join("x.exe"), &local, true, |_| true)
            .ok()
            .flatten(),
        None
    );
    Ok(())
}

/// Only the first process of the install is a start of a version on trial:
/// extra launches while it opens its window (`dodged://` links, shortcut
/// clicks) neither count nor switch back. The first process is known by a
/// named mutex of the install's top EXE, held until the process exits.
#[test]
fn a_second_instance_is_not_a_start_of_the_trial() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (local, folder, _) = switched_to(dir.path(), &[("bin/dodged.exe", FIXTURE_EXE)])?;
    let top = folder.join("dodged.exe");
    let starts = || -> Result<Option<Trial>> { Ok(Install::open(&folder, "dodged.exe")?.trial()) };
    // The first process starts; five more come while its window opens.
    assert_eq!(early(&top, &local, false, |_| true)?, None);
    for _ in 0..5 {
        assert_eq!(early(&top, &local, false, |_| false)?, None);
    }
    assert_eq!(starts()?, Some(Trial { starts: 1 }));
    // With every start of the trial used up a second instance still does
    // not switch back; the next first process does.
    for _ in 1..TRIAL_STARTS {
        assert_eq!(early(&top, &local, false, |_| true)?, None);
    }
    let mut asked = None;
    let second = |top: &Path| {
        asked = Some(top.to_owned());
        false
    };
    assert_eq!(early(&top, &local, false, second)?, None);
    assert_eq!(asked, Some(folder.canonicalize()?.join("dodged.exe")));
    assert_eq!(std::fs::read(&top)?, FIXTURE_EXE);
    assert!(early(&top, &local, false, |_| true)?.is_some());
    assert_eq!(std::fs::read(&top)?, b"old");

    // The mutex: one name per install, whatever the case of its path.
    let name = instance_mutex_name(&top);
    let hash = name.strip_prefix(r"Local\DODGED-instance-").unwrap();
    assert!(hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
    let upper = PathBuf::from(top.to_string_lossy().to_uppercase());
    assert_eq!(instance_mutex_name(&upper), name);
    assert_ne!(instance_mutex_name(&folder.join("other.exe")), name);
    // Created once and held: who comes second finds it there.
    assert!(first_instance(&top));
    assert!(!first_instance(&top));
    assert!(first_instance(&folder.join("other.exe")));
    Ok(())
}

/// The per-user folder with an installer's build in it and a release of
/// `files` switched to: the folder that holds `Programs`, the install
/// folder and the manifestHash.
fn switched_to(dir: &Path, files: &[(&str, &[u8])]) -> Result<(PathBuf, PathBuf, Hash)> {
    let local = dir.join("Local");
    let folder = local.join("Programs").join("DODGED");
    std::fs::create_dir_all(&folder)?;
    std::fs::write(folder.join("dodged.exe"), b"old")?;
    let objects = dir.join("objects");
    let key = GameKey([4; 32]);
    let manifest = release_of(&objects, key, files, "1", "launcher");
    let package = dodged_core::game::read_package(std::slice::from_ref(&objects), &manifest)?;
    let mut install = Install::open(&folder, "dodged.exe")?;
    install.stage(origin(key), &manifest, &package, &objects)?;
    install.switch_to_staged()?;
    Ok((local, folder, manifest))
}

/// A release is the EXE alone (its loader and licenses are inside it). The
/// switch and the rollback move the EXE by two renames, the version that
/// left the top stays complete in its folder — also after a switch cut short
/// by a crash, which the next start repairs.
#[test]
fn a_one_file_release_switches_and_rolls_back_through_a_cut_short_switch() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let files: [(&str, &[u8]); 1] = [("bin/dodged.exe", FIXTURE_EXE)];
    let (local, folder, manifest) = switched_to(dir.path(), &files)?;
    let top = folder.join("dodged.exe");
    let version = folder.join("versions").join(hex::encode(manifest));
    // Switched: the new EXE at the top.
    assert_eq!(std::fs::read(&top)?, FIXTURE_EXE);
    // The rollback: the installer's build; the version that left the top is
    // complete in its folder.
    let mut install = Install::open(&folder, "dodged.exe")?;
    install.rollback()?;
    assert_eq!(std::fs::read(&top)?, b"old");
    install.verify(install.previous().unwrap())?;
    // Forward again from the kept folder.
    install.rollback()?;
    assert_eq!(std::fs::read(&top)?, FIXTURE_EXE);
    // A switch back cut short after its two renames, `launcher.json` not
    // written: the next start repairs it.
    std::fs::rename(&top, version.join("bin").join("dodged.exe"))?;
    std::fs::rename(folder.join("versions").join("0").join("dodged.exe"), &top)?;
    assert_eq!(early(&top, &local, false, |_| true)?, None);
    let repaired = Install::open(&folder, "dodged.exe")?;
    assert!(
        repaired.current().manifest.is_empty(),
        "the installer's build runs again"
    );
    Ok(())
}

/// Helper process of the switch test: a running EXE of the install
/// folder (a copy of this test binary) that waits for its file.
#[test]
#[ignore = "helper process of a_running_exe_is_switched_and_rolled_back"]
fn running_launcher() {
    if let Some(stop) = std::env::var_os("DODGED_UPDATER_RUNNING") {
        let stop = PathBuf::from(stop);
        let started = Instant::now();
        while !stop.exists() && started.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Windows renames the EXE of a running process: the switch moves it into
/// its version folder and puts the new one at the top; the rollback
/// swaps them back. The process keeps running throughout.
#[test]
fn a_running_exe_is_switched_and_rolled_back() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let folder = dir.path().join("DODGED");
    std::fs::create_dir_all(&folder)?;
    let top = folder.join("dodged.exe");
    std::fs::copy(std::env::current_exe()?, &top)?;
    let old = std::fs::read(&top)?;
    let stop = dir.path().join("stop");
    let mut running = std::process::Command::new(&top)
        .args([
            "--exact",
            "core::updater::tests::install::running_launcher",
            "--ignored",
            "--nocapture",
        ])
        .env("DODGED_UPDATER_RUNNING", &stop)
        .stdout(std::process::Stdio::null())
        .spawn()?;
    std::thread::sleep(Duration::from_millis(300));
    let result = (|| -> Result<()> {
        let key = GameKey([4; 32]);
        let objects = dir.path().join("objects");
        // The new EXE: other bytes (an overlay after the image).
        let mut new = old.clone();
        new.extend_from_slice(b"DODGED updater test overlay");
        let manifest = release(&objects, key, &new, "0.2.0", "launcher");
        let mut install = Install::open(&folder, "dodged.exe")?;
        let package = dodged_core::game::read_package(std::slice::from_ref(&objects), &manifest)?;
        install.stage(origin(key), &manifest, &package, &objects)?;
        assert_eq!(
            install.staged().unwrap().signature,
            Some(Signature::Unsigned)
        );
        install.switch_to_staged()?;
        assert!(running.try_wait()?.is_none(), "the old launcher still runs");
        assert_eq!(std::fs::read(&top)?, new);
        let kept = folder.join("versions/0/dodged.exe");
        assert_eq!(
            std::fs::read(&kept)?,
            old,
            "the running EXE moved to its folder"
        );
        let install = Install::open(&folder, "dodged.exe")?;
        assert_eq!(install.current().release_id, 1);
        assert_eq!(install.previous().unwrap().release_id, 0);
        assert!(install.staged().is_none());
        // Rollback: the previous EXE (still running) back at the top.
        let mut install = install;
        install.rollback()?;
        assert!(running.try_wait()?.is_none());
        assert_eq!(std::fs::read(&top)?, old);
        assert_eq!(
            std::fs::read(
                folder
                    .join("versions")
                    .join(hex::encode(manifest))
                    .join("bin/dodged.exe")
            )?,
            new
        );
        let install = Install::open(&folder, "dodged.exe")?;
        assert_eq!(install.current().release_id, 0);
        assert_eq!(install.previous().unwrap().release_id, 1);
        // And forward again, from the kept folder.
        let mut install = install;
        install.rollback()?;
        assert_eq!(std::fs::read(&top)?, new);
        Ok(())
    })();
    std::fs::write(&stop, b"")?;
    let _ = running.wait();
    result
}

/// The new launcher started by «Перезапустить» waits until the old
/// process is gone; the per-user folder is the one of policy §9.
#[test]
fn the_new_launcher_waits_for_the_old_one_in_the_per_user_folder() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let stop = dir.path().join("stop");
    let mut old = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "core::updater::tests::install::running_launcher",
            "--ignored",
            "--nocapture",
        ])
        .env("DODGED_UPDATER_RUNNING", &stop)
        .stdout(std::process::Stdio::null())
        .spawn()?;
    let started = Instant::now();
    let stopper = stop.clone();
    let stopping = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(700));
        std::fs::write(stopper, b"")
    });
    wait_for_exit(old.id(), Duration::from_secs(20));
    assert!(started.elapsed() >= Duration::from_millis(600));
    assert!(old.try_wait()?.is_some(), "the old process has exited");
    stopping.join().unwrap()?;
    // A process that is gone already: no wait.
    let started = Instant::now();
    wait_for_exit(old.id(), Duration::from_secs(20));
    assert!(started.elapsed() < Duration::from_secs(5));

    let local = dir.path().join("Local");
    let folder = local.join("Programs").join("DODGED");
    std::fs::create_dir_all(&folder)?;
    std::fs::create_dir_all(local.join("Other"))?;
    std::fs::create_dir_all(folder.join("versions"))?;
    let place = managed_in(&folder.join("dodged.exe"), &local).unwrap();
    assert_eq!(
        (place.dir, place.exe.as_str()),
        (folder.canonicalize()?, "dodged.exe")
    );
    assert!(managed_in(&local.join("Other").join("dodged.exe"), &local).is_none());
    assert!(managed_in(&folder.join("versions").join("dodged.exe"), &local).is_none());
    Ok(())
}

/// A crash between the two renames leaves no EXE at the top: opening the
/// folder puts the current one back. A crash after both renames, before
/// `launcher.json`: the version that left its folder is the current one.
#[test]
fn an_interrupted_switch_is_recovered() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("versions/0/dodged.exe");
    std::fs::create_dir_all(home.parent().unwrap())?;
    std::fs::write(&home, b"current")?;
    let mut install = Install::open(dir.path(), "dodged.exe")?;
    assert!(!install.top().exists());
    install.recover()?;
    assert_eq!(std::fs::read(install.top())?, b"current");
    assert!(!home.exists());

    let objects = dir.path().join("objects");
    let key = GameKey([4; 32]);
    let manifest = release(&objects, key, FIXTURE_EXE, "1", "launcher");
    let package = dodged_core::game::read_package(std::slice::from_ref(&objects), &manifest)?;
    let mut install = Install::open(dir.path(), "dodged.exe")?;
    install.stage(origin(key), &manifest, &package, &objects)?;
    // The two renames of the switch, then the crash.
    std::fs::rename(install.top(), &home)?;
    std::fs::rename(
        dir.path()
            .join("versions")
            .join(hex::encode(manifest))
            .join("bin/dodged.exe"),
        install.top(),
    )?;
    let mut install = Install::open(dir.path(), "dodged.exe")?;
    assert_eq!(
        install.current().release_id,
        0,
        "launcher.json was not written"
    );
    install.recover()?;
    assert_eq!(install.current().release_id, 1);
    assert_eq!(install.previous().unwrap().release_id, 0);
    assert!(install.staged().is_none());
    assert_eq!(std::fs::read(install.top())?, FIXTURE_EXE);
    // The kept previous version is complete: the rollback works.
    install.rollback()?;
    assert_eq!(std::fs::read(install.top())?, b"current");
    Ok(())
}

#[test]
fn authenticode_is_shown_as_a_signal() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let unsigned = dir.path().join("dodged.exe");
    std::fs::write(&unsigned, FIXTURE_EXE)?;
    assert_eq!(authenticode(&unsigned), Signature::Unsigned);
    assert_eq!(Signature::Unsigned.text(), "без подписи Authenticode");
    // WebView2, which the launcher needs anyway, carries an embedded
    // signature; it is installed for the machine or for the user. Without it
    // the launcher does not run, so the test fails rather than skips.
    let roots = [
        Some(std::path::PathBuf::from(r"C:\Program Files (x86)")),
        std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from),
    ];
    let path = (roots.into_iter().flatten())
        .flat_map(|root| std::fs::read_dir(root.join(r"Microsoft\EdgeWebView\Application")))
        .flatten()
        .flatten()
        .map(|entry| entry.path().join("msedgewebview2.exe"))
        .find(|path| path.is_file())
        .context("no WebView2 runtime: the signed case cannot be checked")?;
    let signature = authenticode(&path);
    println!("{}: {}", path.display(), signature.text());
    assert!(
        matches!(&signature, Signature::Signed { publisher } if publisher.contains("Microsoft")),
        "{signature:?}"
    );
    // A signed file changed afterwards does not verify.
    let mut bytes = std::fs::read(&path)?;
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0xff;
    let changed = dir.path().join("changed.exe");
    std::fs::write(&changed, bytes)?;
    assert!(matches!(authenticode(&changed), Signature::Invalid { .. }));
    Ok(())
}

/// Defect 1 of the review of 11.11: the first pass began before the window
/// opened and held `busy` across its reads of the network, and the trial of
/// a new version was counted under the same lock on the interface thread —
/// the window did not answer, and two closings of it rolled a good version
/// back. Now the window counts the trial first, and the passes begin after.
#[test]
fn the_window_counts_the_trial_before_the_first_pass_reads_the_network() -> Result<()> {
    let s = stand();
    let key = GameKey([4; 32]);
    let manifest = release(&s.objects(), key, FIXTURE_EXE, "1", "launcher");
    let package = dodged_core::game::read_package(&[s.objects()], &manifest)?;
    let mut install = s.install();
    install.stage(origin(key), &manifest, &package, &s.objects())?;
    install.switch_to_staged()?;
    assert!(s.install().trial().is_some(), "the new version is on trial");

    // The network does not answer: a pass waits in its read of the own record
    // until the test lets it go.
    let (reading, entered) = mpsc::channel();
    let (go, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let slow = Updater::new(Source {
        own: Some(R),
        developer: Some(developer()),
        shown: Box::new(|_, _, _| {}),
        named: Box::new(|_| Default::default()),
        reads: Box::new(move |_| {
            let _ = reading.send(());
            let _ = gate.lock().unwrap().recv();
            anyhow::bail!("no such record")
        }),
        objects: s.objects(),
        fetch: Box::new(|_, _, _, _| Err("no network in tests".into())),
        seed: Box::new(|_, _| {}),
        remove: Box::new(|_| Vec::new()),
        sources: s.dir.path().join("launcher-sources.json"),
        install: s.updater.source.install.clone(),
        journal: s.dir.path().join("state"),
        version: "0.0.0",
        builds: s.dir.path().join("builds.json"),
    });
    let (opened, done) = mpsc::channel();
    let window = slow.clone();
    std::thread::spawn(move || {
        window.window_opened();
        let _ = opened.send(());
    });
    let answered = done.recv_timeout(Duration::from_secs(5));
    assert!(answered.is_ok(), "the window waits for the pass");
    assert_eq!(s.install().trial(), None, "the trial is counted");
    // The pass did begin, after the trial.
    assert!(entered.recv_timeout(Duration::from_secs(5)).is_ok());
    drop(go);
    Ok(())
}

/// Defect 1, the other half: «Установить эту версию» held `busy` across
/// a download of up to two hours. Now the lock is free meanwhile — a pass
/// and a rollback do not wait — a second press does not begin a second
/// install, and the rule is run again before the files are staged: a version
/// whose record is frozen while it was downloaded is not installed.
#[test]
fn an_install_holds_no_lock_while_it_downloads_and_runs_the_rule_again() -> Result<()> {
    let key = R;
    let s = stand();
    let manifest = release(&s.objects(), key, FIXTURE_EXE, "0.0.2", "launcher");
    let exe_hash = *blake3::hash(FIXTURE_EXE).as_bytes();
    // Remove the sealed EXE so `download` invokes `Source::fetch` while `busy` is free.
    std::fs::remove_file(object_path(&s.objects(), &exe_hash))?;
    s.publish(key, 4, manifest, 1, HOLD);
    let (fetching, started) = mpsc::channel();
    let (go, resume) = mpsc::channel::<()>();
    let resume = Mutex::new(resume);
    let records = s.records.clone();
    let objects = s.objects();
    let slow = Updater::new(Source {
        own: Some(R),
        developer: Some(developer()),
        shown: Box::new(|_, _, _| {}),
        named: Box::new(|_| Default::default()),
        reads: Box::new(move |key| {
            let records = records.lock().unwrap();
            records.get(&key).cloned().context("no such record")
        }),
        objects: objects.clone(),
        fetch: Box::new(move |hash, _, _, _| {
            if hash == exe_hash {
                let _ = fetching.send(());
                let _ = resume.lock().unwrap().recv();
                seal(&objects, FIXTURE_EXE);
                return Ok(());
            }
            Err("no network in tests".into())
        }),
        seed: Box::new(|_, _| {}),
        remove: Box::new(|_| Vec::new()),
        sources: s.dir.path().join("launcher-sources.json"),
        install: s.updater.source.install.clone(),
        journal: s.dir.path().join("state"),
        version: "0.0.0",
        builds: s.dir.path().join("builds.json"),
    });
    let press = |updater: &Updater| {
        let (updater, (done, end)) = (updater.clone(), mpsc::channel());
        std::thread::spawn(move || {
            done.send(updater.install_checked(key).map_err(|e| e.to_string()))
        });
        end
    };
    let first = press(&slow);
    started.recv_timeout(Duration::from_secs(5))?;
    // While the objects come: a second press is refused at once, and what
    // else needs the lock does not wait.
    let second = press(&slow).recv_timeout(Duration::from_secs(5))?;
    assert!(second.unwrap_err().contains("уже устанавливается"));
    let (passed, pass) = (slow.clone(), mpsc::channel());
    std::thread::spawn(move || {
        passed.check();
        let _ = pass.0.send(());
    });
    assert!(
        pass.1.recv_timeout(Duration::from_secs(5)).is_ok(),
        "a pass waits for the install"
    );
    // The record is frozen during the download: the rule, run again after the
    // download, stops the install.
    s.freeze(key, true);
    go.send(())?;
    let refused = first.recv_timeout(Duration::from_secs(20))?.unwrap_err();
    assert!(refused.contains("не предлагается"), "{refused}");
    assert!(s.install().staged().is_none());
    // The flag is down again: once unfrozen, the next press installs.
    s.freeze(key, false);
    let third = press(&slow);
    assert_eq!(third.recv_timeout(Duration::from_secs(20))?, Ok(()));
    assert!(s.install().staged().is_some());
    Ok(())
}

/// «Вернуть прежнюю версию» switches directly to the kept version without a
/// native window.
#[test]
fn rollback_switches_to_the_kept_version() -> Result<()> {
    let s = stand();
    let v1 = step_release(&s.objects(), R, "0.0.1", None, SOURCES_1);
    s.run(R, v1, 1)?;
    let v2 = step_release(&s.objects(), R, "0.0.2", Some(v1), SOURCES_2);
    s.run(R, v2, 2)?;
    s.updater.check();
    crate::core::TEST_ANSWER.set(Some(Box::new(|_| panic!("no native window"))));
    s.updater.rollback_checked()?;
    assert_eq!(s.install().current().manifest, hex::encode(v1));
    Ok(())
}

/// The sources of an offered release are fetched after the pass, with
/// `busy` free: a rollback does not wait for them.
#[test]
fn a_rollback_does_not_wait_for_sources() -> Result<()> {
    let s = stand();
    let v1 = step_release(&s.objects(), R, "0.0.1", None, SOURCES_1);
    s.run(R, v1, 1)?;
    let v2 = step_release(&s.objects(), R, "0.0.2", Some(v1), SOURCES_2);
    let pack: Vec<u8> = SOURCES_2[1..]
        .iter()
        .flat_map(|(_, b)| b.to_vec())
        .collect();
    let pack = object_path(&s.objects(), blake3::hash(&pack).as_bytes());
    assert!(pack.is_file(), "the pack of the sources of v2");
    std::fs::remove_file(&pack)?;
    s.publish(R, 4, v2, 2, HOLD);
    // The network never answers: a fetch waits its whole limit.
    let (fetching, fetched) = mpsc::channel();
    let fetching = Mutex::new(fetching);
    let records = s.records.clone();
    let slow = Updater::new(Source {
        own: Some(R),
        developer: Some(developer()),
        shown: Box::new(|_, _, _| {}),
        named: Box::new(|_| Default::default()),
        reads: Box::new(move |key| {
            let records = records.lock().unwrap();
            records.get(&key).cloned().context("no such record")
        }),
        objects: s.objects(),
        fetch: Box::new(move |_, _, _, _| {
            let _ = fetching.lock().unwrap().send(());
            // The network never answers: the wait lasts as long as the test.
            loop {
                std::thread::park();
            }
        }),
        seed: Box::new(|_, _| {}),
        remove: Box::new(|_| Vec::new()),
        sources: s.dir.path().join("launcher-sources.json"),
        install: s.updater.source.install.clone(),
        journal: s.dir.path().join("state"),
        version: "0.0.0",
        builds: s.dir.path().join("builds.json"),
    });
    let pass = slow.clone();
    std::thread::spawn(move || pass.check());
    fetched.recv_timeout(Duration::from_secs(20))?;
    assert_eq!(slow.versions().versions[0].offer, Some(Offer::NoSources));
    let (done, rolled) = mpsc::channel();
    let back = slow.clone();
    std::thread::spawn(move || {
        let _ = done.send(back.rollback_checked().map_err(|e| e.to_string()));
    });
    let result = rolled.recv_timeout(Duration::from_secs(5))?;
    assert!(result.is_ok(), "{result:?}");
    Ok(())
}

/// Windows denies renaming an EXE while another process (such as the network
/// role's sandbox grant) holds a `FILE_SHARE_READ`-only handle on it
/// (`ERROR_SHARING_VIOLATION`, os error 32). `switch_to_staged` retries brief
/// locks so a closing role does not abort the restart.
#[test]
fn switch_waits_for_a_brief_sharing_lock_on_the_exe() -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = tempfile::tempdir()?;
    let folder = dir.path().join("DODGED");
    std::fs::create_dir_all(&folder)?;
    let top = folder.join("dodged.exe");
    std::fs::write(&top, b"old")?;
    let objects = dir.path().join("objects");
    let key = GameKey([4; 32]);
    let manifest = release(&objects, key, FIXTURE_EXE, "1", "launcher");
    let package = dodged_core::game::read_package(std::slice::from_ref(&objects), &manifest)?;
    let mut install = Install::open(&folder, "dodged.exe")?;
    install.stage(origin(key), &manifest, &package, &objects)?;

    // Hold `FILE_SHARE_READ` only (without `FILE_SHARE_DELETE`) on `top` — the
    // exact lock `SandboxProcess._grants` holds on `dodged.exe` while the
    // network role is alive. Release it after 200 ms.
    let pin = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&top)?;
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        drop(pin);
    });
    install.switch_to_staged()?;
    releaser.join().unwrap();
    assert_eq!(std::fs::read(&top)?, FIXTURE_EXE);
    assert_eq!(std::fs::read(folder.join("versions/0/dodged.exe"))?, b"old");
    Ok(())
}
