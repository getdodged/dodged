//! The journal of installs and the publisher of the own record.

use super::*;

/// The publisher of record `key` in the stand's reads becomes `key_of(n)`.
fn set_publisher(s: &Stand, key: GameKey, n: u8) {
    let mut records = s.records.lock().unwrap();
    records.get_mut(&key).unwrap().record.keys.publisher = key_of(n);
}

fn shown(n: u8) -> String {
    crate::core::wallet_commands::address_shown(&key_of(n), false)
}

fn journal_of(s: &Stand) -> Journal {
    Journal::open(&s.dir.path().join("state")).unwrap()
}

fn entry(n: u8, publisher: &str) -> Entry {
    Entry {
        manifest: hex::encode([n; 32]),
        record: R,
        game_id: 4,
        release_id: u32::from(n),
        publisher: publisher.to_owned(),
        at: T0 + u32::from(n),
    }
}

/// The publisher of the own record changes transiently (A→X→A): while it is X,
/// updates are hard-blocked (`KeysChanged`); once back to A, the alarm stays
/// up in the UI and native install window (and auto-update stays blocked),
/// while manual install can still proceed if the user explicitly confirms.
#[test]
fn a_publisher_change_is_noticed_and_shown() -> Result<()> {
    let s = stand();
    let v1 = step_release(&s.objects(), R, "0.0.1", None, SOURCES_1);
    s.run(R, v1, 1)?;
    s.updater.check();
    assert_eq!(s.updater.view().publisher_changed, None);
    let at = s.records.lock().unwrap()[&R].at;
    set_publisher(&s, R, 9);
    s.updater.check();
    assert_eq!(s.updater.view().publisher_changed, Some(at));
    assert_eq!(s.updater.versions().versions[0].offer, Some(Offer::KeysChanged));
    let history = s.updater.history();
    let running = history
        .steps
        .iter()
        .find(|st| st.manifest == hex::encode(v1));
    assert_eq!(running.and_then(|st| st.author.clone()), Some(shown(1)));
    let v2 = step_release(&s.objects(), R, "0.0.2", Some(v1), SOURCES_2);
    s.publish(R, 4, v2, 2, HOLD);
    // While keys are still rotated: install is hard-blocked.
    set_publisher(&s, R, 9);
    assert!(s.updater.install_checked(R).is_err());
    // Keys back to the embedded ones: manual install succeeds while the alarm
    // stays up in the UI view.
    set_publisher(&s, R, 1);
    s.updater.install_checked(R)?;
    assert_eq!(s.updater.view().publisher_changed, Some(at));
    let journal = journal_of(&s);
    assert_eq!(journal.entry(&hex::encode(v2)).unwrap().publisher, shown(1));
    assert_eq!(journal.entry(&hex::encode(v1)).unwrap().publisher, shown(1));
    Ok(())
}

/// An entry of the journal is never rewritten, on the disk either.
#[test]
fn an_entry_of_the_journal_is_never_rewritten() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut journal = Journal::default();
    journal.add(entry(1, "A"));
    journal.add(Entry {
        at: 0,
        ..entry(1, "X")
    });
    assert_eq!(journal.entries, [entry(1, "A")]);
    journal.save(dir.path())?;
    let mut again = Journal::open(dir.path())?;
    again.add(entry(1, "X"));
    assert_eq!(again.entries, [entry(1, "A")]);
    Ok(())
}

/// The journal keeps the last 32 entries.
#[test]
fn the_journal_keeps_the_last_32_entries() {
    let mut journal = Journal::default();
    for n in 1..=40 {
        journal.add(entry(n, "A"));
    }
    assert_eq!(journal.entries.len(), JOURNAL_STEPS);
    assert_eq!(journal.entries[0], entry(9, "A"));
    assert_eq!(journal.entries[31], entry(40, "A"));
}

/// The keys of a read whose publisher is `key_of(publisher)` and guardian
/// `key_of(guardian)`.
fn seen(journal: &mut Journal, record: GameKey, publisher: u8, guardian: u8, at: u32) -> bool {
    let keys = dodged_ton::body::Keys {
        publisher: key_of(publisher),
        guardian: key_of(guardian),
        seller_payout: key_of(publisher),
    };
    journal.note_seen(record, &keys, at)
}

