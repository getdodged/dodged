//! The sources of an offer: wanted, fetched after the pass, shared and
//! cleaned.

use super::*;

/// A release of the own record is not offered until the launcher has got
/// its sources, every file checked by BLAKE3; the status line says what is
/// waited for.
#[test]
fn a_release_without_its_sources_is_not_offered() -> Result<()> {
    let s = stand();
    let v1 = step_release(&s.objects(), R, "0.0.1", None, SOURCES_1);
    let pack: Vec<u8> = SOURCES_1[1..]
        .iter()
        .flat_map(|(_, b)| b.to_vec())
        .collect();
    let pack = object_path(&s.objects(), blake3::hash(&pack).as_bytes());
    let kept = std::fs::read(&pack)?;
    std::fs::remove_file(&pack)?;
    s.publish(R, 4, v1, 1, HOLD);
    s.updater.check();
    let view = s.updater.versions().versions[0].clone();
    assert_eq!(
        (view.offer, view.text.as_str()),
        (Some(Offer::NoSources), "Ждём исходники")
    );
    let pending = Status::Pending {
        label: "лаунчер №4".into(),
        offer: Offer::NoSources,
    };
    assert_eq!(s.updater.status(), pending);
    assert_eq!(pending.message(), "Ждём исходники · лаунчер №4");
    assert!(s.updater.install_checked(R).is_err());
    // A pack whose bytes are not the files of the listing: not got.
    std::fs::write(&pack, vec![b'x'; kept.len()])?;
    s.updater.check();
    assert_eq!(
        s.updater.versions().versions[0].offer,
        Some(Offer::NoSources)
    );
    std::fs::write(&pack, &kept)?;
    s.updater.check();
    assert_eq!(s.updater.versions().versions[0].offer, Some(Offer::Offered));
    assert_eq!(s.updater.status(), Status::Offered { installable: true });
    Ok(())
}

/// The sources of the own record's release, got and checked, are shared:
/// its root is announced, its objects held. A release whose sources are
/// damaged or belong to another record is not.
#[test]
fn fetched_sources_are_announced() -> Result<()> {
    let s = stand();
    let fork = GameKey([6; 32]);
    let other = step_release(&s.objects(), fork, "fork", None, SOURCES_2);
    s.publish(fork, 7, other, 1, HOLD);
    let v1 = step_release(&s.objects(), R, "0.0.1", None, SOURCES_1);
    let pack: Vec<u8> = SOURCES_1[1..]
        .iter()
        .flat_map(|(_, b)| b.to_vec())
        .collect();
    let pack = object_path(&s.objects(), blake3::hash(&pack).as_bytes());
    let kept = std::fs::read(&pack)?;
    std::fs::write(&pack, vec![b'x'; kept.len()])?;
    s.publish(R, 4, v1, 1, HOLD);
    s.updater.check();
    let (roots, objects) = s.shared.lock().unwrap().clone();
    assert!(!roots.contains(&v1) && !roots.contains(&other), "{roots:?}");
    assert!(objects.is_empty());
    std::fs::write(&pack, &kept)?;
    s.updater.check();
    let (roots, objects) = s.shared.lock().unwrap().clone();
    assert!(roots.contains(&v1) && !roots.contains(&other));
    let packed = *blake3::hash(&std::fs::read(&pack)?).as_bytes();
    let readme = *blake3::hash(SOURCES_1[0].1).as_bytes();
    for object in [v1, packed, readme] {
        assert!(objects.contains(&object), "{}", hex::encode(object));
    }
    assert_eq!(objects.len(), 4, "the root, the listing, a file and a pack");
    Ok(())
}

/// A new release of the own record replaces the old one: the old root is
/// no longer shared and the objects of its sources that the new one does
/// not share leave the store; its root stays. The journal keeps what was
/// not removed for the next pass.
#[test]
fn the_sources_of_other_versions_are_removed() -> Result<()> {
    let s = stand();
    let v1 = step_release(&s.objects(), R, "0.0.1", None, SOURCES_1);
    s.publish(R, 4, v1, 1, HOLD);
    s.updater.check();
    let (_, old) = s.shared.lock().unwrap().clone();
    assert!(old.contains(&v1));
    assert!(s.removed.lock().unwrap().is_empty(), "nothing is stale yet");
    let v2 = step_release(&s.objects(), R, "0.0.2", Some(v1), SOURCES_2);
    s.publish(R, 4, v2, 2, HOLD);
    s.updater.check();
    let (roots, new) = s.shared.lock().unwrap().clone();
    assert!(roots.contains(&v2) && !roots.contains(&v1));
    let removed: BTreeSet<Hash> = s.removed.lock().unwrap().iter().copied().collect();
    let stale: BTreeSet<Hash> = old
        .difference(&new)
        .filter(|o| **o != v1)
        .copied()
        .collect();
    assert!(!stale.is_empty());
    assert_eq!(
        removed, stale,
        "the old sources only, not the root or shared files"
    );
    let journal: Vec<String> =
        dodged_core::load_json(&s.dir.path().join("launcher-sources.json")).unwrap();
    assert_eq!(
        journal.len(),
        new.len() - 1,
        "the objects of the shared sources but the root"
    );
    Ok(())
}

