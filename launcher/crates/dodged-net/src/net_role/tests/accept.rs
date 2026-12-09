//! Tests of `Request::Accept`: what the main process laid out in `staging`
//! is checked by the role, served without a restart and refused when the
//! file is not what the request says.

use super::downloads::controlled_provider;
use super::*;
use dodged_ipc::{AcceptObject, Fault, Refusal, MAX_ACCEPT_OBJECTS};

/// The `staging` folder of the store of the role at `root`.
fn staging(root: &Path) -> std::path::PathBuf {
    let staging = root.join("cache/downloads/packs").join(crate::STAGING_DIR);
    std::fs::create_dir_all(&staging).expect("staging");
    staging
}

fn staged(bytes: &[u8]) -> AcceptObject {
    AcceptObject {
        hash: *blake3::hash(bytes).as_bytes(),
        size: bytes.len() as u64,
    }
}

/// The data file of `object` in `folder`.
fn pack(folder: &Path, object: &AcceptObject) -> std::path::PathBuf {
    crate::sealed_object_path(folder, ObjectId(object.hash))
}

/// The answers to request `request_id`, one per object, in any order.
fn answers(
    role: &PipedRole,
    request_id: u64,
    count: usize,
) -> anyhow::Result<std::collections::BTreeMap<[u8; 32], Result<(), Refusal>>> {
    let mut answers = std::collections::BTreeMap::new();
    while answers.len() < count {
        let event = role.next(
            |event| match event {
                Event::Accepted { request_id: id, .. } | Event::Refused { request_id: id, .. } => {
                    *id == request_id
                }
                _ => false,
            },
            Duration::from_secs(30),
        )?;
        match event {
            Event::Accepted { hash, .. } => answers.insert(hash, Ok(())),
            Event::Refused { hash, reason, .. } => answers.insert(hash, Err(reason)),
            _ => unreachable!(),
        };
    }
    Ok(answers)
}

