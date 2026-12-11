//! Тесты журнала библиотеки: сбой записи не меняет состояние в памяти,
//! передача паков и восстановление после падения, обновление, откат, удаление
//! и `prune`. Тесты BYOA — в `byoa_tests.rs`.

use super::*;
use std::fs::{File, OpenOptions};

#[test]
fn failed_release_write_does_not_commit_the_in_memory_generation() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut library = library(root.path())?;
    library.start_release(g(5), [1; 32], 1)?;
    let journal = library.journal_path.clone();
    let blocked = root.path().join("file-not-directory");
    fs::write(&blocked, b"own fixture")?;
    library.journal_path = blocked.join("journal.json");
    assert!(library.start_release(g(5), [2; 32], 2).is_err());
    assert_eq!(library.chain(g(5)).unwrap().manifest, [1; 32]);
    library.journal_path = journal;
    library.start_release(g(5), [2; 32], 2)?;
    assert_eq!(library.chain(g(5)).unwrap().manifest, [2; 32]);
    Ok(())
}

fn library(root: &Path) -> Result<PackLibrary> {
    PackLibrary::open(&Paths::for_test(root))
}

/// A schema 2 journal named games by the 4.1 `gameId`: an entry with an
/// identity moves to its GameKey, one without is dropped and its packs
/// are deleted; an older launcher then refuses the schema 3 file.
#[test]
fn a_gameid_journal_moves_to_game_keys() -> Result<()> {
    let root = tempfile::tempdir()?;
    let paths = Paths::for_test(root.path());
    let (kept, lost) = ([1; 32], [2; 32]);
    let state = paths.ensure_state()?;
    paths::ensure_dir(&paths.library_packs())?;
    let library = library(root.path())?;
    for hash in [&kept, &lost] {
        fs::write(library.pack_path(hash), b"x")?;
    }
    drop(library);
    let sale = format!("0:{}", "ab".repeat(32));
    // As an earlier build wrote a prepared release: with the flag `managed`,
    // which is no longer a field of the journal and is not read.
    let release = |pack: &PackHash| serde_json::json!({"manifest": (vec![9u8; 32]), "release_id": 1, "packs": [[pack, 1]], "installed": true, "managed": true, "preparation": "ab".repeat(32)});
    let old = serde_json::json!({
        "schema_version": 2, "moving": [],
        "releases": {"5": release(&kept), "6": release(&lost)},
        "metadata": {"5": {"title": "T", "genre": "", "price": "0", "preview": null}},
        "identities": {"5": {"network": "ton-testnet", "storeRoot": format!("0:{}", "cd".repeat(32)), "gameSale": sale}},
    });
    fs::write(
        state.join("network-installs.json"),
        serde_json::to_vec(&old)?,
    )?;
    let library = PackLibrary::open(&paths)?;
    let key = GameKey([0xab; 32]);
    assert_eq!(library.installed_games(), vec![key]);
    assert_eq!(library.game_metadata(key).unwrap().title, "T");
    assert_eq!(library.identity(key).unwrap().game_sale, sale);
    assert!(library.pack_path(&kept).is_file());
    assert!(
        !library.pack_path(&lost).exists(),
        "an unnamed entry's pack is deleted"
    );
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&library.journal_path)?)?;
    assert_eq!(saved["schema_version"], 3);
    assert!(saved["releases"].get(key.to_hex()).is_some());
    assert!(saved["releases"][key.to_hex()].get("managed").is_none());
    Ok(())
}

/// A release as the library reads it: the hash and bytes of its manifest,
/// the bytes of `content.json` and the package.
type Fixture = (PackHash, Vec<u8>, Vec<u8>, dodged_package::Package);

fn release(blocks: bool, content: &[u8]) -> Result<Fixture> {
    let requires: &[&str] = match blocks {
        true => &["native-windows-x64/1", "blocks/1"],
        false => &["native-windows-x64/1"],
    };
    let bytes = serde_json::to_vec(&serde_json::json!({
        "format":3,"kind":"game","gameKey":"11".repeat(32),"version":"1",
        "requires":requires,"permissions":{},"page":{"title":"x"},
        "payload":{"entrypoint":"game.exe","content":{
            "blake3":hex::encode(blake3::hash(content).as_bytes()),"size":content.len()}}
    }))?;
    let hash = *blake3::hash(&bytes).as_bytes();
    let manifest = dodged_package::Manifest::decode_verified(&hash, &bytes)?;
    let package = dodged_package::Package::new(manifest, content)?;
    Ok((hash, bytes, content.to_vec(), package))
}

/// A release of `blocks/1`: one file `game.exe` cut into the blocks
/// `(hash, pack, zstd, stored)`, each of 100 decoded bytes; the hash of pack
/// `n` is `first + n`.
fn cut(first: u8, blocks: &[(u8, u32, bool, u64)]) -> Result<Fixture> {
    use dodged_package::{Block, Codec, Content, ObjectRef, PackageFile};
    let packs = blocks.iter().map(|block| block.1).max().unwrap_or(0) + 1;
    let pack = |pack: u32| ObjectRef {
        blake3: [first + pack as u8; 32],
        size: blocks.iter().filter(|b| b.1 == pack).map(|b| b.3).sum(),
    };
    let block = |&(hash, pack, zstd, stored): &(u8, u32, bool, u64)| Block {
        size: 100,
        blake3: [hash; 32],
        pack,
        codec: if zstd { Codec::Zstd } else { Codec::Raw },
        stored,
    };
    let content = Content {
        files: vec![PackageFile {
            path: "game.exe".into(),
            size: 100 * blocks.len() as u64,
            blake3: [0xee; 32],
        }],
        blocks: blocks.iter().map(block).collect(),
        packs: (0..packs).map(pack).collect(),
    };
    release(true, &content.encode_blocks()?)
}

/// Installs `fixture` as the release `release_id` of game 5: its
/// descriptors and zeroed packs of the right size are put in the library.
fn install(library: &mut PackLibrary, fixture: &Fixture, release_id: u32) -> Result<()> {
    let (manifest, bytes, content, package) = fixture;
    let content_hash = *blake3::hash(content).as_bytes();
    library.start_release(g(5), *manifest, release_id)?;
    fs::write(library.pack_path(manifest), bytes)?;
    fs::write(library.pack_path(&content_hash), content)?;
    let mut packs = vec![
        (*manifest, bytes.len() as u64),
        (content_hash, content.len() as u64),
    ];
    for pack in &package.content.packs {
        fs::write(library.pack_path(&pack.blake3), vec![0; pack.size as usize])?;
        packs.push((pack.blake3, pack.size));
    }
    library.set_packs(g(5), packs)?;
    library.mark_prepared(g(5), *manifest, "ab".repeat(32))?;
    library.commit_update(g(5))?;
    Ok(())
}

/// The pieces fit a download of their pack: in order, without overlap and
/// inside it.
fn valid(pack: &dodged_package::ObjectRef, base: &[dodged_ipc::BasePiece]) -> bool {
    let spec = dodged_ipc::DownloadSpec {
        library: 0,
        request_id: 1,
        hash: pack.blake3,
        size: dodged_ipc::ObjectSize::Exact(pack.size),
        peers: Vec::new(),
        base: base.to_vec(),
        roots: Vec::new(),
    };
    spec.validate().is_ok()
}

fn piece(pack: u8, from: u64, to: u64, len: u64) -> dodged_ipc::BasePiece {
    dodged_ipc::BasePiece {
        pack: [pack; 32],
        from,
        to,
        len,
    }
}

