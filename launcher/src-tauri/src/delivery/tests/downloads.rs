//! Tests of the download queue: progress cannot revive an entry, a release is
//! reserved once, removal cancels, finished entries are bounded.

use super::super::downloads::*;
use super::super::*;
use super::*;
use dodged_ipc::{Event, ObjectSize, Request};
use dodged_package::MAX_MANIFEST_BYTES;
use std::thread;

#[test]
fn progress_cannot_revive_terminal_or_removed_downloads() {
    let state = Delivery::alone();
    for terminal in [DownloadState::Completed, DownloadState::Failed] {
        let mut download =
            DownloadSnapshot::new(7, Some(test_game(5)), [1; 32], ObjectSize::Exact(32));
        download.state = terminal;
        download.verified_bytes = 32;
        state.network.lock().unwrap().downloads.insert(7, download);
        state.apply_event(Event::DownloadProgress {
            request_id: 7,
            hash: [1; 32],
            verified_bytes: 16,
            total_bytes: 32,
            peers: 1,
        });
        let snapshot = state.status().downloads.remove(0);
        assert_eq!(snapshot.state, terminal);
        assert_eq!(snapshot.verified_bytes, 32);
        assert!(state
            .restore_requests()
            .iter()
            .all(|r| !matches!(r, Request::Download(_))));
    }
    state.network.lock().unwrap().downloads.clear();
    state.apply_event(Event::DownloadProgress {
        request_id: 7,
        hash: [1; 32],
        verified_bytes: 16,
        total_bytes: 32,
        peers: 1,
    });
    assert!(state.status().downloads.is_empty());
}

/// A resume and a click on the game page at once queue the release once.
#[test]
fn parallel_queue_release_reserves_once() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    state
        .with_library(|library| library.start_release(test_game(5), [1; 32], 1).map(drop))
        .map_err(anyhow::Error::msg)?;
    let pending = state
        .pending_downloads(test_game(5))
        .map_err(anyhow::Error::msg)?;
    let threads = (0..8).map(|_| {
        let (state, pending) = (state.clone(), pending.clone());
        thread::spawn(move || state.reserve_release(test_game(5), pending).unwrap())
    });
    let reserved = threads.map(|thread| thread.join().unwrap());
    assert_eq!(reserved.flatten().count(), 1);
    assert_eq!(state.status().downloads.len(), 1);
    Ok(())
}

#[test]
fn uninstall_cancels_the_game_downloads() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    state
        .with_library(|library| library.start_release(test_game(5), [1; 32], 1).map(drop))
        .map_err(anyhow::Error::msg)?;
    let (first, other) = {
        let mut network = state.network.lock().unwrap();
        let manifest = ObjectSize::Bounded(MAX_MANIFEST_BYTES);
        let first = network.reserve(Some(test_game(5)), [1; 32], manifest);
        (
            first,
            network.reserve(Some(test_game(6)), [6; 32], manifest),
        )
    };
    state.uninstall(test_game(5)).map_err(anyhow::Error::msg)?;
    let sent = state.sent.lock().unwrap().clone();
    assert!(sent.contains(&Request::CancelDownload { request_id: first }));
    assert!(!sent.contains(&Request::CancelDownload { request_id: other }));
    let downloads = state.status().downloads;
    assert_eq!(
        downloads.iter().map(|d| d.request_id).collect::<Vec<_>>(),
        [other]
    );
    Ok(())
}

#[test]
fn finished_downloads_are_bounded() {
    let state = Delivery::alone();
    let mut network = state.network.lock().unwrap();
    for _ in 0..200 {
        let request_id = network.reserve(Some(test_game(5)), [7; 32], ObjectSize::Exact(1));
        network.downloads.get_mut(&request_id).unwrap().state = DownloadState::Failed;
    }
    assert!(network.downloads.len() <= FINISHED_KEPT + 1);
    assert!(network.manifests.is_empty());
}

