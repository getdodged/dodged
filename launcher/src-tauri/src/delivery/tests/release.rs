//! Tests of following a release: nothing of an installed game changes
//! without the click, a newer release is offered and enabled by its button
//! at once, frozen records, late TON reads, the chain root → descriptors → packs,
//! restarts and tampered objects.

use super::super::release::*;
use super::super::*;
use super::*;
use crate::releases::tests::settled;
use crate::releases::{self, Gate, Read};
use dodged_ipc::{Event, ObjectHash, ObjectSize, Request};
use dodged_net::{
    object_size, sealed_object_path, DirectBlobsProtocol, DirectPeer, ObjectId, PackBlobStore,
    PackStore, PackSwarmDownloader, ServeController, BLOBS_ALPN,
};
use dodged_package::MAX_MANIFEST_BYTES;
use dodged_sdk_proto::ids::GameKey;
use dodged_ton::read::Release;
use iroh::protocol::Router;
use num_bigint::BigUint;
use std::path::Path;
use std::thread;
use std::time::Duration;

#[test]
fn a_click_moves_a_started_chain_to_the_newer_release() -> anyhow::Result<()> {
    for installed in [false, true] {
        for old_is_pack in [false, true] {
            let root = tempfile::tempdir()?;
            let (state, _) = temp_state(root.path())?;
            state
                .with_library(|library| {
                    if installed {
                        library.start_release(test_game(5), [1; 32], 1)?;
                        std::fs::write(library.pack_path(&[4; 32]), b"old")?;
                        mark_installed(library, test_game(5), vec![([4; 32], 3)])?;
                    }
                    library.start_release(test_game(5), [2; 32], 2)?;
                    if old_is_pack {
                        mark_installed(library, test_game(5), vec![([8; 32], 12)])?;
                    }
                    Ok(())
                })
                .map_err(anyhow::Error::msg)?;
            attach_sink_role(&state)?;
            let old_hash = if old_is_pack { [8; 32] } else { [2; 32] };
            let old_size = if old_is_pack {
                ObjectSize::Exact(12)
            } else {
                ObjectSize::Bounded(MAX_MANIFEST_BYTES)
            };
            let old = state
                .network
                .lock()
                .unwrap()
                .reserve(Some(test_game(5)), old_hash, old_size);
            let other = state.network.lock().unwrap().reserve(
                Some(test_game(6)),
                [6; 32],
                ObjectSize::Exact(9),
            );
            let read = |_| {
                Ok(settled(Release {
                    manifest_hash: BigUint::from_bytes_be(&[3; 32]),
                    release_id: 3,
                    activation_at: 0,
                }))
            };
            // The retry of a first download, «Обновить» of an installed game.
            let click = |state: &Delivery| {
                if installed {
                    state.update_release(test_game(5), read)
                } else {
                    state.download_release(test_game(5), read)
                }
            };
            click(&state).map_err(anyhow::Error::msg)?;
            let sent = state.sent.lock().unwrap().clone();
            assert!(
                matches!(sent.first(), Some(Request::CancelDownload { request_id }) if *request_id == old)
            );
            assert!(sent
                .iter()
                .any(|r| matches!(r, Request::Download(d) if d.hash == [3; 32])));
            assert!(!sent.contains(&Request::CancelDownload { request_id: other }));
            let next = state
                .status()
                .downloads
                .into_iter()
                .find(|d| d.game == Some(test_game(5)))
                .unwrap();
            assert_eq!(next.hash, hex::encode([3; 32]));
            assert_eq!(next.state, DownloadState::Downloading);
            // Buffered old terminal events must not resurrect the old generation.
            let stale = completed(old, old_hash);
            assert!(state.continue_release(&stale).is_none());
            state.apply_event(stale);
            state.apply_event(Event::DownloadFailed {
                request_id: old,
                hash: old_hash,
                reason: "cancelled".into(),
            });
            assert!(!state.network.lock().unwrap().downloads.contains_key(&old));
            // The retry of a first download, «Обновить» of an installed game.
            let click = |state: &Delivery| {
                if installed {
                    state.update_release(test_game(5), read)
                } else {
                    state.download_release(test_game(5), read)
                }
            };
            click(&state).map_err(anyhow::Error::msg)?;
            assert_eq!(
                state
                    .sent
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|r| matches!(r, Request::Download(_)))
                    .count(),
                1
            );
            assert_eq!(
                state.status().installed_games.contains(&test_game(5)),
                installed
            );
            state.stop_role().map_err(anyhow::Error::msg)?;
        }
    }
    Ok(())
}

/// A strict release state (the real gate) with game 5 installed
/// at `[1; 32]` and, when `update`, its downloaded update `[2; 32]`.
fn held_fixture(root: &Path, update: bool) -> anyhow::Result<Delivery> {
    let (state, _) = temp_state(root)?;
    hold(&state, update)?;
    Ok(state)
}

