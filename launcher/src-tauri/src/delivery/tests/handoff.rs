//! Own synthetic bytes only; no role, Steam installation, wallet or game process.
use super::super::downloads::*;
use super::super::*;
use dodged_core::Paths;
use dodged_ipc::{Event, ObjectHash, ObjectSize, Request};
use dodged_net::{sealed_object_path, ObjectId};
use dodged_sdk_proto::ids::GameKey;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

fn fixture(root: &Path) -> anyhow::Result<(Delivery, InstallHandoff, PathBuf, ObjectHash)> {
    let state = Delivery::alone();
    state
        .open_library(&Paths::for_test(root))
        .map_err(anyhow::Error::msg)?;
    let bytes = vec![7; 64 * 1024];
    let hash = *blake3::hash(&bytes).as_bytes();
    let cache = root.join("cache");
    let source = sealed_object_path(&cache, ObjectId::from_bytes(hash));
    std::fs::create_dir_all(source.parent().unwrap())?;
    std::fs::write(source, &bytes)?;
    state
        .with_library(|library| {
            library.start_release(test_game(5), [1; 32], 1)?;
            mark_installed(library, test_game(5), vec![(hash, bytes.len() as u64)])
        })
        .map_err(anyhow::Error::msg)?;
    let handoff = reserve(&state, test_game(5), [1; 32], hash, bytes.len() as u64);
    Ok((state, handoff, cache, hash))
}

fn reserve(
    state: &Delivery,
    game: GameKey,
    manifest: ObjectHash,
    hash: ObjectHash,
    size: u64,
) -> InstallHandoff {
    let mut network = state.network.lock().unwrap();
    let request_id = network.reserve(Some(game), hash, ObjectSize::Exact(size));
    let entry = network.downloads.get_mut(&request_id).unwrap();
    entry.state = DownloadState::Completed;
    entry.installing = true;
    let removal = network.removals.get(&game).copied().unwrap_or_default();
    drop(network);
    let trigger = InstallTrigger::Downloaded;
    state.install_due(game, manifest, trigger).unwrap();
    InstallHandoff {
        game,
        manifest,
        removal,
        request_id: Some(request_id),
    }
}

#[test]
fn cancelling_local_hash_keeps_cache_and_retry_needs_no_network() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (state, handoff, cache, hash) = fixture(temp.path())?;
    let mut checkpoints = 0;
    let result = state.install_release_handoff(handoff, &cache, || {
        assert!(
            state.installing.try_lock().is_ok(),
            "hash must not hold the transition lock"
        );
        checkpoints += 1;
        if checkpoints == 2 {
            state.cancel_download(handoff.request_id.unwrap())?;
        }
        Ok(())
    });
    assert!(result.is_err());
    assert!(!state.finish_handoff(handoff, &result));
    assert!(sealed_object_path(&cache, ObjectId::from_bytes(hash)).exists());
    assert!(!state
        .with_library(|library| Ok(library.pack_path(&hash).exists()))
        .unwrap());
    let status = state.status();
    assert_eq!(status.downloads[0].state, DownloadState::Failed);
    assert!(!status.downloads[0].installing);
    assert!(!state
        .sent
        .lock()
        .unwrap()
        .iter()
        .any(|r| matches!(r, Request::CancelDownload { .. } | Request::Validate { .. })));

    let retry = reserve(&state, test_game(5), [1; 32], hash, 64 * 1024);
    let result = state.install_release_handoff(retry, &cache, || Ok(()));
    assert!(state.finish_handoff(retry, &result));
    result.map_err(anyhow::Error::msg)?;
    state.prepare(test_game(5));
    assert_eq!(state.status().installed_games, vec![test_game(5)]);
    assert!(!sealed_object_path(&cache, ObjectId::from_bytes(hash)).exists());
    Ok(())
}

#[test]
fn uninstall_or_new_release_during_hash_cannot_commit_the_old_pack() -> anyhow::Result<()> {
    for remove in [false, true] {
        let temp = tempfile::tempdir()?;
        let (state, handoff, cache, hash) = fixture(temp.path())?;
        let mut checkpoints = 0;
        let result = state.install_release_handoff(handoff, &cache, || {
            checkpoints += 1;
            if checkpoints == 2 {
                if remove {
                    state.uninstall(test_game(5))?;
                } else {
                    let _serial = state.installing.lock().unwrap();
                    state.with_library(|library| {
                        library.start_release(test_game(5), [2; 32], 2).map(drop)
                    })?;
                    state.invalidate_game_operation(test_game(5))?;
                    state.cancel_release_downloads(test_game(5))?;
                }
            }
            Ok(())
        });
        assert!(result.is_err());
        assert!(!state.finish_handoff(handoff, &result));
        assert!(sealed_object_path(&cache, ObjectId::from_bytes(hash)).exists());
        assert!(!state
            .with_library(|library| Ok(library.pack_path(&hash).exists()))
            .unwrap());
        assert!(state.status().installed_games.is_empty());
    }
    Ok(())
}

