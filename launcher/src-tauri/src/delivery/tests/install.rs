//! Tests of the install handoff: a tampered pack stays out of the library, a
//! failed commit is shown and retried without downloading again. Races and
//! cancellation of a handoff are in `handoff.rs`.

use super::super::*;
use super::*;
use dodged_core::verify_and_move;
use dodged_ipc::{Event, ObjectSize};
use dodged_net::{sealed_object_path, ObjectId};

#[test]
fn tampered_cache_pack_stays_out_of_library_and_fails_in_ui() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, paths) = temp_state(root.path())?;
    let hash = *blake3::hash(b"genuine pack").as_bytes();
    let cache = root.path().join("cache");
    std::fs::create_dir_all(&cache)?;
    let source = sealed_object_path(&cache, ObjectId::from_bytes(hash));
    std::fs::write(&source, b"swapped pack")?;
    state
        .with_library(|library| {
            library.start_release(test_game(5), [1; 32], 1)?;
            mark_installed(library, test_game(5), vec![(hash, 12)])
        })
        .map_err(anyhow::Error::msg)?;
    state.network.lock().unwrap().downloads.insert(
        2,
        DownloadSnapshot {
            state: DownloadState::Completed,
            ..DownloadSnapshot::new(2, Some(test_game(5)), hash, ObjectSize::Exact(12))
        },
    );
    let error = state.install_release(test_game(5), &cache).unwrap_err();
    assert!(error.contains("BLAKE3"), "{error}");
    assert!(source.exists());
    assert!(std::fs::read_dir(paths.library_packs())?.next().is_none());
    let status = state.status();
    assert!(status.installed_games.is_empty());
    assert_eq!(status.downloads[0].state, DownloadState::Failed);
    assert!(status.downloads[0]
        .error
        .as_deref()
        .unwrap()
        .contains("BLAKE3"));
    Ok(())
}

#[test]
fn failed_install_commit_is_visible_and_retries_without_downloading_again() -> anyhow::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    let root = tempfile::tempdir()?;
    let (state, paths) = temp_state(root.path())?;
    let (old, new) = ([3; 32], [4; 32]);
    installed_with_update(&state, old, (new, 1))?;
    state
        .with_library(|library| {
            std::fs::write(library.pack_path(&new), b"y")?;
            // The update is prepared: only its switch is left.
            prepared(library, test_game(5))
        })
        .map_err(anyhow::Error::msg)?;
    let (request_id, old_manifest, unrelated) = {
        let mut network = state.network.lock().unwrap();
        (
            network.reserve(Some(test_game(5)), new, ObjectSize::Exact(1)),
            network.reserve(Some(test_game(5)), [9; 32], ObjectSize::Bounded(100)),
            network.reserve(Some(test_game(6)), [8; 32], ObjectSize::Bounded(100)),
        )
    };
    state.apply_event(Event::DownloadComplete {
        request_id,
        hash: new,
        total_bytes: 1,
        downloaded_bytes: 1,
        providers_used: 1,
    });
    state.apply_event(Event::DownloadFailed {
        request_id: old_manifest,
        hash: [9; 32],
        reason: "earlier manifest attempt".into(),
    });
    state.apply_event(Event::DownloadFailed {
        request_id: unrelated,
        hash: [8; 32],
        reason: "another game's failure".into(),
    });
    let locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(paths.ensure_state()?.join("network-installs.json"))?;
    let error = state
        .install_release(test_game(5), &root.path().join("cache"))
        .unwrap_err();
    let status = state.status();
    let failed = status
        .downloads
        .iter()
        .find(|d| d.request_id == request_id)
        .unwrap();
    assert_eq!(failed.state, DownloadState::Failed);
    assert_eq!(failed.error.as_deref(), Some(error.as_str()));
    assert!(state.queue_release(test_game(5)).is_err());
    state
        .with_library(|library| {
            assert_eq!(library.releases()[&test_game(5)].manifest, [1; 32]);
            assert!(library.pack_path(&old).is_file());
            Ok(())
        })
        .map_err(anyhow::Error::msg)?;
    drop(locked);

    state
        .queue_release(test_game(5))
        .map_err(anyhow::Error::msg)?;
    let status = state.status();
    assert!(status.updating_games.is_empty());
    assert!(status
        .downloads
        .iter()
        .all(|d| d.game != Some(test_game(5)) || d.state != DownloadState::Failed));
    assert!(status
        .downloads
        .iter()
        .any(|d| d.request_id == unrelated && d.state == DownloadState::Failed));
    {
        let network = state.network.lock().unwrap();
        assert!(!network.manifests.contains_key(&old_manifest));
        assert!(network.manifests.contains_key(&unrelated));
    }
    state
        .with_library(|library| {
            assert_eq!(library.releases()[&test_game(5)].manifest, [9; 32]);
            // The replaced generation goes: no previous version is kept.
            assert!(!library.pack_path(&old).is_file());
            assert!(library.pack_path(&new).is_file());
            Ok(())
        })
        .map_err(anyhow::Error::msg)?;
    Ok(())
}