fn hold(state: &Delivery, update: bool) -> anyhow::Result<()> {
    state.releases.lock().unwrap().strict = true;
    state
        .with_library(|library| {
            let game = test_game(5);
            library.start_release(game, [1; 32], 1)?;
            std::fs::write(library.pack_path(&[4; 32]), b"old")?;
            mark_installed(library, game, vec![([4; 32], 3)])?;
            if update {
                library.start_release(game, [2; 32], 2)?;
                std::fs::write(library.pack_path(&[5; 32]), b"new")?;
                mark_installed(library, game, vec![([5; 32], 3)])?;
            }
            Ok(())
        })
        .map_err(anyhow::Error::msg)
}

/// TON names release `manifest` (`releaseId` `id`, activated at 1 000);
/// the proof block is `age` seconds later.
fn aged(manifest: u8, id: u32, age: u32) -> Read {
    let mut read = settled(Release {
        manifest_hash: BigUint::from_bytes_be(&[manifest; 32]),
        release_id: id,
        activation_at: 1_000,
    });
    read.at = 1_000 + age;
    read
}

/// Requests to download an object that main sent to the role.
fn asked(state: &Delivery) -> Vec<ObjectHash> {
    let sent = state.sent.lock().unwrap();
    let hash = |request: &Request| match request {
        Request::Download(download) => Some(download.hash),
        _ => None,
    };
    sent.iter().filter_map(hash).collect()
}

fn offer(state: &Delivery) -> Option<releases::Offer> {
    state.update_offer(test_game(5))
}

/// Owner's decision 11.11, policy §2: a newer release of an installed game
/// is only offered. No read of TON, no watch and no «Скачать» fetches it;
/// «Обновить» does, at once — owner's decision 15.11: no hold, even for a
/// release published a minute ago. «Не сейчас» is remembered for that
/// release, and the next one is offered again.
#[test]
fn an_update_is_offered_and_starts_only_by_its_button() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let state = held_fixture(root.path(), false)?;
    attach_sink_role(&state)?;
    let game = test_game(5);
    let untouched = |state: &Delivery| {
        let status = state.status();
        assert!(status.updating_games.is_empty() && status.downloads.is_empty());
        assert_eq!(asked(state), Vec::<ObjectHash>::new());
        assert_eq!(active(state), [1; 32]);
    };
    // The page check, the startup and the watch only read the record.
    state
        .check_release(game, |_| Ok(aged(2, 2, 60)))
        .map_err(anyhow::Error::msg)?;
    state.continue_started(game).map_err(anyhow::Error::msg)?;
    untouched(&state);
    assert_eq!(state.status().available_updates, vec![game]);
    let offered = offer(&state).unwrap();
    assert_eq!((offered.release_id, offered.published_at), (2, 1_000));
    assert_eq!(offered.gate, Gate::Enable);
    assert!(!offered.declined && offered.message.is_none());
    // «Скачать» and its retry never start an update.
    state
        .download_release(game, |_| Ok(aged(2, 2, 60)))
        .map_err(anyhow::Error::msg)?;
    untouched(&state);
    // «Не сейчас» is kept for this release; the mark of the card stays.
    state
        .release_choose(game, ReleaseChoice::Later)
        .map_err(anyhow::Error::msg)?;
    assert!(offer(&state).unwrap().declined);
    assert_eq!(state.status().available_updates, vec![game]);
    untouched(&state);
    state
        .update_release(game, |_| Ok(aged(2, 2, 60)))
        .map_err(anyhow::Error::msg)?;
    // The click fetches the release; the installed one still stands.
    assert_eq!(asked(&state), vec![[2; 32]]);
    assert_eq!(state.status().updating_games, vec![game]);
    assert!(state.status().available_updates.is_empty());
    assert_eq!(active(&state), [1; 32]);
    // Its files arrived: the game switches.
    state
        .with_library(|library| {
            std::fs::write(library.pack_path(&[5; 32]), b"new")?;
            mark_installed(library, game, vec![([5; 32], 3)])
        })
        .map_err(anyhow::Error::msg)?;
    state.queue_release(game).map_err(anyhow::Error::msg)?;
    assert!(state.status().updating_games.is_empty());
    assert_eq!(active(&state), [2; 32]);
    assert_eq!(offer(&state), None);
    // The next release is offered again, loudly.
    state
        .check_release(game, |_| Ok(aged(3, 3, 60)))
        .map_err(anyhow::Error::msg)?;
    let next = offer(&state).unwrap();
    assert_eq!((next.release_id, &next.gate), (3, &Gate::Enable));
    assert!(!next.declined && next.message.is_none());
    assert_eq!(active(&state), [2; 32]);
    state.stop_role().map_err(anyhow::Error::msg)?;
    Ok(())
}