/// The defect this request ends: a published object reached the role only
/// by its restart, which broke every download. Here a role downloads one
/// object slowly; meanwhile it is asked to accept two others laid out in
/// `staging` — a bare data file, and a layout as the main process writes it
/// (a PackStore with its own map and tree, which the role does not read).
/// Both are accepted; a second role finds the announced one in the DHT and
/// downloads it from the first; the slow download was never interrupted and
/// completes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_accepted_object_is_served_while_a_download_goes_on() -> anyhow::Result<()> {
    const MIB: u64 = 1024 * 1024;
    let root = tempfile::tempdir()?;
    let slow_bytes = (0..4 * MIB).map(|i| (i % 247) as u8).collect::<Vec<_>>();
    let slow_id = ObjectId(*blake3::hash(&slow_bytes).as_bytes());
    let (bare, laid_out) = (object_bytes(21), object_bytes(22));
    let (bare_object, laid_out_object) = (staged(&bare), staged(&laid_out));
    let host = Ipv4Addr::LOCALHOST.into();
    let key = content_key(&bare_object.hash);
    let nodes = crate::discovery::tests::mainline::network(host, key).await;
    let bootstrap = vec![nodes[0].listen_addr().to_string()];

    // 512 KiB/s: the 4 MiB take about eight seconds.
    let throttle = ServeController::new(crate::ServeConfig {
        max_slots: 1,
        max_slots_per_peer: 1,
        upload_kib_per_second: 512,
    })?;
    let slow = controlled_provider(&root.path().join("slow"), &slow_bytes, throttle).await?;
    let first = root.path().join("first");
    let mut role = PipedRole::start(&first, bootstrap.clone(), NO_PROGRESS_AFTER)?;
    role.send(Request::Download(DownloadSpec {
        library: 0,
        request_id: 1,
        hash: slow_id.0,
        size: dodged_ipc::ObjectSize::Exact(slow_bytes.len() as u64),
        peers: vec![download_peer(slow.endpoint())],
        base: Vec::new(),
        roots: Vec::new(),
    }))?;
    role.next(
        |event| matches!(event, Event::DownloadProgress { request_id: 1, verified_bytes, .. } if *verified_bytes > 0),
        Duration::from_secs(30),
    )?;

    let staging = staging(&first);
    std::fs::write(pack(&staging, &bare_object), &bare)?;
    {
        let layout = PackStore::open(&staging)?.with_free_space_reserve(0);
        let id = ObjectId(laid_out_object.hash);
        layout.create(id, laid_out_object.size)?;
        layout.write_range(id, 0, &laid_out)?;
    }
    role.send(Request::Accept {
        request_id: 7,
        objects: vec![bare_object, laid_out_object],
        library: 0,
    })?;
    let accepted = answers(&role, 7, 2)?;
    assert_eq!(accepted[&bare_object.hash], Ok(()));
    assert_eq!(accepted[&laid_out_object.hash], Ok(()));
    let store = first.join("cache/downloads/packs");
    assert_eq!(std::fs::read(pack(&store, &bare_object))?, bare);
    assert!(!pack(&staging, &bare_object).exists(), "moved, not copied");
    // An object the role holds is accepted again without its file.
    role.send(Request::Accept {
        request_id: 8,
        objects: vec![bare_object],
        library: 0,
    })?;
    assert_eq!(answers(&role, 8, 1)?[&bare_object.hash], Ok(()));

    role.send(Request::SetMode(Mode::Public))?;
    let public = role.next(
        |event| {
            matches!(
                event,
                Event::Status {
                    public_node_id: Some(_),
                    ..
                }
            )
        },
        Duration::from_secs(30),
    )?;
    let Event::Status {
        public_node_id: Some(first_node),
        ..
    } = public
    else {
        unreachable!()
    };
    role.send(Request::Announce {
        root: bare_object.hash,
    })?;
    let second = root.path().join("second");
    let mut second = PipedRole::start(&second, bootstrap, NO_PROGRESS_AFTER)?;
    let within = Duration::from_secs(60);
    for (request_id, object) in [(1, bare_object), (2, laid_out_object)] {
        let roots = vec![bare_object.hash];
        let done = second.download_from(
            request_id,
            object.hash,
            object.size,
            Vec::new(),
            roots,
            within,
        )?;
        assert!(matches!(done, Event::DownloadComplete { .. }), "{done:?}");
        let providers = delivered(&second, request_id)?;
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].endpoint_id, first_node);
        assert_eq!(providers[0].bytes, object.size);
    }
    second.shutdown()?;

    // Every event of the first role since the accept is still queued: the
    // slow download ends now, complete, with no failure before.
    let ended = role.next(
        |event| {
            matches!(
                event,
                Event::DownloadComplete { request_id: 1, .. }
                    | Event::DownloadFailed { request_id: 1, .. }
            )
        },
        Duration::from_secs(60),
    )?;
    assert!(matches!(ended, Event::DownloadComplete { .. }), "{ended:?}");
    role.shutdown()?;
    // The accepted objects are objects of the store like any other.
    let store = PackStore::open(store)?;
    for object in [bare_object, laid_out_object] {
        let status = store.status(ObjectId(object.hash))?;
        assert_eq!(status.state, crate::ObjectState::Complete);
    }
    slow.shutdown().await?;
    Ok(())
}