/// The old form: a block is a whole file.
#[test]
fn update_of_whole_files_reuses_the_installed_pack_of_the_same_files() -> Result<()> {
    /// One pack `pack` holding `first` and `game.exe`, one byte each.
    fn package(pack: PackHash, first: (&str, u8)) -> Result<Fixture> {
        let file = |path: &str, blake3| dodged_package::PackageFile {
            path: path.into(),
            size: 1,
            blake3,
        };
        let content = dodged_package::Content::whole_files(
            vec![file(first.0, [first.1; 32]), file("game.exe", [8; 32])],
            vec![dodged_package::Pack {
                object: dodged_package::ObjectRef {
                    blake3: pack,
                    size: 2,
                },
                members: vec![0, 1],
            }],
        )?
        .encode()?;
        release(false, &content)
    }
    let root = tempfile::tempdir()?;
    let mut library = library(root.path())?;
    let old = [1; 32];
    let new = [2; 32];
    install(&mut library, &package(old, ("a.dat", 9))?, 1)?;
    let (new_manifest, _, _, candidate) = package(new, ("a.dat", 9))?;
    library.start_release(g(5), new_manifest, 2)?;
    library.set_packs(g(5), vec![(new, 2), (new_manifest, 1)])?;
    // The candidate is deliberately absent from the library: the caller
    // read it from the download cache. Both files are the installed ones:
    // one piece, the whole installed pack.
    let whole = BTreeMap::from([(new, vec![dodged_ipc::BasePiece::head(old, 2)])]);
    assert_eq!(library.update_pieces(g(5), &candidate), whole);
    // The same bytes under another path are the same block.
    let (_, _, _, renamed) = package(new, ("b.dat", 9))?;
    assert_eq!(library.update_pieces(g(5), &renamed), whole);
    // A file changed in place is looked for where the installed release
    // keeps it; another file of other bytes is not in the library.
    let (_, _, _, changed) = package(new, ("a.dat", 7))?;
    assert_eq!(library.update_pieces(g(5), &changed), whole);
    let (_, _, _, other) = package(new, ("b.dat", 7))?;
    assert_eq!(
        library.update_pieces(g(5), &other),
        BTreeMap::from([(new, vec![piece(1, 1, 1, 1)])])
    );
    // A pack that is not on disk is no source; one of another size neither.
    let path = library.pack_path(&old);
    fs::write(&path, b"x")?;
    assert!(library.update_pieces(g(5), &candidate).is_empty());
    fs::remove_file(&path)?;
    assert!(library.update_pieces(g(5), &candidate).is_empty());
    // A pack of the new release that the library holds is not downloaded
    // and gets no pieces.
    fs::write(&path, b"xx")?;
    fs::write(library.pack_path(&new), b"xx")?;
    assert!(library.update_pieces(g(5), &candidate).is_empty());
    assert!(!library
        .missing_packs(g(5))
        .iter()
        .any(|(pack, _)| *pack == new));
    Ok(())
}

#[test]
fn update_of_blocks_reuses_the_unchanged_blocks_of_library_packs() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut library = library(root.path())?;
    // Installed: packs 1 (blocks 10..13) and 2 (blocks 14, 15), 60 stored
    // bytes a block.
    let installed = cut(
        1,
        &[
            (10, 0, true, 60),
            (11, 0, true, 60),
            (12, 0, true, 60),
            (13, 0, true, 60),
            (14, 1, true, 60),
            (15, 1, true, 60),
        ],
    )?;
    install(&mut library, &installed, 1)?;
    // The update: block 11 changed (21), block 30 added, block 13 stored
    // in another length, block 14 under another codec, block 15 kept; the
    // packs are cut elsewhere, so every offset moved. Pack 2 is byte for
    // byte the installed one.
    let update = cut(
        2,
        &[
            (10, 1, true, 60),
            (21, 1, true, 50),
            (30, 1, true, 40),
            (12, 1, true, 60),
            (13, 2, true, 61),
            (14, 2, false, 100),
            (15, 2, true, 60),
            (12, 2, true, 60),
            (14, 0, true, 60),
            (15, 0, true, 60),
        ],
    );
    let (manifest, bytes, content, candidate) = update?;
    library.start_release(g(5), manifest, 2)?;
    let packs = candidate.content.packs.iter();
    library.set_packs(g(5), packs.map(|pack| (pack.blake3, pack.size)).collect())?;
    let pieces = library.update_pieces(g(5), &candidate);
    assert_eq!(
        pieces,
        BTreeMap::from([
            ([3; 32], vec![piece(1, 0, 0, 60), piece(1, 120, 150, 60)]),
            ([4; 32], vec![piece(2, 60, 161, 60), piece(1, 120, 221, 60)]),
        ]),
        "exactly the unchanged blocks; other codec or stored length is another block"
    );
    for (pack, base) in &pieces {
        let pack = candidate.content.packs.iter().find(|p| p.blake3 == *pack);
        assert!(valid(pack.unwrap(), base));
    }
    let missing = library.missing_packs(g(5));
    assert_eq!(missing, vec![([3; 32], 210), ([4; 32], 281)]);
    // A pack of the update that is already in the library is a source too.
    fs::write(library.pack_path(&[3; 32]), vec![0; 210])?;
    assert_eq!(
        library.update_pieces(g(5), &candidate)[&[4; 32]],
        vec![piece(2, 60, 161, 60), piece(1, 120, 221, 60)]
    );
    fs::remove_file(library.pack_path(&[1; 32]))?;
    assert_eq!(
        library.update_pieces(g(5), &candidate)[&[4; 32]],
        vec![piece(2, 60, 161, 60), piece(3, 150, 221, 60)]
    );
    // The request of a pack takes the pieces made once for the release,
    // when its descriptors can be read.
    assert_eq!(library.update_base(g(5), &[4; 32]), Vec::new());
    fs::write(library.pack_path(&manifest), bytes)?;
    fs::write(
        library.pack_path(blake3::hash(&content).as_bytes()),
        content,
    )?;
    let made = vec![piece(2, 60, 161, 60), piece(3, 150, 221, 60)];
    assert_eq!(library.update_base(g(5), &[4; 32]), made);
    fs::remove_file(library.pack_path(&[2; 32]))?;
    assert_eq!(library.update_base(g(5), &[4; 32]), made);
    assert_eq!(library.update_base(g(5), &[2; 32]), Vec::new());
    library.drop_update(g(5))?;
    assert_eq!(library.update_base(g(5), &[4; 32]), Vec::new());
    Ok(())
}

#[test]
fn update_keeps_the_longest_pieces_when_there_are_too_many() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut library = library(root.path())?;
    // 5000 kept blocks of 1..=7 stored bytes, each after a new block in the
    // update: no two pieces join. (The hashes repeat; a repeated block is
    // taken where the library holds it first.)
    let kept = |n: u32| ((n % 250) as u8 + 1, 0, true, (n % 7) as u64 + 1);
    let installed: Vec<_> = (0..5000).map(kept).collect();
    install(&mut library, &cut(1, &installed)?, 1)?;
    let update: Vec<_> = (0..5000)
        .flat_map(|n| [(251, 0, true, 3), kept(n)])
        .collect();
    let (manifest, _, _, candidate) = cut(2, &update)?;
    library.start_release(g(5), manifest, 2)?;
    let pack = candidate.content.packs[0];
    library.set_packs(g(5), vec![(pack.blake3, pack.size)])?;
    let pieces = &library.update_pieces(g(5), &candidate)[&pack.blake3];
    assert_eq!(pieces.len(), dodged_ipc::MAX_BASE_PIECES);
    assert!(valid(&pack, pieces));
    let mut lengths: Vec<u64> = (0..5000).map(|n| kept(n).3).collect();
    lengths.sort_by_key(|len| std::cmp::Reverse(*len));
    let longest: u64 = lengths[..dodged_ipc::MAX_BASE_PIECES].iter().sum();
    assert_eq!(pieces.iter().map(|piece| piece.len).sum::<u64>(), longest);
    Ok(())
}

