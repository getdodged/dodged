//! The player's own build, the saved sources and «Проверить файл…».

use super::*;

/// «Совпало» — every file the release names has its BLAKE3; other files of
/// the folder are only named. Only the named files are read; a path that
/// leaves the folder is never opened.
#[test]
fn a_build_is_compared_by_the_files_the_release_names() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let files = [
        listed("dodged.exe", b"exe"),
        listed("data/part.bin", b"dll"),
        listed("licenses/NOTICE.txt", b"notice"),
    ];
    let same: [(&str, &[u8]); 3] = [
        ("dodged.exe", b"exe"),
        ("data/part.bin", b"dll"),
        ("licenses/NOTICE.txt", b"notice"),
    ];
    let built = folder(&dir.path().join("same"), &same);
    let build = compare(&built, &M, &files, "dodged.exe", None, 100);
    assert!(build.matched && build.extra.is_empty());
    assert_eq!(build.manifest, hex::encode(M));
    assert_eq!(
        build.entry.as_deref(),
        Some(hex::encode(blake3::hash(b"exe").as_bytes()).as_str())
    );
    // Another EXE, a missing file and a file the release does not name.
    let other: [(&str, &[u8]); 3] = [
        ("dodged.exe", b"another exe"),
        ("licenses/NOTICE.txt", b"notice"),
        ("licenses/extra.txt", b"?"),
    ];
    let built = folder(&dir.path().join("other"), &other);
    let build = compare(&built, &M, &files, "dodged.exe", None, 100);
    let states: Vec<FileState> = build.files.iter().map(|f| f.state).collect();
    assert_eq!(
        states,
        [FileState::Differ, FileState::Missing, FileState::Match]
    );
    assert!(!build.matched);
    assert_eq!(build.extra, ["licenses/extra.txt"]);
    assert_eq!(
        build.entry.as_deref(),
        Some(hex::encode(blake3::hash(b"another exe").as_bytes()).as_str())
    );
    assert_eq!(build.files[1].blake3, None);
    // An extra file is named and changes nothing: it installs nothing.
    std::fs::write(dir.path().join("same/readme.txt"), b"hello")?;
    let build = compare(&dir.path().join("same"), &M, &files, "dodged.exe", None, 100);
    assert!(build.matched && build.extra_count == 1);
    // A folder where a file is expected, and a path out of the folder.
    std::fs::create_dir_all(dir.path().join("odd/dodged.exe"))?;
    std::fs::write(dir.path().join("secret.txt"), b"secret")?;
    let out = [
        listed("dodged.exe", b"exe"),
        listed("../secret.txt", b"secret"),
    ];
    let build = compare(&dir.path().join("odd"), &M, &out, "dodged.exe", None, 100);
    assert_eq!(build.files[0].state, FileState::Refused);
    assert_eq!(build.files[1].state, FileState::Refused);
    assert_eq!(build.files[1].blake3, None, "never read");
    Ok(())
}

/// A main EXE the author signed after the build: the player's unsigned
/// build matches it by the Authenticode SHA-256, any other file does not.
#[test]
fn a_signed_release_matches_the_unsigned_build_by_authenticode() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let exe = std::fs::read(std::env::current_exe()?)?;
    let digest = crate::authenticode::digest(&exe).expect("a PE image");
    let built = folder(&dir.path().join("b"), &[("dodged.exe", &exe[..]), ("x.dll", &b"x"[..])]);
    let files = [
        listed("dodged.exe", b"the signed file"),
        listed("x.dll", b"other x"),
    ];
    let build = compare(&built, &M, &files, "dodged.exe", Some(&digest), 100);
    let states: Vec<FileState> = build.files.iter().map(|f| f.state).collect();
    assert_eq!(states, [FileState::Match, FileState::Differ], "only the main EXE");
    let other = compare(&built, &M, &files, "dodged.exe", Some(&[0; 32]), 100);
    assert_eq!(other.files[0].state, FileState::Differ);
    Ok(())
}