/// An update the player cancels is forgotten whole and offered again; one
/// that TON no longer names is dropped by the next read. The installed
/// release stays in both cases.
#[test]
fn a_cancelled_or_superseded_update_is_dropped_and_the_installed_release_stays(
) -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let state = held_fixture(root.path(), false)?;
    attach_sink_role(&state)?;
    let game = test_game(5);
    let old = |manifest, id| aged(manifest, id, 60);
    state
        .update_release(game, |_| Ok(old(2, 2)))
        .map_err(anyhow::Error::msg)?;
    let request_id = state.status().downloads[0].request_id;
    state
        .cancel_download(request_id)
        .map_err(anyhow::Error::msg)?;
    let status = state.status();
    assert!(status.updating_games.is_empty() && status.downloads.is_empty());
    assert_eq!(status.available_updates, vec![game]);
    assert!(state
        .sent
        .lock()
        .unwrap()
        .contains(&Request::CancelDownload { request_id }));
    assert_eq!(active(&state), [1; 32]);
    // Nothing resumes it: neither the watch nor a restart of the queue.
    state.continue_started(game).map_err(anyhow::Error::msg)?;
    state.queue_release(game).map_err(anyhow::Error::msg)?;
    assert_eq!(asked(&state), vec![[2; 32]]);

    // Started again; TON then names release 3: the started one is dropped
    // and the new one is offered, not fetched.
    state
        .update_release(game, |_| Ok(old(2, 2)))
        .map_err(anyhow::Error::msg)?;
    assert_eq!(state.status().updating_games, vec![game]);
    state
        .check_release(game, |_| Ok(old(3, 3)))
        .map_err(anyhow::Error::msg)?;
    state.continue_started(game).map_err(anyhow::Error::msg)?;
    assert!(state.status().updating_games.is_empty());
    assert_eq!(offer(&state).unwrap().release_id, 3);
    assert_eq!(asked(&state), vec![[2; 32], [2; 32]]);
    // TON back on the installed release: nothing is offered.
    state
        .update_release(game, |_| Ok(old(3, 3)))
        .map_err(anyhow::Error::msg)?;
    state
        .check_release(game, |_| Ok(old(1, 4)))
        .map_err(anyhow::Error::msg)?;
    state.continue_started(game).map_err(anyhow::Error::msg)?;
    let status = state.status();
    assert!(status.updating_games.is_empty() && status.available_updates.is_empty());
    assert_eq!(active(&state), [1; 32]);
    state.stop_role().map_err(anyhow::Error::msg)?;
    Ok(())
}

/// The first install of a release published a minute ago is not held:
/// once its files are in, its preparation may start, with no button.
#[test]
fn a_first_install_of_a_fresh_release_is_enabled_at_once() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    state.releases.lock().unwrap().strict = true;
    let game = test_game(5);
    // The click read TON and the files arrived.
    state
        .with_library(|library| {
            library.start_release(game, [2; 32], 1)?;
            std::fs::write(library.pack_path(&[5; 32]), b"new")?;
            // A native release: enabled by its preparation.
            library.set_packs(game, vec![([5; 32], 3)])
        })
        .map_err(anyhow::Error::msg)?;
    // Without a fresh read nothing runs yet.
    assert_eq!(state.candidate_gate(game, &[2; 32]), Gate::Unchecked);
    state
        .note_release(game, aged(2, 1, 60))
        .map_err(anyhow::Error::msg)?;
    assert_eq!(state.candidate_gate(game, &[2; 32]), Gate::Enable);
    Ok(())
}

/// Protocol §3.7: a frozen record starts no new release, the first
/// install of one is refused, its update is offered with no button and
/// refused, a downloaded update stays held; the installed release stays.
#[test]
fn a_frozen_record_enables_no_new_release() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let state = held_fixture(root.path(), false)?;
    let frozen = |manifest, id| {
        let mut read = aged(manifest, id, 60);
        read.record.frozen = true;
        read
    };
    let error = state
        .download_release(test_game(6), |_| Ok(frozen(3, 1)))
        .unwrap_err();
    assert!(error.contains("заморожена"), "{error}");
    state
        .check_release(test_game(5), |_| Ok(frozen(2, 2)))
        .map_err(anyhow::Error::msg)?;
    assert_eq!(offer(&state).unwrap().gate, Gate::Frozen);
    let error = state
        .update_release(test_game(5), |_| Ok(frozen(2, 2)))
        .unwrap_err();
    assert!(error.contains("заморожена"), "{error}");
    assert!(state.status().updating_games.is_empty());
    assert!(!state
        .sent
        .lock()
        .unwrap()
        .iter()
        .any(|r| matches!(r, Request::Download(_))));
    let state = held_fixture(root.path(), true)?;
    state
        .check_release(test_game(5), |_| Ok(frozen(2, 2)))
        .map_err(anyhow::Error::msg)?;
    state
        .queue_release(test_game(5))
        .map_err(anyhow::Error::msg)?;
    assert_eq!(active(&state), [1; 32]);
    assert!(
        state
            .release_view(test_game(5), None)
            .map_err(anyhow::Error::msg)?
            .frozen
    );
    Ok(())
}

#[test]
fn late_ton_read_cannot_recreate_an_uninstalled_game() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    state
        .with_library(|library| library.start_release(test_game(5), [1; 32], 1).map(drop))
        .map_err(anyhow::Error::msg)?;
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (resume_tx, resume_rx) = std::sync::mpsc::channel();
    let reading = state.clone();
    let task = thread::spawn(move || {
        reading.download_release(test_game(5), |_| {
            entered_tx.send(()).unwrap();
            resume_rx.recv().unwrap();
            Ok(settled(Release {
                manifest_hash: BigUint::from_bytes_be(&[2; 32]),
                release_id: 2,
                activation_at: 0,
            }))
        })
    });
    entered_rx.recv_timeout(Duration::from_secs(3))?;
    state.uninstall(test_game(5)).map_err(anyhow::Error::msg)?;
    resume_tx.send(())?;
    task.join().unwrap().map_err(anyhow::Error::msg)?;
    assert!(state
        .with_library(|library| Ok(library.releases().is_empty()))
        .unwrap());
    assert!(!state
        .sent
        .lock()
        .unwrap()
        .iter()
        .any(|r| matches!(r, Request::Download(_))));
    Ok(())
}