#[test]
fn cancelling_verified_pack_keeps_cache_and_releases_the_pin() -> Result<()> {
    let root = tempfile::tempdir()?;
    let source = root.path().join("source");
    let bytes = vec![3; 70_000];
    let hash = *blake3::hash(&bytes).as_bytes();
    fs::write(&source, &bytes)?;
    assert!(
        VerifiedPack::open(&source, &hash, bytes.len() as u64, |verified| {
            ensure!(verified == 0, "fixture cancellation after first hash chunk");
            Ok(())
        })
        .is_err()
    );
    assert_eq!(fs::read(&source)?, bytes);
    fs::write(&source, &bytes)?;
    let verified = VerifiedPack::open(&source, &hash, bytes.len() as u64, |_| Ok(()))?;
    #[cfg(windows)]
    assert!(
        OpenOptions::new().write(true).open(&source).is_err(),
        "verified handle must deny replacement/writes until commit"
    );
    let destination = root.path().join("installed");
    verified.commit(&destination)?;
    assert!(!source.exists());
    assert_eq!(fs::read(&destination)?, bytes);
    #[cfg(windows)]
    {
        let dacl = dacl_of(&destination);
        assert!(
            dacl.starts_with("D:P") && dacl.ends_with(";;;AC)"),
            "{dacl}"
        );
        assert!(!dacl.contains(";ID;"), "{dacl}");
    }
    Ok(())
}

/// The DACL of `path` in SDDL.
#[cfg(windows)]
fn dacl_of(path: &Path) -> String {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::{
                ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
                SDDL_REVISION_1, SE_FILE_OBJECT,
            },
            DACL_SECURITY_INFORMATION,
        },
    };
    let name = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<u16>>();
    let (mut descriptor, mut text, mut length) = (std::ptr::null_mut(), std::ptr::null_mut(), 0u32);
    // SAFETY: test-only FFI with NUL-terminated input; both buffers freed.
    unsafe {
        assert_eq!(
            GetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut descriptor,
            ),
            0
        );
        assert_ne!(
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                &mut length,
            ),
            0
        );
        let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(text, length as usize));
        LocalFree(text.cast());
        LocalFree(descriptor);
        sddl.trim_end_matches('\0').to_owned()
    }
}

#[test]
fn crash_between_rename_and_ack_recovers_without_download() -> Result<()> {
    let root = tempfile::tempdir()?;
    let cache = root.path().join("cache");
    fs::create_dir_all(&cache)?;
    let bytes = vec![3u8; 70_000];
    let hash = *blake3::hash(&bytes).as_bytes();
    let source = cache.join("pack");
    fs::write(&source, &bytes)?;
    {
        let mut library = library(root.path())?;
        assert!(!library.start_release(g(5), [1; 32], 1)?);
        library.set_packs_prepared(g(5), vec![(hash, bytes.len() as u64)])?;
        let destination = library.begin_move(&hash)?;
        verify_and_move(&source, &destination, &hash, bytes.len() as u64)?;
        // Crash: the role never acknowledged and `finish_move` never ran.
    }
    let library = library(root.path())?;
    assert!(!source.exists());
    let installed = library.pack_path(&hash);
    assert!(fs::metadata(&installed)?.permissions().readonly());
    // Protected, nothing inherited from the cache; AppContainers read.
    #[cfg(windows)]
    {
        let dacl = dacl_of(&installed);
        assert!(
            dacl.starts_with("D:P") && dacl.ends_with(";;;AC)"),
            "{dacl}"
        );
        assert!(!dacl.contains(";ID;"), "{dacl}");
    }
    assert_eq!(library.installed_games(), vec![g(5)]);
    assert!(library.missing_packs(g(5)).is_empty());
    assert_eq!(library.installed_packs(), BTreeSet::from([hash]));
    Ok(())
}

#[test]
fn removal_keeps_packs_shared_with_another_game() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut library = library(root.path())?;
    let (shared, own) = ([7; 32], [8; 32]);
    for (n, packs) in [(1, vec![(shared, 1), (own, 1)]), (2, vec![(shared, 1)])] {
        let game = g(n);
        library.start_release(game, [n; 32], 1)?;
        for (hash, _) in &packs {
            fs::write(library.pack_path(hash), b"x")?;
        }
        library.set_packs_prepared(game, packs)?;
    }
    assert_eq!(library.installed_games(), vec![g(1), g(2)]);
    assert_eq!(library.remove_release(g(1))?, vec![own]);
    assert!(library.pack_path(&shared).is_file());
    assert!(!library.pack_path(&own).exists());
    assert_eq!(library.installed_games(), vec![g(2)]);
    assert!(library.remove_release(g(1))?.is_empty());
    Ok(())
}

/// The packs of a release this launcher published stay when its game is
/// removed, after a reopen too; the packs of another game go.
#[test]
fn removal_keeps_the_packs_of_an_own_release() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut library = library(root.path())?;
    let (published, other) = ([7; 32], [8; 32]);
    for (n, hash) in [(1, published), (2, other)] {
        library.start_release(g(n), [n; 32], 1)?;
        fs::write(library.pack_path(&hash), b"x")?;
        library.set_packs_prepared(g(n), vec![(hash, 1)])?;
    }
    library.keep(&[published])?;
    let paths = library.paths().clone();
    let mut library = PackLibrary::open(&paths)?;
    assert!(library.remove_release(g(1))?.is_empty());
    assert!(library.pack_path(&published).is_file());
    assert_eq!(library.remove_release(g(2))?, vec![other]);
    assert!(!library.pack_path(&other).exists());
    Ok(())
}

#[cfg(windows)]
fn hold_file(path: &Path) -> Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    Ok(OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)?)
}

#[cfg(windows)]
#[test]
fn failed_update_commit_preserves_the_old_release_and_pack_on_retry() -> Result<()> {
    let root = tempfile::tempdir()?;
    let paths = Paths::for_test(root.path());
    let mut library = PackLibrary::open(&paths)?;
    let (old, new) = ([1; 32], [2; 32]);
    library.start_release(g(5), [8; 32], 1)?;
    fs::write(library.pack_path(&old), b"old")?;
    library.set_packs_prepared(g(5), vec![(old, 3)])?;
    library.start_release(g(5), [9; 32], 2)?;
    fs::write(library.pack_path(&new), b"new")?;
    library.set_packs_prepared(g(5), vec![(new, 3)])?;
    let persisted = fs::read(&library.journal_path)?;
    let held = hold_file(&library.journal_path)?;
    for _ in 0..2 {
        assert!(library.commit_update(g(5)).is_err());
        assert_eq!(library.releases()[&g(5)].release_id, 1);
        assert_eq!(library.updates()[&g(5)].release_id, 2);
        assert!(library.pack_path(&old).is_file());
        assert!(library.pack_path(&new).is_file());
        assert_eq!(fs::read(&library.journal_path)?, persisted);
    }
    drop(held);
    // The replaced generation goes with the switch.
    assert_eq!(library.commit_update(g(5))?, vec![old]);
    assert!(!library.pack_path(&old).is_file());
    drop(library);
    let reopened = PackLibrary::open(&paths)?;
    assert_eq!(reopened.releases()[&g(5)].release_id, 2);
    assert!(reopened.releases()[&g(5)].installed);
    assert!(reopened.updates().is_empty());
    Ok(())
}

#[cfg(windows)]
#[test]
fn partial_removal_can_be_retried_without_restarting_the_library() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut library = library(root.path())?;
    let hash = [7; 32];
    library.start_release(g(5), [9; 32], 1)?;
    fs::write(library.pack_path(&hash), b"x")?;
    library.set_packs_prepared(g(5), vec![(hash, 1)])?;
    let held = hold_file(&library.pack_path(&hash))?;
    assert!(library.remove_release(g(5)).is_err());
    assert!(library.releases().is_empty(), "the removal was committed");
    let persisted: Journal = serde_json::from_slice(&fs::read(&library.journal_path)?)?;
    assert!(persisted.releases.is_empty());
    assert!(library.pack_path(&hash).is_file());
    drop(held);
    assert_eq!(library.remove_release(g(5))?, vec![hash]);
    assert!(!library.pack_path(&hash).exists());
    assert!(library.remove_release(g(5))?.is_empty());
    Ok(())
}