/// A→X→A: the mark of the change stays; only another own record clears it.
#[test]
fn a_to_x_to_a_keeps_the_alarm() {
    let mut journal = Journal::default();
    assert!(seen(&mut journal, R, 1, 7, T0));
    assert_eq!(journal.changed(Some(R)), None);
    assert!(!seen(&mut journal, R, 1, 7, T0 + 1));
    assert!(seen(&mut journal, R, 2, 7, T0 + 10));
    assert!(seen(&mut journal, R, 1, 7, T0 + 20));
    assert_eq!(journal.changed(Some(R)), Some(T0 + 10));
    assert_eq!(journal.changed(Some(GameKey([5; 32]))), None);
    // The last installed release names the publisher a new mark starts from.
    let mut fresh = Journal::default();
    fresh.add(entry(1, &shown(1)));
    seen(&mut fresh, R, 2, 7, T0 + 30);
    assert_eq!(fresh.changed(Some(R)), Some(T0 + 30));
    let mut same = Journal::default();
    same.add(entry(1, &shown(1)));
    seen(&mut same, R, 1, 7, T0 + 30);
    assert_eq!(same.changed(Some(R)), None);
    // Another own record starts anew.
    seen(&mut journal, GameKey([5; 32]), 3, 7, T0 + 40);
    assert_eq!(journal.changed(Some(GameKey([5; 32]))), None);
}

/// The journal compares the raw keys of the own record, the guardian too:
/// a new guardian under the same publisher raises the alarm.
#[test]
fn seen_compares_raw_keys_and_the_guardian() {
    let mut journal = Journal::default();
    seen(&mut journal, R, 1, 7, T0);
    assert!(seen(&mut journal, R, 1, 8, T0 + 5));
    assert_eq!(journal.changed(Some(R)), Some(T0 + 5));
    let raw = journal.seen.as_ref().map(|s| s.guardian.clone());
    assert_eq!(raw, Some(key_of(8).to_hex()));
}

/// A damaged `launcher-history.json` stops no manual install: it goes to `.bad`,
/// a new journal begins with the change noticed at the block time of the read,
/// so the alarm is up and auto-update stays blocked.
#[test]
fn a_damaged_journal_raises_the_alarm_and_installs() -> Result<()> {
    let s = stand();
    let journal = s.dir.path().join("state/launcher-history.json");
    std::fs::create_dir_all(s.dir.path().join("state"))?;
    std::fs::write(&journal, b"{ not json")?;
    let v1 = step_release(&s.objects(), R, "0.0.1", None, SOURCES_1);
    s.publish(R, 4, v1, 1, HOLD);
    let at = s.records.lock().unwrap()[&R].at;
    s.updater.install_checked(R)?;
    assert!(s.install().staged().is_some(), "installed");
    let bad = s.dir.path().join("state/launcher-history.json.bad");
    assert!(bad.is_file());
    let journal = journal_of(&s);
    assert_eq!(journal.changed(Some(R)), Some(at));
    assert_eq!(journal.entries.len(), 1);
    assert_eq!(s.updater.view().publisher_changed, Some(at));
    Ok(())
}

/// A `launcher.json` of an older version, without the journal, reads: its
/// publisher is shown from it, the journal starts empty.
#[test]
fn an_old_launcher_json_reads() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let old = format!(
        r#"{{"current":{{"record":"{}","gameId":4,"releaseId":1,"manifest":"{}","version":"0.0.1","entrypoint":"bin/dodged.exe"}},"previous":null,"staged":null}}"#,
        R.to_hex(),
        hex::encode(M)
    );
    std::fs::write(dir.path().join("launcher.json"), old)?;
    let install = Install::open(dir.path(), "dodged.exe")?;
    assert_eq!(install.current().release_id, 1);
    assert_eq!(Journal::open(dir.path())?, Journal::default());

    let s = stand();
    let v1 = step_release(&s.objects(), R, "0.0.1", None, SOURCES_1);
    s.run(R, v1, 1)?;
    std::fs::remove_file(s.dir.path().join("state/launcher-history.json"))?;
    s.updater.check();
    let history = s.updater.history();
    let running = history
        .steps
        .iter()
        .find(|st| st.manifest == hex::encode(v1));
    assert_eq!(running.and_then(|st| st.author.clone()), Some(shown(1)));
    assert_eq!(s.updater.view().publisher_changed, None);
    Ok(())
}