/// A first install the player cancels is marked in the journal, which the
/// start reads to leave it alone; «Скачать» takes the mark off and asks again.
#[test]
fn a_cancelled_first_install_waits_for_the_next_press() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, paths) = temp_state(root.path())?;
    attach_sink_role(&state)?;
    let game = test_game(5);
    let press = || state.download_release(game, |_| Ok(aged(3, 3, 60)));
    press().map_err(anyhow::Error::msg)?;
    let request_id = state.status().downloads[0].request_id;
    state
        .cancel_download(request_id)
        .map_err(anyhow::Error::msg)?;
    assert!(PackLibrary::open(&paths)?.is_cancelled(game), "kept on disk");
    press().map_err(anyhow::Error::msg)?;
    assert!(!state
        .with_library(|library| Ok(library.is_cancelled(game)))
        .unwrap());
    assert_eq!(asked(&state), vec![[3; 32], [3; 32]]);
    state.stop_role().map_err(anyhow::Error::msg)?;
    Ok(())
}

#[test]
fn a_check_does_not_recreate_an_uninstalled_or_resume_a_cancelled_game() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    // 1. A game that is not in the library is not read and not created.
    state
        .check_release(test_game(5), |_| {
            panic!("the check must not read TON for an uninstalled game")
        })
        .map_err(anyhow::Error::msg)?;
    assert!(state
        .with_library(|library| Ok(library.releases().is_empty()))
        .unwrap());

    // 2. A cancelled download with missing packs is read, but neither the
    // check nor the watch starts it again, nor moves it to the newer release.
    state
        .with_library(|library| {
            library.start_release(test_game(5), [1; 32], 1)?;
            mark_installed(library, test_game(5), vec![([2; 32], 128)])?;
            library.set_cancelled(test_game(5), true)
        })
        .map_err(anyhow::Error::msg)?;
    let read = |_| {
        Ok(settled(Release {
            manifest_hash: BigUint::from_bytes_be(&[3; 32]),
            release_id: 2,
            activation_at: 0,
        }))
    };
    state
        .check_release(test_game(5), read)
        .map_err(anyhow::Error::msg)?;
    state
        .continue_started(test_game(5))
        .map_err(anyhow::Error::msg)?;
    assert!(state.status().downloads.is_empty());
    assert_eq!(active(&state), [1; 32]);
    Ok(())
}

/// A first install still downloading when TON names a newer release moves
/// to it at the next read: the replaced release would never be enabled, and
/// its seeders move on to the new one. A lagging read moves nothing.
#[test]
fn a_first_install_moves_to_the_newer_release_before_its_files_are_in() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    attach_sink_role(&state)?;
    let game = test_game(5);
    state
        .with_library(|library| {
            library.start_release(game, [1; 32], 2)?;
            mark_installed(library, game, vec![([2; 32], 128)])
        })
        .map_err(anyhow::Error::msg)?;
    let chain = |state: &Delivery| {
        state
            .with_library(|library| Ok(library.chain(game).map(|chain| chain.manifest)))
            .unwrap()
    };
    // A read older than the started release changes nothing.
    state
        .check_release(game, |_| Ok(aged(9, 1, 60)))
        .map_err(anyhow::Error::msg)?;
    state.continue_started(game).map_err(anyhow::Error::msg)?;
    assert_eq!(chain(&state), Some([1; 32]));
    assert_eq!(asked(&state), Vec::<ObjectHash>::new());
    // TON names release 3: the download moves to it.
    state
        .check_release(game, |_| Ok(aged(3, 3, 60)))
        .map_err(anyhow::Error::msg)?;
    state.continue_started(game).map_err(anyhow::Error::msg)?;
    assert_eq!(chain(&state), Some([3; 32]));
    assert_eq!(asked(&state), vec![[3; 32]]);
    assert!(state.status().installed_games.is_empty());
    state.stop_role().map_err(anyhow::Error::msg)?;
    Ok(())
}