#[cfg(windows)]
#[test]
fn failed_metadata_write_can_be_retried_with_identical_metadata() -> Result<()> {
    let root = tempfile::tempdir()?;
    let paths = Paths::for_test(root.path());
    let mut library = PackLibrary::open(&paths)?;
    library.start_release(g(5), [9; 32], 1)?;
    let old = GameMetadata {
        title: "old title".into(),
        genre: "fixture".into(),
        price: "0".into(),
        price_usd: None,
        asset_notice: None,
        open_source: false,
        cover: None,
    };
    library.remember_game(g(5), old.clone())?;
    let new = GameMetadata {
        title: "new title".into(),
        ..old.clone()
    };
    let held = hold_file(&library.journal_path)?;
    assert!(library.remember_game(g(5), new.clone()).is_err());
    assert_eq!(library.game_metadata(g(5)), Some(&old));
    drop(held);
    library.remember_game(g(5), new.clone())?;
    drop(library);
    let reopened = PackLibrary::open(&paths)?;
    assert_eq!(reopened.game_metadata(g(5)), Some(&new));
    Ok(())
}

#[cfg(windows)]
#[test]
fn failed_journal_write_cannot_forget_a_game_or_its_handoff() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut library = library(root.path())?;
    let hash = [7; 32];
    library.start_release(g(5), [9; 32], 1)?;
    library.set_packs_prepared(g(5), vec![(hash, 1)])?;
    let destination = library.begin_move(&hash)?;
    fs::write(&destination, b"x")?;
    let persisted = fs::read(&library.journal_path)?;
    let held = hold_file(&library.journal_path)?;
    assert!(library.finish_move(&hash).is_err());
    assert!(library.journal.moving.contains(&hash));
    assert!(!library.releases()[&g(5)].installed);
    assert!(library.remove_release(g(5)).is_err());
    assert!(library.releases().contains_key(&g(5)));
    assert!(destination.is_file());
    assert_eq!(fs::read(&library.journal_path)?, persisted);
    drop(held);
    library.finish_move(&hash)?;
    assert!(library.journal.moving.is_empty());
    assert!(library.releases()[&g(5)].installed);
    assert_eq!(library.remove_release(g(5))?, vec![hash]);
    Ok(())
}

#[cfg(windows)]
#[test]
fn first_install_can_finalize_a_renamed_pack_after_a_failed_handoff_save() -> Result<()> {
    let root = tempfile::tempdir()?;
    let paths = Paths::for_test(root.path());
    let mut library = PackLibrary::open(&paths)?;
    let (hash, other) = ([7; 32], [8; 32]);
    library.start_release(g(5), [9; 32], 1)?;
    library.set_packs_prepared(g(5), vec![(hash, 1)])?;
    library.begin_move(&other)?;
    fs::write(library.begin_move(&hash)?, b"x")?;
    let held = hold_file(&library.journal_path)?;
    assert!(library.finish_move(&hash).is_err());
    assert!(!library.releases()[&g(5)].installed);
    assert!(library.missing_packs(g(5)).is_empty());
    assert!(library.commit_update(g(5)).is_err());
    assert!(!library.releases()[&g(5)].installed);
    assert!(library.journal.moving.contains(&hash));
    drop(held);
    assert!(library.commit_update(g(5))?.is_empty());
    assert!(library.releases()[&g(5)].installed);
    assert_eq!(library.journal.moving, BTreeSet::from([other]));
    drop(library);
    let reopened = PackLibrary::open(&paths)?;
    assert_eq!(reopened.installed_games(), vec![g(5)]);
    Ok(())
}

#[cfg(windows)]
#[test]
fn removing_a_failed_handoff_cleans_its_pack_and_keeps_shared_handoffs() -> Result<()> {
    let root = tempfile::tempdir()?;
    let paths = Paths::for_test(root.path());
    let mut library = PackLibrary::open(&paths)?;
    let (own, shared) = ([7; 32], [8; 32]);
    library.start_release(g(5), [5; 32], 1)?;
    library.set_packs_prepared(g(5), vec![(own, 1), (shared, 1)])?;
    library.start_release(g(6), [6; 32], 1)?;
    library.set_packs_prepared(g(6), vec![(shared, 1)])?;
    for hash in [own, shared] {
        fs::write(library.begin_move(&hash)?, b"x")?;
    }
    let held = hold_file(&library.journal_path)?;
    assert!(library.finish_move(&own).is_err());
    drop(held);
    assert_eq!(library.remove_release(g(5))?, vec![own]);
    assert!(!library.pack_path(&own).exists());
    assert!(library.pack_path(&shared).is_file());
    assert_eq!(library.journal.moving, BTreeSet::from([shared]));
    drop(library);
    let mut reopened = PackLibrary::open(&paths)?;
    assert!(!reopened.pack_path(&own).exists());
    assert_eq!(reopened.installed_games(), vec![g(6)]);
    assert_eq!(reopened.remove_release(g(6))?, vec![shared]);
    assert!(!reopened.pack_path(&shared).exists());
    Ok(())
}

#[cfg(windows)]
#[test]
fn superseding_a_failed_handoff_retires_its_pack_without_losing_shared_packs() -> Result<()> {
    for updating in [false, true] {
        let root = tempfile::tempdir()?;
        let paths = Paths::for_test(root.path());
        let mut library = PackLibrary::open(&paths)?;
        let (base, abandoned, shared, current) = ([2; 32], [7; 32], [8; 32], [9; 32]);
        if updating {
            library.start_release(g(5), [1; 32], 1)?;
            fs::write(library.pack_path(&base), b"x")?;
            library.set_packs_prepared(g(5), vec![(base, 1)])?;
        }
        library.start_release(g(5), [3; 32], 2)?;
        library.set_packs_prepared(g(5), vec![(abandoned, 1), (shared, 1)])?;
        library.start_release(g(6), [6; 32], 1)?;
        library.set_packs_prepared(g(6), vec![(shared, 1)])?;
        for hash in [abandoned, shared] {
            fs::write(library.begin_move(&hash)?, b"x")?;
        }
        let held = hold_file(&library.journal_path)?;
        assert!(library.finish_move(&abandoned).is_err());
        assert!(library.journal.moving.contains(&abandoned));
        drop(held);

        // TON moves on before the failed handoff has been retried.
        library.start_release(g(5), [4; 32], 3)?;
        assert_eq!(library.journal.moving, BTreeSet::from([shared]));
        assert!(library.pack_path(&abandoned).is_file());
        fs::write(library.pack_path(&current), b"x")?;
        library.set_packs_prepared(g(5), vec![(current, 1)])?;
        assert!(library.commit_update(g(5))?.contains(&abandoned));
        assert!(!library.pack_path(&abandoned).exists());
        assert!(library.pack_path(&shared).is_file());
        assert_eq!(library.journal.moving, BTreeSet::from([shared]));
        drop(library);

        let mut reopened = PackLibrary::open(&paths)?;
        assert_eq!(reopened.releases()[&g(5)].release_id, 3);
        assert!(!reopened.pack_path(&abandoned).exists());
        assert!(reopened.pack_path(&shared).is_file());
        assert!(reopened.prune()?.is_empty());
    }
    Ok(())
}