/// The journal keeps the last 64 comparisons; the latest of a version is
/// the player's knowledge of it.
#[test]
fn the_journal_of_builds_keeps_the_last_64_and_the_latest_decides() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state").join("builds.json");
    std::fs::create_dir_all(path.parent().unwrap())?;
    assert!(journal(&path).is_empty());
    let build = |manifest: Hash, matched: bool, at: u64| {
        let mut build = compare(dir.path(), &manifest, &[], "dodged.exe", None, at);
        build.matched = matched;
        build
    };
    record(&path, &build(M, false, 1_762_819_200))?;
    let kept = journal(&path);
    let mine = own(&kept, &hex::encode(M)).unwrap();
    assert_eq!(mine.text, "Собрано вами: не совпало, 11.11.2025");
    assert!(own(&kept, &hex::encode(N)).is_none());
    record(&path, &build(M, true, 1_762_819_200 + 86_400))?;
    let mine = own(&journal(&path), &hex::encode(M)).unwrap();
    assert!(mine.matched);
    assert_eq!(mine.text, "Собрано вами: совпало, 12.11.2025");
    for at in 0..MAX_BUILDS as u64 + 5 {
        record(&path, &build(N, true, at))?;
    }
    let kept = journal(&path);
    assert_eq!(kept.len(), MAX_BUILDS);
    assert_eq!(kept.last().unwrap().at, MAX_BUILDS as u64 + 4);
    assert!(own(&kept, &hex::encode(M)).is_none(), "pushed out");
    assert_eq!(date(0), "01.01.1970");
    assert_eq!(date(951_782_400), "29.02.2000");
    Ok(())
}

/// The player's own build that did not match stops the version here until a
/// build matches; the install window says what the player built.
#[test]
fn my_own_build_that_did_not_match_stops_the_version_until_one_matches() -> Result<()> {
    let dev = developer();
    let at = T0 + HOLD;
    let check = |built| {
        let read = read(M, RELEASE, T0, at);
        offer(&read, &own_facts(&dev, built, u64::from(at))).unwrap()
    };
    assert_eq!(check(None).offer, Offer::Offered);
    assert_eq!(check(Some(true)).offer, Offer::Offered);
    let stopped = check(Some(false));
    assert_eq!(stopped.offer, Offer::Mismatch);
    assert_eq!(stopped.conditions.built, Some(false));
    assert!(stopped.offer.message().contains("Ваша сборка не совпала"));

    let key = R;
    let s = stand();
    let manifest = release(&s.objects(), key, FIXTURE_EXE, "0.0.2", "launcher");
    s.publish(key, 4, manifest, 1, HOLD);
    let wrong: [(&str, &[u8]); 1] = [("bin/dodged.exe", b"not this exe")];
    let built = folder(&s.dir.path().join("built"), &wrong);
    let build = s.updater.compare_build(manifest, &built)?;
    assert!(!build.matched);
    assert_eq!(build.files[0].state, FileState::Differ);
    s.updater.check();
    let version = s.updater.versions().versions[0].clone();
    assert_eq!(version.offer, Some(Offer::Mismatch));
    let line = version.built.unwrap();
    assert!(
        line.text.starts_with("Собрано вами: не совпало, "),
        "{}",
        line.text
    );
    let refused = s.updater.install_checked(key).unwrap_err();
    assert!(
        format!("{refused:#}").contains("Ваша сборка не совпала"),
        "{refused:#}"
    );
    // The same folder with the EXE of the release: the version is offered.
    std::fs::write(built.join("bin/dodged.exe"), FIXTURE_EXE)?;
    assert!(s.updater.compare_build(manifest, &built)?.matched);
    s.updater.check();
    let version = s.updater.versions().versions[0].clone();
    assert_eq!(version.offer, Some(Offer::Offered));
    assert_eq!(version.conditions.unwrap().built, Some(true));
    // The history carries the same line.
    let history = s.updater.history();
    let hex = hex::encode(manifest);
    let step = history.steps.iter().find(|step| step.manifest == hex);
    assert!(step.unwrap().built.as_ref().unwrap().matched);
    s.updater.install_checked(key)?;
    assert!(s.install().staged().is_some());
    Ok(())
}