/// The watch reads every record of the library and of the publish journal
/// and offers what it read; a record that did not read makes the pass a
/// miss, which the watch repeats in `RETRY` rather than in `WATCH`.
#[test]
fn the_watch_offers_what_it_reads_and_reports_a_miss() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let state = held_fixture(root.path(), false)?;
    let game = test_game(5);
    assert!(!state.watch_releases(|_| anyhow::bail!("liteserver did not answer")));
    assert_eq!(offer(&state), None);
    assert!(state.watch_releases(|_| Ok(aged(2, 2, 60))));
    assert_eq!(offer(&state).unwrap().release_id, 2);
    assert_eq!(state.status().available_updates, vec![game]);
    assert!(state.status().downloads.is_empty(), "nothing is fetched");
    assert_eq!(active(&state), [1; 32]);
    // A record of the publish journal that does not read is a miss too.
    crate::delivery::lock(&state.releases).journal_publish(test_game(6), [6; 32])?;
    let journal_missed = |key| {
        anyhow::ensure!(key == game, "liteserver did not answer");
        Ok(aged(2, 2, 60))
    };
    assert!(!state.watch_releases(journal_missed));
    // Per-record retry: retrying only the missed journal record does not re-read
    // the already healthy library game.
    let seen = std::sync::Mutex::new(Vec::new());
    let filter: std::collections::HashSet<_> = [test_game(6)].into_iter().collect();
    let still_missed = state.watch_releases_step(Some(&filter), |key| {
        seen.lock().unwrap().push(key);
        Ok(aged(2, 2, 60))
    });
    assert!(still_missed.is_empty());
    assert_eq!(*seen.lock().unwrap(), vec![test_game(6)]);
    Ok(())
}

/// Fake TON source: a settled current release of game 5.
fn fake_release(manifest: &[u8]) -> impl FnOnce(GameKey) -> anyhow::Result<Read> {
    let root = *blake3::hash(manifest).as_bytes();
    move |game| {
        anyhow::ensure!(game == test_game(5), "unknown game {game}");
        Ok(settled(Release {
            manifest_hash: BigUint::from_bytes_be(&root),
            release_id: 1,
            activation_at: 0,
        }))
    }
}

/// TON release (fake source) -> root over loopback, bounded and checked
/// by `manifestHash` -> its content.json -> the files -> objects on disk
/// equal the source.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn release_chain_downloads_verified_manifest_content_and_files() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let core = (0..300_000).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    let extra = vec![7u8; 40_000];
    let key = [5; 32];
    let (manifest, content) = v3_package(
        &key,
        &[("Game.exe", &core), ("extra.bin", &extra)],
        None,
        serde_json::json!({"title": "Fixture"}),
    );
    let oversized = vec![1u8; MAX_MANIFEST_BYTES as usize + 1];

    let provider_store = PackStore::open(root.path().join("provider"))?.with_free_space_reserve(0);
    for bytes in [&manifest, &content, &core, &extra, &oversized] {
        let id = ObjectId::from_bytes(*blake3::hash(bytes).as_bytes());
        provider_store.create(id, bytes.len() as u64)?;
        provider_store.write_range(id, 0, bytes)?;
    }
    let provider = Router::builder(loopback_endpoint().await?)
        .accept(
            BLOBS_ALPN,
            DirectBlobsProtocol::with_controller(
                &PackBlobStore::new(provider_store),
                ServeController::new(Default::default())?,
            ),
        )
        .spawn();
    let peers = vec![DirectPeer::new(loopback(provider.endpoint()))];
    let client = loopback_endpoint().await?;
    let client_root = root.path().join("client");
    let store = PackStore::open(&client_root)?.with_free_space_reserve(0);
    // The role's download task: verified size first, then the swarm.
    let fetch = |hash: ObjectHash, size: ObjectSize| {
        let (client, store, peers) = (client.clone(), store.clone(), peers.clone());
        async move {
            let object = ObjectId::from_bytes(hash);
            let size = object_size(&client, &store, &peers, object, size).await?;
            PackSwarmDownloader::new(client, store, peers)?
                .download(object, size)
                .await
        }
    };

    let hash = |bytes: &[u8]| *blake3::hash(bytes).as_bytes();
    let (manifest_hash, _) =
        release_manifest(test_game(5), &fake_release(&manifest)(test_game(5))?)
            .map_err(anyhow::Error::msg)?;
    fetch(manifest_hash, ObjectSize::Bounded(MAX_MANIFEST_BYTES)).await?;
    let dirs = [client_root.clone()];
    let plan = release_plan(&dirs, &manifest_hash, &key).map_err(anyhow::Error::msg)?;
    assert_eq!(
        plan,
        ReleasePlan::Descriptors(vec![(hash(&content), content.len() as u64)])
    );
    // The root of another record is refused.
    let error = release_plan(&dirs, &manifest_hash, &[6; 32]).unwrap_err();
    assert!(error.contains("another record"), "{error}");
    fetch(hash(&content), ObjectSize::Exact(content.len() as u64)).await?;
    let plan = release_plan(&dirs, &manifest_hash, &key).map_err(anyhow::Error::msg)?;
    let expected = vec![
        (hash(&content), content.len() as u64),
        (hash(&core), core.len() as u64),
        (hash(&extra), extra.len() as u64),
        (manifest_hash, manifest.len() as u64),
    ];
    assert_eq!(plan, ReleasePlan::Objects(expected));
    for bytes in [&core, &extra] {
        fetch(hash(bytes), ObjectSize::Exact(bytes.len() as u64)).await?;
        let path = sealed_object_path(&client_root, ObjectId::from_bytes(hash(bytes)));
        assert_eq!(&std::fs::read(path)?, bytes);
    }

    // A root over 128 KiB is refused by its verified size, before download.
    let (too_big, _) = release_manifest(test_game(5), &fake_release(&oversized)(test_game(5))?)
        .map_err(anyhow::Error::msg)?;
    let error = fetch(too_big, ObjectSize::Bounded(MAX_MANIFEST_BYTES))
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("exceeds the bound"),
        "{error:#}"
    );
    assert!(store.status(ObjectId::from_bytes(too_big)).is_err());
    provider.shutdown().await?;
    client.close().await;
    Ok(())
}