/// A sharing violation must not discard the remaining cleanup work when
/// another operation saves the same in-memory journal.
#[cfg(windows)]
#[test]
fn failed_prune_survives_a_later_journal_save() -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

    let root = tempfile::tempdir()?;
    let paths = Paths::for_test(root.path());
    let mut library = PackLibrary::open(&paths)?;
    let (first, locked, last) = ([1; 32], [2; 32], [3; 32]);
    library.start_release(g(5), [9; 32], 1)?;
    for hash in [first, locked, last] {
        fs::write(library.pack_path(&hash), b"x")?;
    }
    library.set_packs_prepared(g(5), vec![(first, 1), (locked, 1), (last, 1)])?;
    let held = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(library.pack_path(&locked))?;
    assert!(library.remove_release(g(5)).is_err());
    assert!(!library.pack_path(&first).exists());
    assert!(library.pack_path(&locked).exists());
    assert!(library.pack_path(&last).exists());
    library.start_release(g(6), [8; 32], 1)?;
    drop(library);

    // Startup retries cleanup, but the same lock does not break startup
    // or lose the queue. Once released, an ordinary retry finishes it.
    let mut library = PackLibrary::open(&paths)?;
    assert_eq!(
        library.releases().keys().copied().collect::<Vec<_>>(),
        vec![g(6)]
    );
    drop(held);
    assert_eq!(library.prune()?, vec![locked, last]);
    assert!(!library.pack_path(&locked).exists());
    assert!(!library.pack_path(&last).exists());
    assert!(library.prune()?.is_empty());
    Ok(())
}

#[cfg(windows)]
#[test]
fn open_retries_cleanup_after_removing_the_last_game() -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

    let root = tempfile::tempdir()?;
    let paths = Paths::for_test(root.path());
    let mut library = PackLibrary::open(&paths)?;
    let hash = [7; 32];
    library.start_release(g(5), [9; 32], 1)?;
    fs::write(library.pack_path(&hash), b"x")?;
    library.set_packs_prepared(g(5), vec![(hash, 1)])?;
    let path = library.pack_path(&hash);
    let held = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&path)?;
    assert!(library.remove_release(g(5)).is_err());
    assert!(library.releases().is_empty());
    drop(library);
    drop(held);

    let mut library = PackLibrary::open(&paths)?;
    assert!(library.releases().is_empty());
    assert!(
        !path.exists(),
        "startup must clean up even with no games left"
    );
    assert!(library.prune()?.is_empty());
    Ok(())
}

/// TON never moves a game back: an older `releaseId`, or the same one
/// with another manifest, is not taken as an update.
#[test]
fn older_release_id_is_not_an_update() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut library = library(root.path())?;
    library.start_release(g(5), [1; 32], 2)?;
    fs::write(library.pack_path(&[2; 32]), b"x")?;
    library.set_packs_prepared(g(5), vec![([2; 32], 1)])?;
    assert!(
        library.start_release(g(5), [3; 32], 1).is_err(),
        "downgrade"
    );
    assert!(library.start_release(g(5), [3; 32], 2).is_err(), "same id");
    assert!(library.updates().is_empty());
    assert!(
        library.start_release(g(5), [1; 32], 2)?,
        "installed release"
    );
    assert!(!library.start_release(g(5), [4; 32], 3)?);
    assert_eq!(library.updates()[&g(5)].release_id, 3);
    assert!(
        library.start_release(g(5), [3; 32], 2).is_err(),
        "behind update"
    );
    Ok(())
}

#[test]
fn republishing_active_manifest_rejects_the_cancelled_candidate_on_late_read() -> Result<()> {
    let root = tempfile::tempdir()?;
    let paths = Paths::for_test(root.path());
    let mut library = PackLibrary::open(&paths)?;
    library.start_release(g(5), [1; 32], 1)?;
    fs::write(library.pack_path(&[7; 32]), b"x")?;
    library.set_packs_prepared(g(5), vec![([7; 32], 1)])?;
    library.start_release(g(5), [2; 32], 2)?;

    assert!(library.start_release(g(5), [1; 32], 3)?);
    assert_eq!(library.releases()[&g(5)].release_id, 3);
    assert!(library.updates().is_empty());
    assert!(library.start_release(g(5), [2; 32], 2).is_err());
    assert!(library.start_release(g(5), [1; 32], 1)?);
    assert_eq!(library.releases()[&g(5)].release_id, 3);
    drop(library);

    let mut library = PackLibrary::open(&paths)?;
    assert_eq!(library.releases()[&g(5)].release_id, 3);
    assert!(library.start_release(g(5), [2; 32], 2).is_err());
    Ok(())
}

#[test]
fn republishing_candidate_manifest_remembers_its_latest_release_id() -> Result<()> {
    let root = tempfile::tempdir()?;
    let paths = Paths::for_test(root.path());
    let mut library = PackLibrary::open(&paths)?;
    library.start_release(g(5), [1; 32], 1)?;
    fs::write(library.pack_path(&[7; 32]), b"x")?;
    library.set_packs_prepared(g(5), vec![([7; 32], 1)])?;
    library.start_release(g(5), [2; 32], 2)?;

    assert!(!library.start_release(g(5), [2; 32], 4)?);
    assert_eq!(library.updates()[&g(5)].release_id, 4);
    assert!(library.start_release(g(5), [3; 32], 3).is_err());
    assert!(!library.start_release(g(5), [2; 32], 2)?);
    assert_eq!(library.updates()[&g(5)].release_id, 4);
    drop(library);

    let mut library = PackLibrary::open(&paths)?;
    assert_eq!(library.updates()[&g(5)].release_id, 4);
    assert!(library.start_release(g(5), [3; 32], 3).is_err());
    Ok(())
}

#[test]
fn newer_candidate_replaces_stale_update_after_active_pack_is_lost() -> Result<()> {
    let root = tempfile::tempdir()?;
    let paths = Paths::for_test(root.path());
    let mut library = PackLibrary::open(&paths)?;
    let (lost, active, abandoned, shared, current) = ([4; 32], [5; 32], [6; 32], [7; 32], [8; 32]);
    library.start_release(g(5), [1; 32], 1)?;
    for hash in [lost, active, shared] {
        fs::write(library.pack_path(&hash), b"x")?;
    }
    library.set_packs_prepared(g(5), vec![(lost, 1), (active, 1)])?;
    library.start_release(g(6), [9; 32], 1)?;
    library.set_packs_prepared(g(6), vec![(shared, 1)])?;
    library.start_release(g(5), [2; 32], 2)?;
    library.set_packs_prepared(g(5), vec![(abandoned, 1), (shared, 1)])?;
    fs::write(library.pack_path(&abandoned), b"x")?;

    // Disk loss is noticed at startup while B is still the candidate.
    fs::remove_file(library.pack_path(&lost))?;
    drop(library);
    let mut library = PackLibrary::open(&paths)?;
    assert!(!library.releases()[&g(5)].installed);
    assert_eq!(library.chain(g(5)).unwrap().manifest, [2; 32]);
    library.begin_move(&abandoned)?;

    library.start_release(g(5), [3; 32], 3)?;
    assert_eq!(library.chain(g(5)).unwrap().manifest, [3; 32]);
    assert_eq!(library.releases()[&g(5)].manifest, [1; 32]);
    assert!(!library.journal.moving.contains(&abandoned));
    library.set_packs_prepared(g(5), vec![(current, 1)])?;
    drop(library);

    // Cleanup after a restart retires B, keeps A and other games' refs.
    let mut library = PackLibrary::open(&paths)?;
    assert_eq!(library.chain(g(5)).unwrap().manifest, [3; 32]);
    assert!(!library.pack_path(&abandoned).exists());
    assert!(library.pack_path(&active).exists());
    assert!(library.pack_path(&shared).exists());
    fs::write(library.pack_path(&current), b"x")?;
    assert_eq!(library.commit_update(g(5))?, vec![active]);
    assert_eq!(library.installed_games(), vec![g(5), g(6)]);
    assert!(library.updates().is_empty());
    assert_eq!(library.remove_release(g(5))?, vec![current]);
    assert!(library.pack_path(&shared).exists());
    assert_eq!(library.remove_release(g(6))?, vec![shared]);
    assert!(library.prune()?.is_empty());
    Ok(())
}