/// A rollback rewrites `launcher.json`, not the journal.
#[test]
fn a_rollback_keeps_the_journal() -> Result<()> {
    let s = stand();
    let v1 = step_release(&s.objects(), R, "0.0.1", None, SOURCES_1);
    s.run(R, v1, 1)?;
    let v2 = step_release(&s.objects(), R, "0.0.2", Some(v1), SOURCES_2);
    s.run(R, v2, 2)?;
    let before = journal_of(&s);
    assert_eq!(before.entries.len(), 2);
    s.updater.rollback_checked()?;
    assert_eq!(s.install().current().manifest, hex::encode(v1));
    // An older version writes its own `launcher.json`.
    let layout = s.dir.path().join("DODGED/launcher.json");
    std::fs::write(&layout, std::fs::read(&layout)?)?;
    assert_eq!(journal_of(&s).entries, before.entries);
    Ok(())
}

/// A version known only as a parent gets no publisher from its child.
#[test]
fn a_parent_gets_no_publisher_from_its_child() -> Result<()> {
    let s = stand();
    let v0 = step_release(&s.objects(), R, "0.0.0", None, SOURCES_1);
    let v1 = step_release(&s.objects(), R, "0.0.1", Some(v0), SOURCES_2);
    s.run(R, v1, 1)?;
    s.updater.check();
    let history = s.updater.history();
    let step = |m: Hash| {
        history
            .steps
            .iter()
            .find(|st| st.manifest == hex::encode(m))
    };
    assert_eq!(step(v1).and_then(|st| st.author.clone()), Some(shown(1)));
    let parent = step(v0).context("the parent is a step")?;
    assert_eq!(
        (parent.author.clone(), parent.state),
        (None, State::Earlier)
    );
    Ok(())
}

/// The publisher changes while the release is downloaded: nothing is
/// staged, nothing is journaled.
#[test]
fn a_publisher_change_during_the_download_stops_the_install() -> Result<()> {
    let s = stand();
    let v1 = step_release(&s.objects(), R, "0.0.1", None, SOURCES_1);
    let exe_hash = *blake3::hash(FIXTURE_EXE).as_bytes();
    std::fs::remove_file(object_path(&s.objects(), &exe_hash))?;
    s.publish(R, 4, v1, 1, HOLD);
    let records = s.records.clone();
    let changing = s.records.clone();
    let objects = s.objects();
    let updater = Updater::new(Source {
        own: Some(R),
        developer: Some(developer()),
        shown: Box::new(|_, _, _| {}),
        named: Box::new(|_| Default::default()),
        reads: Box::new(move |key| {
            let records = records.lock().unwrap();
            records.get(&key).cloned().context("no such record")
        }),
        objects: objects.clone(),
        // While the EXE is downloaded, the record gets another publisher.
        fetch: Box::new(move |hash, _, _, _| {
            if hash == exe_hash {
                let mut records = changing.lock().unwrap();
                records.get_mut(&R).unwrap().record.keys.publisher = key_of(9);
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
    let refused = updater.install_checked(R).unwrap_err();
    assert!(
        refused.to_string().contains("Ключи записи лаунчера изменились"),
        "{refused}"
    );
    assert!(s.install().staged().is_none());
    assert!(journal_of(&s).entries.is_empty());
    Ok(())
}

/// The journal an earlier version kept in the install folder moves once to
/// the data folder, where removing the launcher does not reach it; a damaged
/// `launcher.json` is kept as `.bad` and the top EXE runs as the installer's
/// build.
#[test]
fn the_journal_moves_once_and_a_damaged_layout_starts_anew() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (install, state) = (dir.path().join("DODGED"), dir.path().join("state"));
    std::fs::create_dir_all(&install)?;
    let mut journal = Journal::default();
    journal.add(entry(1, "A"));
    journal.save(&install)?;
    Journal::move_once(&install, &state);
    assert_eq!(Journal::open(&state)?, journal);
    assert!(!install.join("launcher-history.json").exists());
    // One there already: the old one stays where it is.
    Journal::default().save(&install)?;
    Journal::move_once(&install, &state);
    assert_eq!(Journal::open(&state)?, journal);
    assert!(install.join("launcher-history.json").is_file());

    std::fs::write(install.join("launcher.json"), b"not json")?;
    let layout = Install::open(&install, "dodged.exe")?;
    assert_eq!(layout.current().release_id, 0);
    assert!(install.join("launcher.json.bad").is_file());
    Ok(())
}