#[test]
fn download_status_counts_only_this_games_current_transfers() {
    let state = Delivery::alone();
    let mut active = DownloadSnapshot::new(1, Some(test_game(7)), [1; 32], ObjectSize::Exact(100));
    active.total_bytes = 100;
    active.verified_bytes = 25;
    let mut completed_in_batch =
        DownloadSnapshot::new(2, Some(test_game(7)), [2; 32], ObjectSize::Exact(900));
    completed_in_batch.state = DownloadState::Completed;
    completed_in_batch.total_bytes = 900;
    completed_in_batch.verified_bytes = 900;
    completed_in_batch.peers = 1;
    let mut completed_previous =
        DownloadSnapshot::new(4, Some(test_game(7)), [4; 32], ObjectSize::Exact(500));
    completed_previous.state = DownloadState::Completed;
    completed_previous.retain_for_install = false;
    completed_previous.total_bytes = 500;
    completed_previous.verified_bytes = 500;
    let other = DownloadSnapshot::new(3, Some(test_game(8)), [3; 32], ObjectSize::Exact(200));
    state.network.lock().unwrap().downloads.extend([
        (1, active),
        (2, completed_in_batch),
        (3, other),
        (4, completed_previous),
    ]);
    let download = state.download_progress(test_game(7)).unwrap().unwrap();
    assert_eq!(
        (
            download.files,
            download.verified_bytes,
            download.total_bytes
        ),
        (2, 925, Some(1000))
    );
    assert!(download.waiting_for_peers);
    let mut network = state.network.lock().unwrap();
    network.downloads.get_mut(&1).unwrap().installing = true;
    drop(network);
    let download = state.download_progress(test_game(7)).unwrap().unwrap();
    assert!(download.checking);
    assert!(!download.waiting_for_peers);
    let mut network = state.network.lock().unwrap();
    network.downloads.get_mut(&1).unwrap().state = DownloadState::Completed;
    network.downloads.get_mut(&1).unwrap().installing = false;
    drop(network);
    assert!(state.download_progress(test_game(7)).unwrap().is_none());
}

/// The showcase removes only what delivery does not hold: never the root or
/// a pack of a library release or of its update, a root of the publish
/// journal, an object a game asked for or a download that still runs.
#[test]
fn a_held_object_is_never_removed_for_the_showcase() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    // Without a role nothing is asked for, so nothing counts as removed.
    assert!(state.remove_objects(&[[0x30; 32]]).is_empty());
    state.sent.lock().unwrap().clear();
    attach_sink_role(&state)?;
    // Release [1; 32] with packs [2; 32] and [3; 32]; update [9; 32] with
    // [2; 32] and [4; 32].
    installed_with_update(&state, [3; 32], ([4; 32], 1))?;
    state
        .journal_publish(test_game(6), [5; 32])
        .map_err(anyhow::Error::msg)?;
    let mut network = state.network.lock().unwrap();
    network.reserve(Some(test_game(7)), [6; 32], ObjectSize::Exact(1));
    let finished = network.reserve(Some(test_game(7)), [7; 32], ObjectSize::Exact(1));
    network.downloads.get_mut(&finished).unwrap().state = DownloadState::Completed;
    network.reserve(None, [8; 32], ObjectSize::Exact(1));
    // A showcase object that arrived is the showcase's own.
    let own = network.reserve(None, [0x31; 32], ObjectSize::Exact(1));
    network.downloads.get_mut(&own).unwrap().state = DownloadState::Completed;
    drop(network);

    let held = [1, 2, 3, 4, 5, 6, 7, 8, 9].map(|n| [n; 32]);
    assert_eq!(state.held_objects().unwrap(), held.into_iter().collect());
    let asked: Vec<_> = held.into_iter().chain([[0x30; 32], [0x31; 32]]).collect();
    assert_eq!(state.remove_objects(&asked), vec![[0x30; 32], [0x31; 32]]);
    let sent = state.sent.lock().unwrap().clone();
    let removed = [0x30, 0x31].map(|n| Request::RemoveObject { hash: [n; 32] });
    assert_eq!(sent, removed);
    let _ = state.stop_role();
    Ok(())
}