/// Without a journal nothing is known to be unused: a pack file the
/// journal never referenced stays; the release an update replaced goes.
#[test]
fn prune_deletes_only_packs_the_journal_stopped_using() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut library = library(root.path())?;
    let (stray, old, new, newest) = ([6; 32], [7; 32], [8; 32], [9; 32]);
    for hash in [stray, old, new, newest] {
        fs::write(library.pack_path(&hash), b"x")?;
    }
    assert!(library.prune()?.is_empty());
    library.start_release(g(5), [1; 32], 1)?;
    library.set_packs_prepared(g(5), vec![(old, 1)])?;
    library.start_release(g(5), [2; 32], 2)?;
    library.set_packs_prepared(g(5), vec![(new, 1)])?;
    assert_eq!(library.commit_update(g(5))?, vec![old]);
    library.start_release(g(5), [3; 32], 3)?;
    library.set_packs_prepared(g(5), vec![(newest, 1)])?;
    assert_eq!(library.commit_update(g(5))?, vec![new]);
    assert!(library.pack_path(&stray).is_file() && library.pack_path(&newest).is_file());
    Ok(())
}

/// A journal of an earlier build kept the generation an update replaced:
/// opening the library retires it and deletes its packs.
#[test]
fn a_kept_previous_generation_of_an_earlier_build_is_removed_at_open() -> Result<()> {
    let root = tempfile::tempdir()?;
    let paths = Paths::for_test(root.path());
    let mut library = PackLibrary::open(&paths)?;
    let (old, new) = ([7; 32], [8; 32]);
    for hash in [old, new] {
        fs::write(library.pack_path(&hash), b"x")?;
    }
    library.start_release(g(5), [1; 32], 1)?;
    library.set_packs_prepared(g(5), vec![(old, 1)])?;
    let journal_path = library.journal_path.clone();
    let journal = |path: &Path| -> Result<serde_json::Value> {
        Ok(serde_json::from_slice(&fs::read(path)?)?)
    };
    let kept = journal(&journal_path)?["releases"][g(5).to_hex()].clone();
    library.start_release(g(5), [2; 32], 2)?;
    library.set_packs_prepared(g(5), vec![(new, 1)])?;
    assert_eq!(library.commit_update(g(5))?, vec![old]);
    drop(library);
    // What the earlier build left: the replaced release and its pack.
    fs::write(
        paths
            .library_packs()
            .join(format!("{}.pack", hex::encode(old))),
        b"x",
    )?;
    let mut saved = journal(&journal_path)?;
    saved["previous"] = serde_json::json!({ g(5).to_hex(): kept });
    fs::write(&journal_path, serde_json::to_vec(&saved)?)?;
    let reopened = PackLibrary::open(&paths)?;
    assert!(
        !reopened.pack_path(&old).is_file(),
        "the kept generation is gone"
    );
    assert!(reopened.pack_path(&new).is_file());
    assert_eq!(reopened.releases()[&g(5)].manifest, [2; 32]);
    Ok(())
}

/// A pack with a second hard link is not moved into the library.
#[test]
fn hard_linked_pack_stays_out_of_library() -> Result<()> {
    let root = tempfile::tempdir()?;
    let library = library(root.path())?;
    let bytes = b"linked pack";
    let hash = *blake3::hash(bytes).as_bytes();
    let source = root.path().join("pack");
    fs::write(&source, bytes)?;
    fs::hard_link(&source, root.path().join("second-name"))?;
    let destination = library.pack_path(&hash);
    let error = verify_and_move(&source, &destination, &hash, bytes.len() as u64).unwrap_err();
    assert!(format!("{error:#}").contains("жёсткие ссылки"), "{error:#}");
    assert!(source.exists() && !destination.exists());
    Ok(())
}

/// B11: a damaged journal does not lock the user out. Its copy is kept as
/// `.bad`, the library opens empty and no pack file is deleted.
#[test]
fn damaged_journal_is_kept_as_bad_and_the_library_opens_empty() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut opened = library(root.path())?;
    let pack = [7; 32];
    fs::write(opened.pack_path(&pack), b"x")?;
    opened.start_release(g(5), [1; 32], 1)?;
    opened.set_packs_prepared(g(5), vec![(pack, 1)])?;
    let journal = opened.journal_path.clone();
    drop(opened);
    for damaged in [&b"{\"schema_version\": 3, \"rele"[..], b"{}"] {
        fs::write(&journal, damaged)?;
        let reopened = library(root.path())?;
        assert!(reopened.releases().is_empty());
        assert!(reopened.pack_path(&pack).is_file());
        let mut bad = journal.clone().into_os_string();
        bad.push(".bad");
        assert_eq!(fs::read(bad)?, damaged);
    }
    // The journal of a newer build is not damage: nothing is replaced.
    fs::write(&journal, b"{\"schema_version\": 99}")?;
    assert!(library(root.path()).is_err());
    assert_eq!(fs::read(&journal)?, b"{\"schema_version\": 99}");
    Ok(())
}

/// An update the player cancelled goes without a trace: the installed
/// release and the packs it shares with the update stay.
#[test]
fn a_dropped_update_leaves_the_installed_release_as_it_was() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut library = library(root.path())?;
    let (shared, old, new) = ([2; 32], [3; 32], [4; 32]);
    for hash in [&shared, &old, &new] {
        fs::write(library.pack_path(hash), b"x")?;
    }
    library.start_release(g(5), [1; 32], 1)?;
    library.set_packs_prepared(g(5), vec![(shared, 1), (old, 1)])?;
    library.start_release(g(5), [9; 32], 2)?;
    library.set_packs_prepared(g(5), vec![(shared, 1), (new, 1)])?;
    assert_eq!(library.drop_update(g(5))?, vec![new]);
    assert!(library.updates().is_empty());
    assert_eq!(library.installed_games(), vec![g(5)]);
    assert_eq!(library.chain(g(5)).unwrap().manifest, [1; 32]);
    assert!(library.pack_path(&shared).is_file() && library.pack_path(&old).is_file());
    // Nothing to drop is not an error, and the release can be offered again.
    assert!(library.drop_update(g(5))?.is_empty());
    assert!(!library.start_release(g(5), [9; 32], 2)?);
    Ok(())
}

/// The identity of the test game `n`.
fn identity_of(n: u8) -> GameIdentity {
    GameIdentity {
        network: "ton-testnet".into(),
        store_root: format!("0:{}", "cd".repeat(32)),
        game_sale: format!("0:{}", hex::encode([n; 32])),
    }
}

/// A new install gets `<library>\common\<title>` in the library it goes to,
/// unique there; its packs are found and pruned in that library, and the
/// folder is forgotten once the removed game is cleaned up.
#[test]
fn a_new_install_gets_its_folder_in_its_library() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut paths = Paths::for_test(root.path());
    let added = root.path().join("D").join("DODGEDLibrary");
    paths.libraries = vec![added.clone()];
    let mut library = PackLibrary::open(&paths)?;
    let common = added.join(crate::libraries::COMMON);
    fs::create_dir_all(common.join("Snow"))?;
    for n in [5, 6, 7] {
        library.bind_identity(g(n), identity_of(n))?;
    }
    library.assign_folder(g(5), &added, "Snow", 13)?;
    library.assign_folder(g(6), &added, "snow", 14)?;
    library.assign_folder(g(7), &paths.library, "Snow", 15)?;
    // A second call keeps the folder it named.
    library.assign_folder(g(5), &paths.library, "Other", 13)?;
    let folder = |n: u8| library.paths().game_folders[&identity_of(n).key().unwrap()].clone();
    assert_eq!(folder(5), common.join("Snow (№13)"));
    assert_eq!(folder(6), common.join("snow (№14)"));
    assert_eq!(folder(7), paths.library.join(crate::libraries::COMMON).join("Snow"));
    assert_eq!(library.game_library(g(5)), added);
    assert_eq!(library.game_library(g(7)), paths.library);
    assert_eq!(library.game_library(g(8)), paths.library);
    assert!(library.library_has_games(&added));
    // The packs of the game lie in its library.
    fs::create_dir_all(added.join("packs"))?;
    library.start_release(g(5), [1; 32], 1)?;
    fs::write(added.join("packs").join(format!("{}.pack", "01".repeat(32))), b"m")?;
    library.set_packs_prepared(g(5), vec![([1; 32], 1)])?;
    assert_eq!(library.installed_games(), vec![g(5)]);
    assert!(library.pack_path(&[1; 32]).starts_with(&added));
    // Kept in the journal across a restart.
    drop(library);
    let mut library = PackLibrary::open(&paths)?;
    assert_eq!(library.game_library(g(5)), added);
    assert_eq!(library.remove_release(g(5))?, vec![[1; 32]]);
    assert!(!added.join("packs").join(format!("{}.pack", "01".repeat(32))).exists());
    // Until the cleanup the folder is known: that is where its files are.
    assert_eq!(library.game_library(g(5)), paths.library, "identity unbound");
    let key = identity_of(5).key()?;
    assert!(library.paths().game_folders.contains_key(&key));
    library.finish_game_cleanup(&identity_of(5))?;
    assert!(!library.paths().game_folders.contains_key(&key));
    Ok(())
}