/// The release chain is in the install journal: after a launcher restart
/// only the manifest or the packs missing from the library are queued.
#[test]
fn restart_mid_release_resumes_missing_packs() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    let (have, need) = ([2; 32], [3; 32]);
    state
        .with_library(|library| {
            library.start_release(test_game(5), [1; 32], 1)?;
            std::fs::write(library.pack_path(&have), b"x")?;
            mark_installed(library, test_game(5), vec![(have, 1), (need, 9)])?;
            library.start_release(test_game(6), [6; 32], 1).map(drop)
        })
        .map_err(anyhow::Error::msg)?;
    drop(state);

    let (restarted, _) = temp_state(root.path())?;
    let pending = |game| restarted.pending_downloads(game).unwrap();
    assert_eq!(pending(test_game(5)), vec![(need, ObjectSize::Exact(9))]);
    let manifest = ObjectSize::Bounded(MAX_MANIFEST_BYTES);
    assert_eq!(pending(test_game(6)), vec![([6; 32], manifest)]);
    assert!(restarted.status().installed_games.is_empty());
    Ok(())
}

/// A crash between the packs of an update reaching the library and the
/// switch: after a restart the game is still on release 1 with its packs,
/// and the update continues to the switch.
#[test]
fn crash_before_switch_keeps_old_release_and_continues() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    let (old, new) = ([3; 32], [4; 32]);
    installed_with_update(&state, old, (new, 1))?;
    let pending = state
        .pending_downloads(test_game(5))
        .map_err(anyhow::Error::msg)?;
    assert_eq!(pending, vec![(new, ObjectSize::Exact(1))]);
    state
        .with_library(|library| Ok(std::fs::write(library.pack_path(&new), b"y")?))
        .map_err(anyhow::Error::msg)?;
    drop(state); // the launcher dies before the switch

    let (restarted, _) = temp_state(root.path())?;
    let status = restarted.status();
    assert_eq!(
        (status.installed_games, status.updating_games),
        (vec![test_game(5)], vec![test_game(5)])
    );
    restarted
        .with_library(|library| {
            assert_eq!(library.releases()[&test_game(5)].manifest, [1; 32]);
            assert!(library.pack_path(&old).is_file());
            Ok(())
        })
        .map_err(anyhow::Error::msg)?;
    // Resume: nothing is missing any more, so the update, once prepared,
    // switches.
    restarted.prepare(test_game(5));
    restarted
        .queue_release(test_game(5))
        .map_err(anyhow::Error::msg)?;
    assert!(restarted.status().updating_games.is_empty());
    restarted
        .with_library(|library| {
            assert_eq!(library.releases()[&test_game(5)].manifest, [9; 32]);
            assert!(
                !library.pack_path(&old).is_file(),
                "the replaced release goes"
            );
            assert!(library.pack_path(&[2; 32]).is_file());
            Ok(())
        })
        .map_err(anyhow::Error::msg)?;
    Ok(())
}

#[test]
fn tampered_update_pack_does_not_switch() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    let new = *blake3::hash(b"genuine pack").as_bytes();
    installed_with_update(&state, [3; 32], (new, 12))?;
    let cache = root.path().join("cache");
    std::fs::create_dir_all(&cache)?;
    std::fs::write(
        sealed_object_path(&cache, ObjectId::from_bytes(new)),
        b"swapped pack",
    )?;
    let error = state.install_release(test_game(5), &cache).unwrap_err();
    assert!(error.contains("BLAKE3"), "{error}");
    let status = state.status();
    assert_eq!(
        (status.installed_games, status.updating_games),
        (vec![test_game(5)], vec![test_game(5)])
    );
    state
        .with_library(|library| {
            assert_eq!(library.releases()[&test_game(5)].manifest, [1; 32]);
            assert!(library.pack_path(&[3; 32]).is_file());
            assert!(!library.pack_path(&new).exists());
            Ok(())
        })
        .map_err(anyhow::Error::msg)?;
    Ok(())
}

#[test]
fn manifest_object_with_wrong_hash_is_rejected_before_parsing() {
    let root = tempfile::tempdir().expect("tempdir");
    let claimed = [9; 32];
    let path = sealed_object_path(root.path(), ObjectId::from_bytes(claimed));
    std::fs::write(path, b"{\"format\": 3}").expect("write object");
    let error = release_plan(&[root.path().to_path_buf()], &claimed, &[5; 32]).unwrap_err();
    assert!(error.contains("manifestHash"), "{error}");
    let mut empty = settled(Release {
        manifest_hash: BigUint::from(1u8),
        release_id: 1,
        activation_at: 0,
    });
    empty.record.current = None;
    assert!(release_manifest(test_game(5), &empty).is_err());
}

