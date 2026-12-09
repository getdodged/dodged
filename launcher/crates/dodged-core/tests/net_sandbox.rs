//! Explicit own-fixture acceptance for the Windows network role boundary.
#![cfg(windows)]

use dodged_core::VerifiedPack;
use dodged_ipc::{
    DownloadPeer, DownloadSpec, Event, Limits, Mode, NetworkOptions, ObjectSize, Request,
};
use dodged_roles::{
    PollResult, RestartPolicy, RoleSandbox, RoleSpec, RoleSupervisor, ShutdownOutcome,
};
use std::{
    fs,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::Security::Isolation::DeleteAppContainerProfile;

const PAYLOAD: &[u8] = b"live handoff fixture";

struct Fixture {
    root: tempfile::TempDir,
    profile: String,
}

impl Fixture {
    fn new() -> Self {
        let output = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../.work");
        fs::create_dir_all(&output).unwrap();
        let root = tempfile::tempdir_in(fs::canonicalize(output).unwrap()).unwrap();
        for directory in [
            "cache/downloads/packs",
            "library/packs",
            "state/net",
            "temp/net",
        ] {
            fs::create_dir_all(root.path().join(directory)).unwrap();
        }
        for private in [
            "state/wallet.fixture",
            "state/preferences.json",
            "private-original.bin",
        ] {
            fs::write(root.path().join(private), b"private sentinel").unwrap();
        }
        let profile = format!(
            "DODGED.NetFixture.{}.{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        Self { root, profile }
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root.path().join(path)
    }

    fn spec(&self, executable: PathBuf, args: Vec<std::ffi::OsString>) -> RoleSpec {
        RoleSpec {
            executable,
            args,
            start: start(),
            ..RoleSpec::current_executable(
                Request::Shutdown,
                RoleSandbox {
                    profile_name: self.profile.clone(),
                    read_only: vec![self.path("library/packs")],
                    writable: vec![
                        self.path("cache/downloads/packs"),
                        self.path("state/net"),
                        self.path("temp/net"),
                    ],
                    working_directory: self.path("state/net"),
                    temp_directory: self.path("temp/net"),
                },
            )
            .unwrap()
        }
        .with_stderr_log(self.path("stderr.log"))
    }

    fn own_role(&self) -> RoleSupervisor {
        let executable = binary("examples/net_sandbox_fixture.exe");
        assert!(
            executable.is_file(),
            "build own net_sandbox_fixture example first"
        );
        let source = self.path("cache/downloads/packs/input.pack");
        fs::write(&source, PAYLOAD).unwrap();
        self.install_fixture("existing.pack", b"existing fixture");
        self.install_fixture("removable.pack", b"remove fixture");
        let context = self.path("temp/net/context.json");
        fs::write(&context, serde_json::to_vec(&serde_json::json!({
            "private": [self.path("state/wallet.fixture"), self.path("state/preferences.json"), self.path("private-original.bin")],
            "cache": self.path("cache/downloads/packs"),
            "state": self.path("state/net"),
            "temp": self.path("temp/net"),
            "library": self.path("library/packs"),
            "source": source,
            "installed": self.path("library/packs/installed.pack"),
        })).unwrap()).unwrap();
        RoleSupervisor::spawn(
            self.spec(executable, vec![context.into_os_string()]),
            RestartPolicy {
                base_delay: Duration::from_millis(10),
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("spawn: {e}; {}", self.log()))
    }

    fn install_fixture(&self, name: &str, bytes: &[u8]) {
        let source = self.path(&format!("cache/downloads/packs/{name}"));
        fs::write(&source, bytes).unwrap();
        VerifiedPack::open(
            &source,
            blake3::hash(bytes).as_bytes(),
            bytes.len() as u64,
            |_| Ok(()),
        )
        .unwrap()
        .commit(&self.path(&format!("library/packs/{name}")))
        .unwrap();
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path("stderr.log")).unwrap_or_default()
    }

    fn event(&self, role: &mut RoleSupervisor) -> Event {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match role.poll() {
                PollResult::Event(event) => return event,
                PollResult::Running => {}
                other => panic!("role event: {other:?}; {}", self.log()),
            }
            assert!(Instant::now() < deadline, "role timeout; {}", self.log());
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// The next event of a download; the `Status` ticks of a busy role are
    /// skipped.
    fn download_event(&self, role: &mut RoleSupervisor) -> Event {
        loop {
            match self.event(role) {
                Event::Status { .. } => {}
                event => return event,
            }
        }
    }

    /// The sandboxed role registers a 16 KiB object in its cache: a
    /// download creates and preallocates it, and is cancelled.
    fn registers(&self, role: &mut RoleSupervisor, hash: [u8; 32]) {
        const SIZE: u64 = 16 * 1024;
        role.send(&download(hash, SIZE)).unwrap();
        let started = self.download_event(role);
        assert!(
            matches!(started, Event::DownloadProgress { request_id: 1, .. }),
            "{started:?}; {}",
            self.log()
        );
        let file = |suffix: &str| {
            self.path(&format!(
                "cache/downloads/packs/{}.{suffix}",
                hex::encode(hash)
            ))
        };
        let created = || {
            fs::metadata(file("part")).map_or(0, |meta| meta.len()) == SIZE
                && file("state").is_file()
                && file("wal").is_file()
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !created() {
            assert!(Instant::now() < deadline, "no object; {}", self.log());
            thread::sleep(Duration::from_millis(10));
        }
        role.send(&Request::CancelDownload { request_id: 1 })
            .unwrap();
        let ended = self.download_event(role);
        assert!(
            matches!(ended, Event::DownloadFailed { request_id: 1, .. }),
            "{ended:?}; {}",
            self.log()
        );
    }

    fn acknowledgement(&self, role: &mut RoleSupervisor, expected: &str) {
        assert!(
            matches!(self.event(role), Event::DownloadFailed { request_id: 200, reason, .. } if reason == expected),
            "{}",
            self.log()
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Only fixed files made read-only by this fixture's VerifiedPack calls.
        for file in ["existing.pack", "removable.pack", "installed.pack"] {
            let path = self.path(&format!("library/packs/{file}"));
            if let Ok(metadata) = fs::metadata(&path) {
                let mut permissions = metadata.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = fs::set_permissions(path, permissions);
            }
        }
        let profile = std::ffi::OsStr::new(&self.profile)
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>();
        unsafe {
            DeleteAppContainerProfile(profile.as_ptr());
        }
    }
}

fn binary(name: &str) -> PathBuf {
    std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join(name)
}

/// A download of `hash` whose only source is a closed local port (the key
/// is the base point of the curve: valid, nobody answers for it). The role
/// registers the object and preallocates it before it asks anybody.
fn download(hash: [u8; 32], size: u64) -> Request {
    let mut endpoint_id = [0x66; 32];
    endpoint_id[0] = 0x58;
    Request::Download(DownloadSpec {
        library: 0,
        request_id: 1,
        hash,
        size: ObjectSize::Exact(size),
        peers: vec![DownloadPeer {
            endpoint_id,
            ipv4: Some([127, 0, 0, 1]),
            ipv6: None,
            port: 9,
        }],
        base: Vec::new(),
        roots: Vec::new(),
    })
}

fn start() -> Request {
    Request::Start {
        mode: Mode::Invisible,
        limits: Limits::default(),
        network: NetworkOptions::default(),
    }
}

#[test]
#[ignore = "build own net_sandbox_fixture example; run explicitly on Windows"]
fn live_network_role_handoff_is_readonly_and_restart_releases_grants() {
    let fixture = Fixture::new();
    let mut role = fixture.own_role();
    fixture.acknowledgement(&mut role, "fixture-ready");
    let source = fixture.path("cache/downloads/packs/input.pack");
    let hash = *blake3::hash(PAYLOAD).as_bytes();
    assert!(
        VerifiedPack::open(&source, &hash, PAYLOAD.len() as u64, |_| Ok(())).is_err(),
        "live lowbox writer must prevent verification"
    );
    role.send(&download(hash, PAYLOAD.len() as u64)).unwrap();
    fixture.acknowledgement(&mut role, "writer-closed");
    let verified = VerifiedPack::open(&source, &hash, PAYLOAD.len() as u64, |_| Ok(())).unwrap();
    role.send(&Request::Validate { hash }).unwrap();
    fixture.acknowledgement(&mut role, "writer-denied");
    verified
        .commit(&fixture.path("library/packs/installed.pack"))
        .unwrap();
    // Prove the protected DACL independently of the DOS read-only attribute.
    // A stale inherited cache write grant must not be hidden by that attribute.
    let installed = fixture.path("library/packs/installed.pack");
    let mut permissions = fs::metadata(&installed).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&installed, permissions).unwrap();
    let removable = fixture.path("library/packs/removable.pack");
    let mut permissions = fs::metadata(&removable).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&removable, permissions).unwrap();
    fs::remove_file(removable).unwrap();
    role.send(&Request::GameRunning(false)).unwrap();
    fixture.acknowledgement(&mut role, "handoff-readonly");

    role.send(&Request::SetLimits(Limits::default())).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if matches!(role.poll(), PollResult::Exited(_)) {
            break;
        }
        assert!(Instant::now() < deadline, "fixture did not exit");
        thread::sleep(Duration::from_millis(10));
    }
    loop {
        match role.restart_if_due() {
            Ok(true) => break,
            Err(dodged_roles::RoleError::RestartNotDue(_)) => {}
            other => panic!("restart: {other:?}"),
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    fixture.acknowledgement(&mut role, "fixture-ready");
    assert!(
        matches!(role.shutdown().unwrap(), ShutdownOutcome::Exited(status) if status.success())
    );
    for private in [
        "state/wallet.fixture",
        "state/preferences.json",
        "private-original.bin",
    ] {
        assert_eq!(
            fs::read(fixture.path(private)).unwrap(),
            b"private sentinel"
        );
    }
}

#[test]
#[ignore = "build own net_sandbox_fixture example; requires public Internet UDP DNS"]
fn network_appcontainer_reaches_public_udp_without_loopback_exemption() {
    let fixture = Fixture::new();
    let mut role = fixture.own_role();
    fixture.acknowledgement(&mut role, "fixture-ready");
    role.send(&Request::SetMode(Mode::Public)).unwrap();
    fixture.acknowledgement(&mut role, "internet-udp-ok");
    assert!(
        matches!(role.shutdown().unwrap(), ShutdownOutcome::Exited(status) if status.success())
    );
}

#[test]
#[ignore = "build dodged-net --bin dodged_net_role; run explicit AppContainer iroh/IPC smoke"]
fn actual_iroh_net_role_starts_and_switches_modes_in_appcontainer() {
    let fixture = Fixture::new();
    let built = binary("dodged_net_role.exe");
    assert!(built.is_file(), "build own dodged_net_role first");
    // Cargo hard-links its bin artifact to deps; production packaging copies
    // it. Keep the immutable-code hard-link rejection and model that copy here.
    let executable = fixture.path("net-role.exe");
    fs::copy(built, &executable).unwrap();
    let spec = fixture.spec(
        executable,
        vec![
            "--dodged-net-root".into(),
            fixture.root.path().as_os_str().to_owned(),
        ],
    );
    let mut role = RoleSupervisor::spawn(spec.clone(), RestartPolicy::default()).unwrap();
    assert!(
        matches!(
            fixture.event(&mut role),
            Event::Status {
                mode: Mode::Invisible,
                ..
            }
        ),
        "{}",
        fixture.log()
    );
    let hash = [0x62; 32];
    fixture.registers(&mut role, hash);
    role.send(&Request::SetMode(Mode::Public)).unwrap();
    let first = loop {
        match fixture.event(&mut role) {
            Event::Status {
                mode: Mode::Public,
                public_node_id: Some(id),
                ..
            } => break id,
            Event::Status { .. } => {}
            other => panic!("public start: {other:?}; {}", fixture.log()),
        }
    };
    role.send(&Request::SetMode(Mode::Invisible)).unwrap();
    while !matches!(
        fixture.event(&mut role),
        Event::Status {
            mode: Mode::Invisible,
            ..
        }
    ) {}
    role.send(&Request::SetMode(Mode::Public)).unwrap();
    loop {
        match fixture.event(&mut role) {
            Event::Status {
                mode: Mode::Public,
                public_node_id: Some(id),
                ..
            } => {
                assert_eq!(id, first);
                break;
            }
            Event::Status { .. } => {}
            other => panic!("public restart: {other:?}; {}", fixture.log()),
        }
    }
    assert_eq!(
        fs::metadata(fixture.path("state/net/node.key"))
            .unwrap()
            .len(),
        32
    );
    assert!(!fixture.path("state/node.key").exists());
    assert!(
        matches!(role.shutdown().unwrap(), ShutdownOutcome::Exited(status) if status.success()),
        "{}",
        fixture.log()
    );
    let mut recovered = RoleSupervisor::spawn(spec, RestartPolicy::default()).unwrap();
    assert!(
        matches!(
            fixture.event(&mut recovered),
            Event::Status {
                mode: Mode::Invisible,
                ..
            }
        ),
        "{}",
        fixture.log()
    );
    fixture.registers(&mut recovered, hash);
    assert!(
        matches!(recovered.shutdown().unwrap(), ShutdownOutcome::Exited(status) if status.success())
    );
}

/// `Request::Accept` across the real boundary: the role runs in its
/// AppContainer, this process (the main one, with the user's token) creates
/// the folder `staging` in the role's store and writes data files there, and
/// the sandboxed role reads them, checks them and moves the good one into
/// its store — the folder and the files inherit the grants of the store. A
/// file with other bytes is refused and stays out.
#[test]
#[ignore = "build dodged-net --bin dodged_net_role; run explicit AppContainer accept of a staged object"]
fn sandboxed_role_accepts_a_staged_object() {
    use dodged_ipc::{AcceptObject, Refusal};
    let fixture = Fixture::new();
    let built = binary("dodged_net_role.exe");
    assert!(built.is_file(), "build own dodged_net_role first");
    let executable = fixture.path("net-role.exe");
    fs::copy(built, &executable).unwrap();
    let spec = fixture.spec(
        executable,
        vec![
            "--dodged-net-root".into(),
            fixture.root.path().as_os_str().to_owned(),
        ],
    );
    let mut role = RoleSupervisor::spawn(spec, RestartPolicy::default()).unwrap();
    let started = fixture.event(&mut role);
    assert!(
        matches!(started, Event::Status { .. }),
        "{started:?}; {}",
        fixture.log()
    );

    let good: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let other: Vec<u8> = (0..70_000u32).map(|i| (i % 241) as u8).collect();
    let object = |bytes: &[u8]| AcceptObject {
        hash: *blake3::hash(bytes).as_bytes(),
        size: bytes.len() as u64,
    };
    let (good_object, other_object) = (object(&good), object(&other));
    let file = |folder: &str, object: &AcceptObject| {
        fixture.path(&format!("{folder}/{}.pack", hex::encode(object.hash)))
    };
    let staging = "cache/downloads/packs/staging";
    fs::create_dir_all(fixture.path(staging)).unwrap();
    fs::write(file(staging, &good_object), &good).unwrap();
    let mut changed = other.clone();
    changed[0] ^= 1;
    fs::write(file(staging, &other_object), &changed).unwrap();

    role.send(&Request::Accept {
        request_id: 5,
        objects: vec![good_object, other_object],
        library: 0,
    })
    .unwrap();
    let mut answers = Vec::new();
    while answers.len() < 2 {
        match fixture.download_event(&mut role) {
            Event::Accepted {
                request_id: 5,
                hash,
            } => answers.push((hash, None)),
            Event::Refused {
                request_id: 5,
                hash,
                reason,
            } => answers.push((hash, Some(reason))),
            other => panic!("{other:?}; {}", fixture.log()),
        }
    }
    assert!(
        answers.contains(&(good_object.hash, None)),
        "{answers:?}; {}",
        fixture.log()
    );
    assert!(
        answers.contains(&(other_object.hash, Some(Refusal::WrongHash))),
        "{answers:?}; {}",
        fixture.log()
    );
    let store = "cache/downloads/packs";
    assert_eq!(fs::read(file(store, &good_object)).unwrap(), good);
    assert!(!file(staging, &good_object).exists(), "moved by the role");
    assert!(!file(store, &other_object).exists());
    // The accepted object is an object of the role: its full re-check
    // passes (a `Status`, no error); the refused one is unknown to it.
    role.send(&Request::Validate {
        hash: good_object.hash,
    })
    .unwrap();
    let validated = fixture.event(&mut role);
    assert!(
        matches!(validated, Event::Status { .. }),
        "{validated:?}; {}",
        fixture.log()
    );
    role.send(&Request::Validate {
        hash: other_object.hash,
    })
    .unwrap();
    let unknown = fixture.download_event(&mut role);
    assert_eq!(
        unknown,
        Event::Error(dodged_ipc::Fault::UnknownObject),
        "{}",
        fixture.log()
    );
    assert!(
        matches!(role.shutdown().unwrap(), ShutdownOutcome::Exited(status) if status.success()),
        "{}",
        fixture.log()
    );
}