#[test]
fn first_install_retries_a_failed_handoff_commit_without_restart() -> anyhow::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    let root = tempfile::tempdir()?;
    let (state, paths) = temp_state(root.path())?;
    let pack = *blake3::hash(b"ready").as_bytes();
    let cache = root.path().join("cache");
    std::fs::create_dir(&cache)?;
    let source = sealed_object_path(&cache, ObjectId::from_bytes(pack));
    std::fs::write(&source, b"ready")?;
    let destination = state
        .with_library(|library| {
            library.start_release(test_game(5), [1; 32], 1)?;
            mark_installed(library, test_game(5), vec![(pack, 5)])?;
            library.begin_move(&pack)
        })
        .map_err(anyhow::Error::msg)?;
    verify_and_move(&source, &destination, &pack, 5)?;
    let locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(paths.ensure_state()?.join("network-installs.json"))?;
    assert!(state
        .with_library(|library| library.finish_move(&pack))
        .is_err());
    let request_id =
        state
            .network
            .lock()
            .unwrap()
            .reserve(Some(test_game(5)), pack, ObjectSize::Exact(5));
    state.apply_event(Event::DownloadComplete {
        request_id,
        hash: pack,
        total_bytes: 5,
        downloaded_bytes: 5,
        providers_used: 1,
    });
    assert!(state.install_release(test_game(5), &cache).is_err());
    assert_eq!(state.status().downloads[0].state, DownloadState::Failed);
    assert!(state.status().installed_games.is_empty());
    drop(locked);

    state.prepare(test_game(5));
    state
        .queue_release(test_game(5))
        .map_err(anyhow::Error::msg)?;
    assert_eq!(state.status().installed_games, vec![test_game(5)]);
    assert!(state.status().downloads.is_empty());
    // A recovered handoff must not keep an orphan pinned as moving.
    state.uninstall(test_game(5)).map_err(anyhow::Error::msg)?;
    assert!(!destination.exists());
    Ok(())
}

/// M-07: a game whose files cannot be removed now stays queued and does not
/// hold back the removal of the next one.
#[test]
fn a_failed_game_cleanup_does_not_stop_the_queue() -> anyhow::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let root = tempfile::tempdir()?;
    let (state, paths) = temp_state(root.path())?;
    let identity = |n| dodged_core::game::GameIdentity {
        network: "ton-testnet".into(),
        store_root: format!("0:{}", "a".repeat(64)),
        game_sale: format!("0:{}", hex::encode(test_game(n).0)),
    };
    let folder = |n: u64| -> anyhow::Result<std::path::PathBuf> {
        let folder = paths
            .app_data
            .join("local-games")
            .join(identity(n).key()?)
            .join("logs");
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join("Player.log"), b"log")?;
        Ok(folder)
    };
    state
        .with_library(|library| {
            for n in [5, 6] {
                library.bind_identity(test_game(n), identity(n))?;
                library.start_release(test_game(n), [n as u8; 32], 1)?;
                library.remove_release(test_game(n))?;
            }
            Ok(())
        })
        .map_err(anyhow::Error::msg)?;
    let (stuck, freed) = (folder(5)?, folder(6)?);
    // No sharing with delete: Windows refuses to remove this file.
    let locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(stuck.join("Player.log"))?;
    state.cleanup_local_games().map_err(anyhow::Error::msg)?;
    assert!(stuck.exists());
    assert!(!freed.parent().unwrap().exists());
    let pending = state
        .with_library(|library| Ok(library.pending_game_cleanup().to_vec()))
        .map_err(anyhow::Error::msg)?;
    assert_eq!(pending, vec![identity(5)]);
    drop(locked);
    state.cleanup_local_games().map_err(anyhow::Error::msg)?;
    assert!(!stuck.parent().unwrap().exists());
    Ok(())
}