/// TON changed during the manifest download: the chain now waits for
/// another manifest, so the arrived one does not touch the journal.
#[test]
fn manifest_the_chain_does_not_expect_is_dropped() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    state
        .with_library(|library| library.start_release(test_game(5), [1; 32], 2).map(drop))
        .map_err(anyhow::Error::msg)?;
    let request_id = state.network.lock().unwrap().reserve(
        Some(test_game(5)),
        [9; 32],
        ObjectSize::Bounded(MAX_MANIFEST_BYTES),
    );
    assert!(state
        .continue_release(&completed(request_id, [9; 32]))
        .is_none());
    assert!(state.network.lock().unwrap().manifests.is_empty());
    state
        .with_library(|library| {
            let chain = library.chain(test_game(5)).expect("chain");
            assert_eq!((chain.manifest, chain.packs.len()), ([1; 32], 0));
            Ok(())
        })
        .map_err(anyhow::Error::msg)
}

/// N6: a release needs room for the packs still to download, for its files
/// laid out beside them and for the reserve; a shortage is an error before
/// the first pack is requested.
#[test]
fn release_needs_room_for_packs_and_their_layout() {
    const GIB: u64 = 1 << 30;
    // Packs of 20 GiB that hold 60 GiB of files (`blocks/1`): 20 to
    // download, 60 to lay out, 1 in reserve.
    assert!(release_space(20 * GIB, 60 * GIB, 81 * GIB).is_ok());
    assert!(
        release_space(20 * GIB, 60 * GIB, 81 * GIB - 1).is_err(),
        "twice the packs is not the room the files need"
    );
    // A first install of 60 GiB stored as it is: 60 to download, 60 to lay
    // out, 1 in reserve.
    assert!(release_space(60 * GIB, 60 * GIB, 121 * GIB).is_ok());
    let short = release_space(60 * GIB, 60 * GIB, 121 * GIB - 1).unwrap_err();
    assert!(
        short.contains("121.0") && short.contains("Недостаточно места"),
        "{short}"
    );
    assert!(
        release_space(60 * GIB, 60 * GIB, 70 * GIB).is_err(),
        "the packs alone fit"
    );
    // An update that reuses 59 of 60 GiB still lays every file out again.
    assert!(release_space(GIB, 60 * GIB, 62 * GIB).is_ok());
    assert!(release_space(GIB, 60 * GIB, 61 * GIB).is_err());
    assert!(
        release_space(u64::MAX, u64::MAX, u64::MAX - 1).is_err(),
        "no overflow"
    );
}

/// The files of a release are counted from its `content.json`, not from its
/// packs: a pack of 100 bytes holds 3 MiB of files here. A release whose
/// descriptors are not on the disk has no such count.
#[test]
fn the_files_of_a_release_are_counted_from_its_content() -> anyhow::Result<()> {
    use dodged_package::{Block, Codec, Content, ObjectRef, PackageFile};
    let object = |bytes: &[u8]| ObjectRef {
        blake3: *blake3::hash(bytes).as_bytes(),
        size: bytes.len() as u64,
    };
    let sizes = [3 * 1024 * 1024, 0, 5];
    let file = |(index, size): (usize, &u64)| PackageFile {
        path: format!("Game{index}.exe"),
        size: *size,
        blake3: *blake3::hash(&vec![index as u8; *size as usize]).as_bytes(),
    };
    let content = Content {
        files: sizes.iter().enumerate().map(file).collect(),
        blocks: vec![Block {
            size: sizes.iter().sum(),
            blake3: [5; 32],
            pack: 0,
            codec: Codec::Zstd,
            stored: 100,
        }],
        packs: vec![ObjectRef {
            blake3: [6; 32],
            size: 100,
        }],
    }
    .encode_blocks()?;
    let manifest = serde_json::to_vec(&serde_json::json!({"format":3,"kind":"game",
        "gameKey":hex::encode([7u8; 32]),"version":"fixture",
        "requires":["native-windows-x64/1","blocks/1"],"permissions":{},"page":{"title":"x"},
        "payload":{"entrypoint":"Game0.exe","content":object(&content)}}))?;
    let root = tempfile::tempdir()?;
    let dirs = [root.path().to_path_buf()];
    let hash = object(&manifest).blake3;
    assert_eq!(release_files(&dirs, &hash), None, "no descriptors yet");
    for bytes in [&manifest, &content] {
        let name = format!("{}.pack", hex::encode(object(bytes).blake3));
        std::fs::write(root.path().join(name), bytes)?;
    }
    let empty = std::collections::BTreeSet::new();
    assert_eq!(release_files(&dirs, &hash), Some(3 * 1024 * 1024 + 5));
    assert_eq!(
        super::super::release::release_extra_space(&dirs, &hash, &empty),
        Some(3 * 1024 * 1024 + 5),
        "zstd-compressed files still need extra space beside their pack"
    );

    // Pure-Raw packs spanning >512 MiB only need 1 pack of headroom beyond the download.
    let pack_len = dodged_package::MAX_PACK_BYTES;
    let raw_content = Content {
        files: vec![PackageFile {
            path: "Game.exe".into(),
            size: 2 * pack_len,
            blake3: [8; 32],
        }],
        blocks: vec![
            Block {
                size: dodged_package::MAX_BLOCK_BYTES,
                blake3: [9; 32],
                pack: 0,
                codec: Codec::Raw,
                stored: dodged_package::MAX_BLOCK_BYTES,
            };
            (2 * pack_len / dodged_package::MAX_BLOCK_BYTES) as usize
        ]
        .into_iter()
        .enumerate()
        .map(|(i, mut b)| {
            b.pack = if (i as u64) < pack_len / dodged_package::MAX_BLOCK_BYTES {
                0
            } else {
                1
            };
            b
        })
        .collect(),
        packs: vec![
            ObjectRef {
                blake3: [10; 32],
                size: pack_len,
            },
            ObjectRef {
                blake3: [11; 32],
                size: pack_len,
            },
        ],
    }
    .encode_blocks()?;
    let raw_manifest = serde_json::to_vec(&serde_json::json!({"format":3,"kind":"game",
        "gameKey":hex::encode([7u8; 32]),"version":"raw",
        "requires":["native-windows-x64/1","blocks/1"],"permissions":{},"page":{"title":"x"},
        "payload":{"entrypoint":"Game.exe","content":object(&raw_content)}}))?;
    for bytes in [&raw_manifest, &raw_content] {
        let name = format!("{}.pack", hex::encode(object(bytes).blake3));
        std::fs::write(root.path().join(name), bytes)?;
    }
    let raw_hash = object(&raw_manifest).blake3;
    let both_raw: std::collections::BTreeSet<_> = [[10; 32], [11; 32]].into_iter().collect();
    assert_eq!(release_files(&dirs, &raw_hash), Some(2 * pack_len));
    assert_eq!(
        super::super::release::release_extra_space(&dirs, &raw_hash, &both_raw),
        Some(pack_len),
        "pure-Raw packs stream-delete during install and need at most one pack of headroom"
    );
    assert_eq!(
        super::super::release::release_extra_space(&dirs, &raw_hash, &empty),
        Some(2 * pack_len),
        "pinned/update pure-Raw packs cannot stream-delete and require full target file space"
    );
    Ok(())
}