/// A link named as the data file of an object: a file link where this user
/// may create one, a junction to a folder otherwise.
fn link(at: &Path, target_file: &Path) -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_file(target_file, at).is_ok() {
            return Ok(());
        }
        let folder = target_file.parent().expect("folder");
        use std::os::windows::process::CommandExt;
        // `cmd` reads its line itself: the quotes are written as it wants.
        let line = format!(r#"/c mklink /J "{}" "{}""#, at.display(), folder.display());
        let made = std::process::Command::new("cmd").raw_arg(line).output()?;
        let said = String::from_utf8_lossy(&made.stderr).into_owned();
        anyhow::ensure!(made.status.success(), "no link could be made: {said}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target_file, at)?;
    Ok(())
}

/// The role believes nothing the request says about a file. Refused, each
/// with its reason: other bytes under the hash, another size, a link in
/// place of the file, no file, a size of zero; a list longer than the
/// request allows is refused whole. Nothing refused enters the store or its
/// table, and a good object of the same request is accepted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_substituted_file_is_refused_and_stays_out_of_the_store() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let first = root.path().join("role");
    let mut role = PipedRole::start(&first, Vec::new(), NO_PROGRESS_AFTER)?;
    let staging = staging(&first);
    let [good, other_bytes, other_size, linked, missing] = [31, 32, 33, 34, 35].map(object_bytes);
    let objects = [&good, &other_bytes, &other_size, &linked, &missing].map(|bytes| staged(bytes));
    let [good_object, other_bytes_object, other_size_object, linked_object, missing_object] =
        objects;
    std::fs::write(pack(&staging, &good_object), &good)?;
    // The same length, one byte changed.
    let mut changed = other_bytes.clone();
    changed[1000] ^= 1;
    std::fs::write(pack(&staging, &other_bytes_object), &changed)?;
    // The right bytes, and the request names one byte more.
    std::fs::write(pack(&staging, &other_size_object), &other_size)?;
    let other_size_object = AcceptObject {
        size: other_size_object.size + 1,
        ..other_size_object
    };
    // The right bytes outside `staging`, a link to them inside.
    let outside = root.path().join("outside");
    std::fs::create_dir_all(&outside)?;
    std::fs::write(outside.join("data.bin"), &linked)?;
    link(&pack(&staging, &linked_object), &outside.join("data.bin"))?;
    let empty = AcceptObject {
        hash: [0x55; 32],
        size: 0,
    };

    let request = vec![
        good_object,
        other_bytes_object,
        other_size_object,
        linked_object,
        missing_object,
        empty,
    ];
    role.send(Request::Accept {
        request_id: 3,
        objects: request.clone(),
        library: 0,
    })?;
    let answered = answers(&role, 3, request.len())?;
    assert_eq!(answered[&good_object.hash], Ok(()));
    assert_eq!(answered[&other_bytes_object.hash], Err(Refusal::WrongHash));
    assert_eq!(answered[&other_size_object.hash], Err(Refusal::WrongSize));
    assert_eq!(answered[&linked_object.hash], Err(Refusal::NotAFile));
    assert_eq!(answered[&missing_object.hash], Err(Refusal::Missing));
    assert_eq!(answered[&empty.hash], Err(Refusal::WrongSize));

    role.send(Request::Accept {
        request_id: 4,
        objects: vec![good_object; MAX_ACCEPT_OBJECTS + 1],
        library: 0,
    })?;
    let refused = role.next(
        |event| !matches!(event, Event::Status { .. }),
        Duration::from_secs(10),
    )?;
    assert_eq!(refused, Event::Error(Fault::BadRequest));

    // Not objects of the role: `Validate` does not know them.
    let store = first.join("cache/downloads/packs");
    for object in &request[1..] {
        role.send(Request::Validate { hash: object.hash })?;
        let unknown = role.next(
            |event| !matches!(event, Event::Status { .. }),
            Duration::from_secs(10),
        )?;
        assert_eq!(unknown, Event::Error(Fault::UnknownObject));
        assert!(!pack(&store, object).exists(), "{object:?}");
    }
    role.shutdown()?;
    assert_eq!(std::fs::read(outside.join("data.bin"))?, linked);
    let store = PackStore::open(store)?;
    assert_eq!(store.objects(), vec![ObjectId(good_object.hash)]);
    Ok(())
}

/// Before `Start` there is no store: every object is refused as such.
#[test]
fn nothing_is_accepted_before_start() -> anyhow::Result<()> {
    let (mut accepting, _checked) = accept::Accepting::new();
    let mut output = BufWriter::new(Vec::new());
    let object = staged(b"an object");
    accepting.start(&mut output, None, 5, vec![object], 0)?;
    let mut frames = output.get_ref().as_slice();
    assert_eq!(
        read_frame(&mut frames)?,
        Some(Message::Event(Event::Refused {
            request_id: 5,
            hash: object.hash,
            reason: Refusal::NotStarted,
        }))
    );
    Ok(())
}