/// A cancelled showcase object: the role is told to stop its download, and
/// only then the listeners hear of it. What they ask next — to remove what
/// the download left — reaches the role after the cancel, and the cancelled
/// request no longer holds the object.
#[test]
fn a_cancelled_showcase_object_can_be_removed_after_the_cancel() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    attach_sink_role(&state)?;
    let request_id = {
        let mut network = state.network.lock().unwrap();
        network.reserve(None, [8; 32], ObjectSize::Exact(1))
    };
    assert!(state.remove_objects(&[[8; 32]]).is_empty(), "it still runs");
    let hears = state.clone();
    state.listen(move |notice| {
        if let Notice::Cancelled(_) = notice {
            hears.remove_objects(&[[8; 32]]);
        }
    });
    state.cancel_object(request_id);
    let sent = state.sent.lock().unwrap().clone();
    let ends = [
        Request::CancelDownload { request_id },
        Request::RemoveObject { hash: [8; 32] },
    ];
    assert_eq!(sent, ends);
    let _ = state.stop_role();
    Ok(())
}

/// The roots and the objects the launcher's updater shares are held from
/// the showcase's sweep until a pass no longer names them.
#[test]
fn launcher_objects_held_from_showcase_sweep() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    let set = |hashes: &[u8]| hashes.iter().map(|n| [*n; 32]).collect::<BTreeSet<_>>();
    assert!(state.held_objects().unwrap().is_empty());
    state.share_launcher(set(&[1]), set(&[2, 3]));
    assert_eq!(state.held_objects().unwrap(), set(&[1, 2, 3]));
    state.share_launcher(BTreeSet::new(), BTreeSet::new());
    assert!(state.held_objects().unwrap().is_empty());
    Ok(())
}

#[test]
fn download_eta_reports_remaining_seconds_for_single_game_and_hides_when_multiple() {
    use dodged_ipc::{Mode, Rates, Reachability};
    let state = Delivery::alone();
    let game_a = test_game(11);
    let game_b = test_game(12);
    let mib = 1024 * 1024u64;
    let total = 100 * mib;
    let verified = 20 * mib;
    {
        let mut network = state.network.lock().unwrap();
        let mut entry = DownloadSnapshot::new(1, Some(game_a), [1; 32], ObjectSize::Exact(total));
        entry.verified_bytes = verified;
        entry.total_bytes = total;
        entry.peers = 2;
        network.downloads.insert(1, entry);
    }
    let status_event = |bps: u64| Event::Status {
        mode: Mode::Invisible,
        reachability: Reachability::Unknown,
        peers: 2,
        rates: Rates {
            download_bytes_per_second: bps,
            upload_bytes_per_second: 0,
        },
        dht_unreachable: false,
        public_node_id: None,
    };
    // First non-zero sample warms up; rapid sub-second status echo stays hidden.
    state.apply_event(status_event(10 * mib));
    state.apply_event(status_event(10 * mib));
    assert_eq!(state.download_progress(game_a).unwrap().unwrap().remaining_seconds, None);
    assert_eq!(state.status().download_remaining_seconds, None);

    // After a real 1 s interval, the second sample produces ETA (80 MiB / 10 MiB/s = 8 s).
    {
        let mut network = state.network.lock().unwrap();
        let past = std::time::Instant::now() - std::time::Duration::from_secs(1);
        network.download_eta.reset();
        network.download_eta.record(10 * mib, past);
    }
    state.apply_event(status_event(10 * mib));
    let expected = Some(8);
    assert_eq!(state.download_progress(game_a).unwrap().unwrap().remaining_seconds, expected);
    assert_eq!(state.status().download_remaining_seconds, expected);

    // Adding a second concurrent downloading game hides the global ETA.
    {
        let mut network = state.network.lock().unwrap();
        let mut other = DownloadSnapshot::new(2, Some(game_b), [2; 32], ObjectSize::Exact(total));
        other.total_bytes = total;
        other.peers = 1;
        network.downloads.insert(2, other);
    }
    assert_eq!(state.download_progress(game_a).unwrap().unwrap().remaining_seconds, None);
    assert_eq!(state.status().download_remaining_seconds, None);
}