/// Pure-Raw packs of a library game are compacted into `.slices` pointing into
/// `<library>/common/<game>/releases/<manifest>/files` (deleting the duplicate
/// `.pack`), while kept/shared packs remain `.pack`; updates can read from
/// `.slices`, re-point them to the new release, and removal prunes `.slices`.
#[test]
fn pure_raw_packs_compact_to_slices_and_survive_updates_and_prune() -> Result<()> {
    use dodged_package::{Block, Codec, Content, ObjectRef, Package, PackageFile};
    use std::sync::atomic::AtomicBool;

    let root = tempfile::tempdir()?;
    let mut paths = Paths::for_test(root.path());
    paths.library = paths.app_data.join("library");
    paths.create()?;
    let added = root.path().join("D").join("DODGEDLibrary");
    fs::create_dir_all(&added)?;
    paths.libraries = vec![added.clone()];
    let mut library = PackLibrary::open(&paths)?;
    let packs_dir = paths.packs_of(&added);
    fs::create_dir_all(&packs_dir)?;

    let write_obj = |bytes: &[u8]| -> Result<(PackHash, u64)> {
        let hash = *blake3::hash(bytes).as_bytes();
        fs::write(packs_dir.join(format!("{}.pack", hex::encode(hash))), bytes)?;
        Ok((hash, bytes.len() as u64))
    };

    let exe_bytes = b"MZ raw executable payload for single copy test";
    let asset_bytes = b"raw big asset chunk bytes 1234567890";
    let (p_exe, p_exe_len) = write_obj(exe_bytes)?;
    let (p_asset, p_asset_len) = write_obj(asset_bytes)?;

    let make_release = |game: GameKey,
                        ver: &str,
                        extra: Option<&[u8]>|
     -> Result<(PackHash, u64, Package, Vec<(PackHash, u64)>)> {
        let mut files = vec![
            PackageFile {
                path: "Game.exe".into(),
                size: exe_bytes.len() as u64,
                blake3: *blake3::hash(exe_bytes).as_bytes(),
            },
            PackageFile {
                path: "data.pak".into(),
                size: asset_bytes.len() as u64,
                blake3: *blake3::hash(asset_bytes).as_bytes(),
            },
        ];
        let mut blocks = vec![
            Block {
                size: exe_bytes.len() as u64,
                blake3: *blake3::hash(exe_bytes).as_bytes(),
                pack: 0,
                codec: Codec::Raw,
                stored: exe_bytes.len() as u64,
            },
            Block {
                size: asset_bytes.len() as u64,
                blake3: *blake3::hash(asset_bytes).as_bytes(),
                pack: 1,
                codec: Codec::Raw,
                stored: asset_bytes.len() as u64,
            },
        ];
        let mut packs = vec![
            ObjectRef {
                blake3: p_exe,
                size: p_exe_len,
            },
            ObjectRef {
                blake3: p_asset,
                size: p_asset_len,
            },
        ];
        if let Some(extra_bytes) = extra {
            let (p_extra, p_extra_len) = write_obj(extra_bytes)?;
            files.push(PackageFile {
                path: "patch.bin".into(),
                size: extra_bytes.len() as u64,
                blake3: *blake3::hash(extra_bytes).as_bytes(),
            });
            blocks.push(Block {
                size: extra_bytes.len() as u64,
                blake3: *blake3::hash(extra_bytes).as_bytes(),
                pack: 2,
                codec: Codec::Raw,
                stored: extra_bytes.len() as u64,
            });
            packs.push(ObjectRef {
                blake3: p_extra,
                size: p_extra_len,
            });
        }
        let content_bytes = Content {
            files,
            blocks,
            packs,
        }
        .encode_blocks()?;
        let (content_hash, content_len) = write_obj(&content_bytes)?;
        let manifest_bytes = serde_json::to_vec(&serde_json::json!({
            "format": 3,
            "kind": "game",
            "gameKey": game.to_hex(),
            "version": ver,
            "requires": ["native-windows-x64/1", "blocks/1"],
            "permissions": {},
            "page": {"title": "SingleCopy"},
            "payload": {
                "entrypoint": "Game.exe",
                "content": {"blake3": hex::encode(content_hash), "size": content_len}
            }
        }))?;
        let (manifest_hash, manifest_len) = write_obj(&manifest_bytes)?;
        let pkg = crate::game::read_package(&[packs_dir.clone()], &manifest_hash)?;
        let mut objs: Vec<_> = pkg
            .objects()
            .into_iter()
            .map(|o| (o.blake3, o.size))
            .collect();
        objs.push((manifest_hash, manifest_len));
        Ok((manifest_hash, manifest_len, pkg, objs))
    };

    let (m1, _, pkg1, objs1) = make_release(g(5), "1.0", None)?;
    library.bind_identity(g(5), identity_of(5))?;
    library.assign_folder(g(5), &added, "SingleCopy", 5)?;
    library.start_release(g(5), m1, 1)?;
    library.set_packs(g(5), objs1)?;

    // Kept (published) pack is excluded from releasable/compact; unkept raw pack is included.
    library.keep(&[p_exe])?;
    let releasable = library.releasable_raw_packs(g(5), &m1);
    assert!(releasable.contains(&p_asset));
    assert!(!releasable.contains(&p_exe), "kept pack stays .pack");

    let cancel = AtomicBool::new(false);
    let prepared = crate::game::prepare_releasing(
        library.paths(),
        &identity_of(5),
        &m1,
        &pkg1,
        &BTreeMap::new(),
        None,
        &|h| releasable.contains(&h),
        &mut |_| {},
        &cancel,
        &mut |_| {},
        &mut |_| Ok(()),
    )?;
    // Streaming release removed p_asset.pack and wrote p_asset.slices.
    assert!(!packs_dir.join(format!("{}.pack", hex::encode(p_asset))).exists());
    assert!(packs_dir.join(format!("{}.slices", hex::encode(p_asset))).is_file());
    assert!(packs_dir.join(format!("{}.pack", hex::encode(p_exe))).is_file());
    assert!(library.missing_packs(g(5)).is_empty());
    assert!(library.installed_packs().contains(&p_asset));
    // Runtime directories (`prepared`, `work`, `logs`) live under `<library>/runtime/`,
    // never inside `<library>/common/<Game>` (which is readable by DODGED.Net).
    let game_common = library.game_folder(&identity_of(5)).unwrap();
    assert!(!game_common.join("prepared").exists());
    assert!(!game_common.join("work").exists());
    assert!(!game_common.join("logs").exists());
    assert!(library
        .paths()
        .game_runtime_root(&identity_of(5).key()?)
        .unwrap()
        .join("prepared")
        .is_dir());

    let compacted = library.compact_raw_packs(g(5), &m1)?;
    assert_eq!(compacted, vec![p_asset]);
    library.mark_prepared(g(5), m1, prepared.key)?;
    library.commit_update(g(5))?;
    assert_eq!(library.installed_games(), vec![g(5)]);

    // Update to v2 reusing the compacted p_asset (only .slices exists on disk!) + a new raw pack.
    let (m2, _, pkg2, objs2) = make_release(g(5), "2.0", Some(b"new raw patch file"))?;
    let p_patch = pkg2.content.packs[2].blake3;
    library.start_release(g(5), m2, 2)?;
    library.set_packs(g(5), objs2)?;
    assert!(library.missing_packs(g(5)).is_empty());
    let releasable2 = library.releasable_raw_packs(g(5), &m2);
    assert!(releasable2.contains(&p_patch));
    assert!(
        !releasable2.contains(&p_asset),
        "pack still referenced by active v1 is not stream-deleted during v2 materialize"
    );
    let prepared2 = crate::game::prepare_releasing(
        library.paths(),
        &identity_of(5),
        &m2,
        &pkg2,
        &BTreeMap::new(),
        Some(&m1),
        &|h| releasable2.contains(&h),
        &mut |_| {},
        &cancel,
        &mut |_| {},
        &mut |_| Ok(()),
    )?;
    // compact_raw_packs re-points p_asset.slices to v2 before v1 is pruned.
    let compacted2 = library.compact_raw_packs(g(5), &m2)?;
    assert!(compacted2.contains(&p_asset) && compacted2.contains(&p_patch));
    let slices_v2 = dodged_package::PackSlices::decode(&fs::read(
        packs_dir.join(format!("{}.slices", hex::encode(p_asset))),
    )?)?;
    assert!(slices_v2.base.to_string_lossy().contains(&hex::encode(m2)));
    library.mark_prepared(g(5), m2, prepared2.key)?;
    library.commit_update(g(5))?;

    // Uninstalling removes `.slices` too.
    library.remove_release(g(5))?;
    assert!(!packs_dir.join(format!("{}.slices", hex::encode(p_asset))).exists());
    assert!(!packs_dir.join(format!("{}.slices", hex::encode(p_patch))).exists());
    Ok(())
}