#[test]
fn sharing_status_reports_installing_games_without_leaking_game_text() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    let game = test_game(5);
    let manifest = [4u8; 32];
    let hash = *blake3::hash(b"pack").as_bytes();
    let cache = root.path().join("cache");
    std::fs::create_dir_all(&cache)?;
    std::fs::write(sealed_object_path(&cache, ObjectId::from_bytes(hash)), b"pack")?;
    state
        .with_library(|library| {
            library.start_release(game, manifest, 1)?;
            library.set_packs(game, vec![(hash, 4)])
        })
        .map_err(anyhow::Error::msg)?;

    // 1. Active download keeps verifying out of `installing_games`, then
    //    `reserve_handoff` sets `installing: true` and reports `verifying`.
    let mut entry = DownloadSnapshot::new(10, Some(game), hash, ObjectSize::Exact(4));
    entry.state = DownloadState::Downloading;
    state.network.lock().unwrap().downloads.insert(10, entry);
    assert!(state.is_busy_installing(game));
    assert!(state.status().installing_games.is_empty());

    if let Some(d) = state.network.lock().unwrap().downloads.get_mut(&10) {
        d.state = DownloadState::Completed;
    }
    let handoff = state
        .reserve_handoff(&Event::DownloadComplete {
            request_id: 10,
            hash,
            total_bytes: 4,
            downloaded_bytes: 4,
            providers_used: 1,
        })
        .expect("handoff reserves once all missing packs are completed");
    assert!(state.is_busy_installing(game));
    let status = state.status();
    assert_eq!(status.installing_games.len(), 1);
    assert_eq!(status.installing_games[0].phase, "verifying");

    // 2. `finish_handoff` promotes `pending_prepare` before clearing `installing`,
    //    so status switches seamlessly from `verifying` to `installing`.
    let move_result = state.install_release_handoff(handoff, &cache, || Ok(()));
    assert!(move_result.is_ok(), "{move_result:?}");
    assert!(state.finish_handoff(handoff, &move_result));
    assert!(state.is_busy_installing(game));
    let status = state.status();
    assert_eq!(status.installing_games.len(), 1);
    assert_eq!(status.installing_games[0].phase, "installing");
    assert_eq!(
        status.installing_games[0].message,
        "Распаковка файлов на диск…"
    );

    // 3. Active preparation never copies `from_game == true` text into `InstallingGame`.
    let (token, _) = state
        .begin_operation(game, manifest, Phase::Preparing)
        .map_err(anyhow::Error::msg)?;
    state.advance(
        game,
        token,
        Step::Progress(dodged_core::game::PreparationProgress {
            phase: "verifying".into(),
            label: "Проверка файлов…".into(),
            completed: 50,
            total: Some(100),
            from_game: false,
        }),
    );
    let status = state.status();
    assert_eq!(status.installing_games[0].phase, "verifying");
    assert_eq!(status.installing_games[0].message, "Проверка файлов…");
    assert_eq!(
        (
            status.installing_games[0].completed,
            status.installing_games[0].total
        ),
        (50, Some(100))
    );

    state.advance(
        game,
        token,
        Step::Progress(dodged_core::game::PreparationProgress {
            phase: "preparing".into(),
            label: "EVIL GAME TEXT SHOULD NOT LEAK".into(),
            completed: 1,
            total: Some(2),
            from_game: true,
        }),
    );
    let status = state.status();
    assert_eq!(status.installing_games[0].phase, "installing");
    assert_eq!(
        status.installing_games[0].message,
        "Распаковка файлов на диск…"
    );
    assert!(!status.installing_games[0]
        .message
        .contains("EVIL GAME TEXT"));
    state.finish_operation(game, token, Ok(()));
    assert!(!state.is_busy_installing(game));
    assert!(state.status().installing_games.is_empty());
    Ok(())
}