#[test]
fn pause_and_resume_does_not_double_count_completed_packs() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _) = temp_state(root.path())?;
    let game = test_game(15);
    let gib = 1u64 << 30;
    let pack1 = [0x11; 32];
    let pack2 = [0x22; 32];
    let size1 = 160 * gib;
    let size2 = 48 * gib;
    let pending = vec![
        (pack1, ObjectSize::Exact(size1)),
        (pack2, ObjectSize::Exact(size2)),
    ];

    let first = state
        .reserve_release(game, pending.clone())
        .map_err(anyhow::Error::msg)?
        .expect("initial reserve");
    state.apply_event(Event::DownloadComplete {
        request_id: first[0].0,
        hash: pack1,
        total_bytes: size1,
        downloaded_bytes: size1,
        providers_used: 1,
    });

    // Pause keeps completed pack1 for the paused Downloads view and pauses pack2.
    state
        .pause_game_download(game)
        .map_err(anyhow::Error::msg)?;
    assert_eq!(state.status().downloads.len(), 2);

    // Resume twice in a row: totals must stay at exactly 208 GiB, never 368+ GiB.
    for _ in 0..2 {
        let resumed = state
            .reserve_release(game, pending.clone())
            .map_err(anyhow::Error::msg)?
            .expect("resumed reserve");
        assert_eq!(state.status().downloads.len(), 2);
        state.apply_event(Event::DownloadComplete {
            request_id: resumed[0].0,
            hash: pack1,
            total_bytes: size1,
            downloaded_bytes: 0,
            providers_used: 0,
        });
        state.apply_event(Event::DownloadProgress {
            request_id: resumed[1].0,
            hash: pack2,
            verified_bytes: gib / 2,
            total_bytes: size2,
            peers: 1,
        });
        let progress = state
            .download_progress(game)
            .map_err(anyhow::Error::msg)?
            .expect("active progress");
        assert_eq!(progress.files, 2);
        assert_eq!(progress.total_bytes, Some(size1 + size2));
        assert_eq!(progress.verified_bytes, size1 + gib / 2);
        assert_eq!(state.status().downloads.len(), 2);

        state
            .pause_game_download(game)
            .map_err(anyhow::Error::msg)?;
    }
    Ok(())
}

#[test]
fn reserve_batch_replaces_completed_entries_for_same_hash() {
    let state = Delivery::alone();
    let game = test_game(16);
    let manifest = [0xaa; 32];
    let pack = [0xbb; 32];
    let mut network = state.network.lock().unwrap();
    let id1 = network.reserve(Some(game), manifest, ObjectSize::Exact(4096));
    network.downloads.get_mut(&id1).unwrap().state = DownloadState::Completed;
    network.downloads.get_mut(&id1).unwrap().verified_bytes = 4096;
    // Also seed a stale completed entry from a previous install (`retain_for_install = false`).
    let old = network.reserve(Some(game), [0xcc; 32], ObjectSize::Exact(9999));
    {
        let entry = network.downloads.get_mut(&old).unwrap();
        entry.state = DownloadState::Completed;
        entry.retain_for_install = false;
    }

    let batch = network.reserve_batch(
        Some(game),
        [
            (manifest, ObjectSize::Exact(4096)),
            (pack, ObjectSize::Exact(100_000)),
        ],
    );
    assert_eq!(batch.len(), 2);
    assert_eq!(network.downloads.len(), 2);
    assert!(!network.downloads.contains_key(&id1));
    assert!(!network.downloads.contains_key(&old));
}