/// The root of a release is not fetched under `busy`: the pass ends,
/// a rollback goes on, and the release whose root has not come waits for it.
#[test]
fn a_missing_root_is_fetched_after_the_pass() -> Result<()> {
    let s = stand();
    let v1 = step_release(&s.objects(), R, "0.0.1", None, SOURCES_1);
    s.run(R, v1, 1)?;
    let v2 = step_release(&s.objects(), R, "0.0.2", Some(v1), SOURCES_2);
    s.run(R, v2, 2)?;
    let v3 = dev_release(&s, &[(support::PATH, support::BYTES)]);
    std::fs::remove_file(object_path(&s.objects(), &v3))?;
    s.publish(R, 4, v3, 3, HOLD);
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

/// The cleaning of a pass leaves the sources a diff or a save reads now.
#[test]
fn cleaning_leaves_the_sources_in_use() -> Result<()> {
    let s = stand();
    let v1 = step_release(&s.objects(), R, "0.0.1", None, SOURCES_1);
    s.publish(R, 4, v1, 1, HOLD);
    s.updater.check();
    let (_, old) = s.shared.lock().unwrap().clone();
    let v2 = step_release(&s.objects(), R, "0.0.2", Some(v1), SOURCES_2);
    s.publish(R, 4, v2, 2, HOLD);
    let gone = |s: &Stand| s.removed.lock().unwrap().iter().any(|o| old.contains(o));
    {
        let _using = s.updater.steps.using(&[v1]);
        s.updater.check();
        assert!(!gone(&s), "v1 is read: nothing of it is removed");
    }
    s.updater.check();
    assert!(gone(&s), "read no more, its sources leave");
    Ok(())
}

/// Nor does it take the sources «Скачать в папку…» writes now
/// (`sources::folder::Saving`, global: its own files, no other test has them).
#[test]
fn cleaning_leaves_the_sources_being_saved() -> Result<()> {
    const SAVED: &[(&str, &[u8])] = &[
        ("README.md", b"saved now\n"),
        ("launcher/src/a.rs", b"saved\nby the folder\n"),
        (support::PATH, support::BYTES),
    ];
    let s = stand();
    let v1 = step_release(&s.objects(), R, "0.0.1", None, SAVED);
    s.publish(R, 4, v1, 1, HOLD);
    s.updater.check();
    let (_, old) = s.shared.lock().unwrap().clone();
    let v2 = step_release(&s.objects(), R, "0.0.2", Some(v1), SOURCES_2);
    s.publish(R, 4, v2, 2, HOLD);
    let gone = |s: &Stand| s.removed.lock().unwrap().iter().any(|o| old.contains(o));
    {
        let _saving = crate::sources::folder::Saving::new(v1);
        s.updater.check();
        assert!(!gone(&s), "v1 is saved: nothing of it is removed");
    }
    s.updater.check();
    assert!(gone(&s), "saved, its sources leave");
    Ok(())
}

/// The card «Исходники» of the page «Лаунчер» shows the current release of
/// the own record once a pass has read it with proofs and its root lies
/// here: the showcase reads no card of a launcher record, and foreign records
/// are never shown.
#[test]
fn a_pass_shows_the_own_release_to_the_sources() -> Result<()> {
    let stranger = GameKey([6; 32]);
    let s = stand();
    let v1 = step_release(&s.objects(), R, "0.0.1", None, SOURCES_1);
    let lone = step_release(&s.objects(), stranger, "7.0", None, SOURCES_1);
    assert!(s.showcase.shown_release(R).is_none());
    s.publish(R, 4, v1, 1, HOLD);
    s.publish(stranger, 6, lone, 1, HOLD);
    s.updater.check();
    let (root, manifest) = s.showcase.shown_release(R).context("not shown")?;
    assert_eq!((root, manifest.kind), (v1, dodged_package::Kind::Launcher));
    let shown = |key| s.showcase.shown_release(key).map(|(root, _)| root);
    assert_eq!(shown(stranger), None, "foreign record is never read");
    let v2 = step_release(&s.objects(), R, "0.0.2", Some(v1), SOURCES_2);
    s.publish(R, 4, v2, 2, HOLD);
    s.updater.check();
    assert_eq!(shown(R), Some(v2));
    Ok(())
}