#[test]
fn queued_handoff_can_be_cancelled_before_the_other_games_hash_finishes() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (state, first, cache, hash) = fixture(temp.path())?;
    assert!(
        state
            .reserve_release(test_game(5), vec![(hash, ObjectSize::Exact(64 * 1024))])
            .unwrap()
            .is_none(),
        "a background page refresh must not duplicate a local handoff"
    );
    state
        .with_library(|library| {
            library.start_release(test_game(6), [2; 32], 1)?;
            mark_installed(library, test_game(6), vec![(hash, 64 * 1024)])
        })
        .map_err(anyhow::Error::msg)?;
    let queued = reserve(&state, test_game(6), [2; 32], hash, 64 * 1024);
    let held_by_first = state.handoffs.lock().unwrap();
    let (done, finished) = std::sync::mpsc::channel();
    let worker_state = state.clone();
    let worker_cache = cache.clone();
    let worker = thread::spawn(move || {
        let result = worker_state.install_release_handoff(queued, &worker_cache, || Ok(()));
        worker_state.finish_handoff(queued, &result);
        done.send(result).unwrap();
    });
    state
        .cancel_download(queued.request_id.unwrap())
        .map_err(anyhow::Error::msg)?;
    assert!(
        finished.recv_timeout(Duration::from_secs(2))?.is_err(),
        "queued cancel must finish while A holds the worker slot"
    );
    let network = state.network.lock().unwrap();
    assert!(!network.downloads[&queued.request_id.unwrap()].installing);
    assert!(network.downloads[&first.request_id.unwrap()].installing);
    assert_eq!(
        network.downloads[&first.request_id.unwrap()].state,
        DownloadState::Completed
    );
    drop(network);
    drop(held_by_first);
    worker.join().unwrap();
    let result = state.install_release_handoff(first, &cache, || Ok(()));
    assert!(state.finish_handoff(first, &result));
    result.map_err(anyhow::Error::msg)?;
    Ok(())
}

#[test]
fn shared_pack_is_handed_off_once_and_installing_requests_survive_history_trimming(
) -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (state, first, cache, hash) = fixture(temp.path())?;
    {
        let mut network = state.network.lock().unwrap();
        for n in 0..(FINISHED_KEPT * 3) {
            let id = network.reserve(None, [n as u8; 32], ObjectSize::Exact(1));
            network.downloads.get_mut(&id).unwrap().state = DownloadState::Completed;
        }
        assert!(network.downloads.contains_key(&first.request_id.unwrap()));
    }
    state
        .with_library(|library| {
            library.start_release(test_game(6), [2; 32], 1)?;
            mark_installed(library, test_game(6), vec![(hash, 64 * 1024)])
        })
        .map_err(anyhow::Error::msg)?;
    let second = reserve(&state, test_game(6), [2; 32], hash, 64 * 1024);
    for handoff in [first, second] {
        let result = state.install_release_handoff(handoff, &cache, || Ok(()));
        assert!(state.finish_handoff(handoff, &result));
        result.map_err(anyhow::Error::msg)?;
    }
    state.prepare(test_game(5));
    state.prepare(test_game(6));
    assert_eq!(state.status().installed_games, sorted(&[5, 6]));
    state.uninstall(test_game(5)).map_err(anyhow::Error::msg)?;
    assert!(state
        .with_library(|library| Ok(library.pack_path(&hash).exists()))
        .unwrap());
    Ok(())
}

#[test]
fn partial_object_completion_does_not_rescan_the_library() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (state, handoff, _cache, hash) = fixture(temp.path())?;
    state
        .with_library(|library| {
            mark_installed(library, test_game(5), vec![(hash, 64 * 1024), ([9; 32], 1)])
        })
        .map_err(anyhow::Error::msg)?;
    {
        let mut network = state.network.lock().unwrap();
        network
            .downloads
            .get_mut(&handoff.request_id.unwrap())
            .unwrap()
            .installing = false;
        network.reserve(Some(test_game(5)), [9; 32], ObjectSize::Exact(1));
    }
    let blocked_library = state.library.lock().unwrap();
    let (done, finished) = std::sync::mpsc::channel();
    let worker_state = state.clone();
    let worker = thread::spawn(move || {
        worker_state.install_when_ready(&Event::DownloadComplete {
            request_id: handoff.request_id.unwrap(),
            hash,
            total_bytes: 64 * 1024,
            downloaded_bytes: 64 * 1024,
            providers_used: 1,
        });
        done.send(()).unwrap();
    });
    let result = finished.recv_timeout(Duration::from_secs(2));
    drop(blocked_library);
    worker.join().unwrap();
    assert!(
        result.is_ok(),
        "partial completion should only inspect in-memory reservations"
    );
    assert!(!state.status().downloads[0].installing);
    Ok(())
}