/// N6 through the queue: a chain whose packs do not fit the disk fails at
/// once with the reason, and nothing is requested from the network.
#[test]
fn a_release_that_does_not_fit_is_refused_before_its_download() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    state
        .with_library(|library| {
            library.start_release(test_game(6), [3; 32], 1)?;
            mark_installed(library, test_game(6), vec![([9; 32], u64::MAX / 4)])
        })
        .map_err(anyhow::Error::msg)?;
    let refused = state.queue_release(test_game(6)).unwrap_err();
    assert!(refused.contains("Недостаточно места"), "{refused}");
    let network = state.network.lock().unwrap();
    assert!(network.downloads.is_empty(), "nothing was queued");
    Ok(())
}

/// `held_objects` protects child objects of published manifests from eviction.
#[test]
fn published_children_are_held() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let state = held_fixture(root.path(), false)?;
    attach_sink_role(&state)?;
    let game = test_game(5);

    // Child objects of a published curator-list manifest stay in `held_objects`.
    let packs_dir = state
        .with_library(|library| Ok(library.paths().library_packs()))
        .map_err(anyhow::Error::msg)?;
    std::fs::create_dir_all(&packs_dir)?;
    let list_bytes = br#"{"picks":[],"labels":[]}"#;
    let list_hash = *blake3::hash(list_bytes).as_bytes();
    std::fs::write(
        packs_dir.join(format!("{}.pack", hex::encode(list_hash))),
        list_bytes,
    )?;
    let header_hash = *blake3::hash(b"header").as_bytes();
    let hero_hash = *blake3::hash(b"hero").as_bytes();
    let manifest_bytes = serde_json::to_vec(&serde_json::json!({
        "format": 3,
        "kind": "curator-list",
        "gameKey": game.to_hex(),
        "version": "1",
        "requires": [],
        "permissions": {},
        "page": {
            "title": "Свой список",
            "header": {"blake3": hex::encode(header_hash), "size": 6},
            "hero": {"blake3": hex::encode(hero_hash), "size": 4}
        },
        "payload": {
            "list": {"blake3": hex::encode(list_hash), "size": list_bytes.len()},
            "objects": []
        }
    }))?;
    let manifest_hash = *blake3::hash(&manifest_bytes).as_bytes();
    std::fs::write(
        packs_dir.join(format!("{}.pack", hex::encode(manifest_hash))),
        &manifest_bytes,
    )?;
    crate::delivery::lock(&state.releases).journal_publish(game, manifest_hash)?;
    let held = state.held_objects().expect("held objects");
    assert!(held.contains(&manifest_hash));
    assert!(held.contains(&list_hash));
    for image in [&header_hash, &hero_hash] {
        assert!(held.contains(image), "page images stay held");
    }
    state.stop_role().map_err(anyhow::Error::msg)?;
    Ok(())
}

#[test]
fn release_watch_retry_backoff_escalates_to_five_minutes() {
    assert_eq!(retry_backoff(0), Duration::from_secs(60));
    assert_eq!(retry_backoff(1), Duration::from_secs(120));
    assert_eq!(retry_backoff(2), Duration::from_secs(240));
    assert_eq!(retry_backoff(3), Duration::from_secs(300));
    assert_eq!(retry_backoff(10), Duration::from_secs(300));
}