#[test]
fn repoint_slices_leaving_repoints_shared_slices_to_surviving_game() -> Result<()> {
    use dodged_package::{Block, Codec, Content, Hash, ObjectRef, PackageFile};
    use std::sync::atomic::AtomicBool;

    let root = tempfile::tempdir()?;
    let added = root.path().join("LibD");
    fs::create_dir_all(&added)?;
    let mut paths = Paths::for_test(root.path());
    paths.library = paths.app_data.join("library");
    paths.create()?;
    paths.libraries = vec![added.clone()];
    let mut library = PackLibrary::open(&paths)?;
    let packs_dir = library.paths().packs_of(&added);
    fs::create_dir_all(&packs_dir)?;

    let shared_bytes = b"shared pure raw asset payload across two games";
    let write_obj = |bytes: &[u8]| -> Result<(Hash, u64)> {
        let hash = *blake3::hash(bytes).as_bytes();
        fs::write(packs_dir.join(format!("{}.pack", hex::encode(hash))), bytes)?;
        Ok((hash, bytes.len() as u64))
    };
    let (p_shared, p_shared_len) = write_obj(shared_bytes)?;

    let install_game = |library: &mut PackLibrary, n: u8, name: &str| -> Result<Hash> {
        let exe = format!("exe-{n}").into_bytes();
        let (p_exe, p_exe_len) = write_obj(&exe)?;
        // Also exercise duplicate pure-Raw pack hashes in the same manifest (`p_shared` twice!).
        let content_bytes = Content {
            files: vec![
                PackageFile {
                    path: "Game.exe".into(),
                    size: exe.len() as u64,
                    blake3: *blake3::hash(&exe).as_bytes(),
                },
                PackageFile {
                    path: "shared1.pak".into(),
                    size: shared_bytes.len() as u64,
                    blake3: *blake3::hash(shared_bytes).as_bytes(),
                },
                PackageFile {
                    path: "shared2.pak".into(),
                    size: shared_bytes.len() as u64,
                    blake3: *blake3::hash(shared_bytes).as_bytes(),
                },
            ],
            blocks: vec![
                Block {
                    size: exe.len() as u64,
                    blake3: *blake3::hash(&exe).as_bytes(),
                    pack: 0,
                    codec: Codec::Raw,
                    stored: exe.len() as u64,
                },
                Block {
                    size: shared_bytes.len() as u64,
                    blake3: *blake3::hash(shared_bytes).as_bytes(),
                    pack: 1,
                    codec: Codec::Raw,
                    stored: shared_bytes.len() as u64,
                },
                Block {
                    size: shared_bytes.len() as u64,
                    blake3: *blake3::hash(shared_bytes).as_bytes(),
                    pack: 2,
                    codec: Codec::Raw,
                    stored: shared_bytes.len() as u64,
                },
            ],
            packs: vec![
                ObjectRef {
                    blake3: p_exe,
                    size: p_exe_len,
                },
                ObjectRef {
                    blake3: p_shared,
                    size: p_shared_len,
                },
                ObjectRef {
                    blake3: p_shared,
                    size: p_shared_len,
                },
            ],
        }
        .encode_blocks()?;
        let (content_hash, content_len) = write_obj(&content_bytes)?;
        let manifest_bytes = serde_json::to_vec(&serde_json::json!({
            "format": 3,
            "kind": "game",
            "gameKey": g(n).to_hex(),
            "version": "1.0",
            "requires": ["native-windows-x64/1", "blocks/1"],
            "permissions": {},
            "page": {"title": name},
            "payload": {
                "entrypoint": "Game.exe",
                "content": {"blake3": hex::encode(content_hash), "size": content_len}
            }
        }))?;
        let (m, m_len) = write_obj(&manifest_bytes)?;
        let pkg = crate::game::read_package(&[packs_dir.clone()], &m)?;
        let mut objs: Vec<_> = pkg
            .objects()
            .into_iter()
            .map(|o| (o.blake3, o.size))
            .collect();
        objs.push((m, m_len));
        library.bind_identity(g(n), identity_of(n))?;
        library.assign_folder(g(n), &added, name, u64::from(n))?;
        library.start_release(g(n), m, 1)?;
        library.set_packs(g(n), objs)?;
        let cancel = AtomicBool::new(false);
        let prepared = crate::game::prepare_releasing(
            library.paths(),
            &identity_of(n),
            &m,
            &pkg,
            &BTreeMap::new(),
            None,
            &|h| library.can_release_pack_now(g(n), &m, &h),
            &mut |_| {},
            &cancel,
            &mut |_| {},
            &mut |_| Ok(()),
        )?;
        library.mark_prepared(g(n), m, prepared.key)?;
        library.commit_update(g(n))?;
        Ok(m)
    };

    // Game 1 installs with duplicate pure-Raw pack hash (`p_shared` used twice) and compacts it to `.slices`.
    let _m1 = install_game(&mut library, 10, "GameOne")?;
    assert!(!packs_dir.join(format!("{}.pack", hex::encode(p_shared))).exists());
    assert!(packs_dir.join(format!("{}.slices", hex::encode(p_shared))).is_file());

    // Game 2 installs sharing `p_shared` (read directly via Game 1's `.slices`!).
    let _m2 = install_game(&mut library, 11, "GameTwo")?;

    // Uninstalling Game 1 must re-point `p_shared.slices` to Game 2 before deleting Game 1's folder!
    let leaving = library.game_folder(&identity_of(10)).unwrap();
    library.remove_release(g(10))?;
    let (repointed, dropped) = library.repoint_slices_leaving(&leaving)?;
    assert_eq!(repointed, vec![p_shared]);
    assert!(dropped.is_empty());
    let updated = dodged_package::PackSlices::read_file(
        &packs_dir.join(format!("{}.slices", hex::encode(p_shared))),
    )?;
    assert!(updated.base.to_string_lossy().contains("GameTwo"));
    Ok(())
}