#[test]
fn buffered_network_completion_cannot_revive_a_locally_cancelled_download() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (state, handoff, cache, hash) = fixture(temp.path())?;
    let request_id = handoff.request_id.unwrap();
    let manifest_request = {
        let mut network = state.network.lock().unwrap();
        let entry = network.downloads.get_mut(&request_id).unwrap();
        entry.state = DownloadState::Downloading;
        entry.installing = false;
        network.reserve(
            Some(test_game(5)),
            [1; 32],
            ObjectSize::Bounded(dodged_package::MAX_MANIFEST_BYTES),
        )
    };
    // No role is needed: local cancellation must also survive a failed IPC.
    state
        .cancel_download(manifest_request)
        .map_err(anyhow::Error::msg)?;
    let late = Event::DownloadComplete {
        request_id,
        hash,
        total_bytes: 64 * 1024,
        downloaded_bytes: 64 * 1024,
        providers_used: 1,
    };
    let manifest_complete = Event::DownloadComplete {
        request_id: manifest_request,
        hash: [1; 32],
        total_bytes: 1,
        downloaded_bytes: 1,
        providers_used: 1,
    };
    assert!(state.continue_release(&manifest_complete).is_none());
    state.apply_event(manifest_complete.clone());
    state.install_when_ready(&manifest_complete);
    state.apply_event(late.clone());
    state.install_when_ready(&late);
    let status = state.status();
    assert!(status
        .downloads
        .iter()
        .all(|d| d.state == DownloadState::Failed));
    assert!(!status.downloads[0].installing);
    assert!(status.installed_games.is_empty());
    assert!(sealed_object_path(&cache, ObjectId::from_bytes(hash)).exists());
    assert!(!state
        .restore_requests()
        .iter()
        .any(|request| matches!(request, Request::Download(_))));
    Ok(())
}

#[test]
fn large_release_receipts_survive_catalog_reservation_then_leave_bounded_history(
) -> anyhow::Result<()> {
    for fail in [false, true] {
        let temp = tempfile::tempdir()?;
        let (state, first, cache, hash) = fixture(temp.path())?;
        let mut packs = vec![(hash, 64 * 1024)];
        let mut last = (first.request_id.unwrap(), hash);
        for n in 0..(FINISHED_KEPT + 8) {
            let bytes = format!("own small fixture {n}").into_bytes();
            let hash = *blake3::hash(&bytes).as_bytes();
            std::fs::write(
                sealed_object_path(&cache, ObjectId::from_bytes(hash)),
                &bytes,
            )?;
            packs.push((hash, bytes.len() as u64));
            last = (
                state.network.lock().unwrap().reserve(
                    Some(test_game(5)),
                    hash,
                    ObjectSize::Exact(bytes.len() as u64),
                ),
                hash,
            );
        }
        state
            .with_library(|library| mark_installed(library, test_game(5), packs.clone()))
            .map_err(anyhow::Error::msg)?;
        {
            let mut network = state.network.lock().unwrap();
            for item in network.downloads.values_mut() {
                item.state = DownloadState::Completed;
                item.installing = false;
            }
            // Catalog reservation falls precisely between the final Complete
            // and main's worker reservation, when no installing flag exists yet.
            let catalog = network.reserve(None, [8; 32], ObjectSize::Exact(1));
            network.downloads.get_mut(&catalog).unwrap().state = DownloadState::Completed;
            assert_eq!(
                network
                    .downloads
                    .values()
                    .filter(|d| d.game == Some(test_game(5)))
                    .count(),
                packs.len()
            );
        }
        if fail {
            state.apply_event(Event::DownloadFailed {
                request_id: last.0,
                hash: last.1,
                reason: "own fixture failure".into(),
            });
            let mut network = state.network.lock().unwrap();
            for _ in 0..4 {
                let id = network.reserve(None, [9; 32], ObjectSize::Exact(1));
                network.downloads.get_mut(&id).unwrap().state = DownloadState::Completed;
            }
            network.trim_finished();
            assert!(network.downloads.len() <= FINISHED_KEPT);
        } else {
            let handoff = state
                .reserve_handoff(&Event::DownloadComplete {
                    request_id: last.0,
                    hash: last.1,
                    total_bytes: 1,
                    downloaded_bytes: 1,
                    providers_used: 1,
                })
                .expect("all receipts survive until the handoff reserves them");
            let result = state.install_release_handoff(handoff, &cache, || Ok(()));
            assert!(state.finish_handoff(handoff, &result));
            result.map_err(anyhow::Error::msg)?;
            assert!(state.network.lock().unwrap().downloads.len() <= FINISHED_KEPT);
            state.prepare(test_game(5));
            assert_eq!(state.status().installed_games, vec![test_game(5)]);
        }
    }
    Ok(())
}
