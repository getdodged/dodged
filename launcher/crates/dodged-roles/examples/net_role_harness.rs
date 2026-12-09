//! Headless acceptance harness for the packaged launcher net role.
//!
//! This exercises the typed stdin/stdout contract and restart policy on one
//! machine in an AppContainer with disposable own roots. It does not claim
//! LAN, NAT, IPv6-only or large-pack throughput acceptance.

use dodged_ipc::{
    DownloadPeer, DownloadSpec, Event, Fault, Limits, Mode, NetworkOptions, ObjectSize, Request,
};
use dodged_roles::{
    PollResult, RestartPolicy, RoleSandbox, RoleSpec, RoleSupervisor, ShutdownOutcome,
};
use std::{
    env, fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const POLL_STEP: Duration = Duration::from_millis(10);
const EVENT_TIMEOUT: Duration = Duration::from_secs(8);
/// A valid Ed25519 public key nobody answers for: the base point of the curve.
const UNREACHABLE_ENDPOINT: [u8; 32] = {
    let mut key = [0x66; 32];
    key[0] = 0x58;
    key
};

fn main() -> Result<(), String> {
    let executable = env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(default_launcher_path);
    if !executable.is_file() {
        return Err(format!(
            "launcher executable not found: {}; build with `cargo build -p dodged` first",
            executable.display()
        ));
    }

    let start = Request::Start {
        mode: Mode::Invisible,
        limits: Limits {
            upload_bytes_per_second: 256 * 1024,
            download_bytes_per_second: 0,
            slots: 2,
        },
        network: NetworkOptions::default(),
    };
    let output = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../.work");
    fs::create_dir_all(&output).map_err(|e| e.to_string())?;
    let workspace = tempfile::tempdir_in(fs::canonicalize(output).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let root = workspace.path();
    for directory in [
        "cache/downloads/packs",
        "library/packs",
        "state/net",
        "temp/net",
    ] {
        fs::create_dir_all(root.join(directory)).map_err(|e| e.to_string())?;
    }
    // Cargo uses hard-linked bin artifacts. Production packaging copies the
    // executable; model that without relaxing immutable sandbox code checks.
    let own_executable = root.join("net-role.exe");
    fs::copy(executable, &own_executable).map_err(|e| e.to_string())?;
    let profile = Profile(format!(
        "DODGED.NetHarness.{}.{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    ));
    let spec = RoleSpec {
        executable: own_executable,
        args: vec![
            "--role=net".into(),
            "--dodged-net-root".into(),
            root.as_os_str().to_owned(),
        ],
        start,
        ..RoleSpec::current_executable(
            Request::Shutdown,
            RoleSandbox {
                profile_name: profile.0.clone(),
                read_only: vec![root.join("library/packs")],
                writable: vec![
                    root.join("cache/downloads/packs"),
                    root.join("state/net"),
                    root.join("temp/net"),
                ],
                working_directory: root.join("state/net"),
                temp_directory: root.join("temp/net"),
            },
        )
        .map_err(|error| format!("prepare role spec: {error}"))?
    }
    .with_stderr_log(root.join("stderr.log"));
    let mut supervisor = RoleSupervisor::spawn(spec, RestartPolicy::default())
        .map_err(|error| format!("spawn net role: {error}"))?;

    expect_status(&mut supervisor, |mode| matches!(mode, Mode::Invisible))?;

    // The public endpoint is opened with the role-owned persistent key: its
    // id must survive a switch back to Invisible and a second switch.
    let mut public_ids = Vec::new();
    for _ in 0..2 {
        supervisor
            .send(&Request::SetMode(Mode::Public))
            .map_err(|error| format!("set public mode: {error}"))?;
        public_ids.push(expect_public_status(&mut supervisor)?);
        supervisor
            .send(&Request::SetMode(Mode::Invisible))
            .map_err(|error| format!("set invisible mode: {error}"))?;
        expect_status(&mut supervisor, |mode| matches!(mode, Mode::Invisible))?;
    }
    if public_ids[0] != public_ids[1] {
        return Err("public node id changed between switches".into());
    }
    supervisor
        .send(&Request::GameRunning(true))
        .map_err(|error| format!("game running: {error}"))?;
    expect_status(&mut supervisor, |mode| matches!(mode, Mode::Invisible))?;
    supervisor
        .send(&Request::SetMode(Mode::Public))
        .map_err(|error| format!("set public mode: {error}"))?;
    expect_status(&mut supervisor, |mode| matches!(mode, Mode::Public))?;

    supervisor
        .send(&Request::SetLimits(Limits {
            upload_bytes_per_second: 512 * 1024,
            download_bytes_per_second: 1024 * 1024,
            slots: 3,
        }))
        .map_err(|error| format!("set limits: {error}"))?;
    expect_status(&mut supervisor, |mode| matches!(mode, Mode::Public))?;

    // A download registers its object in the role's cache and preallocates
    // it before anybody is asked. Its only source is a closed local port,
    // which an AppContainer cannot reach anyway: the download is cancelled.
    let object_hash = [0x42; 32];
    let download = DownloadSpec {
        library: 0,
        request_id: 1,
        hash: object_hash,
        size: ObjectSize::Exact(16 * 1024),
        peers: vec![DownloadPeer {
            endpoint_id: UNREACHABLE_ENDPOINT,
            ipv4: Some([127, 0, 0, 1]),
            ipv6: None,
            port: 9,
        }],
        base: Vec::new(),
        roots: Vec::new(),
    };
    supervisor
        .send(&Request::Download(download))
        .map_err(|error| format!("download: {error}"))?;
    expect_download(&mut supervisor, |event| {
        matches!(event, Event::DownloadProgress { request_id: 1, .. })
    })?;
    let part = root.join(format!(
        "cache/downloads/packs/{}.part",
        "42".repeat(object_hash.len())
    ));
    let deadline = Instant::now() + EVENT_TIMEOUT;
    while fs::metadata(&part).map_or(0, |meta| meta.len()) != 16 * 1024 {
        if Instant::now() >= deadline {
            return Err("the role did not preallocate the object in its cache".into());
        }
        thread::sleep(POLL_STEP);
    }
    supervisor
        .send(&Request::CancelDownload { request_id: 1 })
        .map_err(|error| format!("cancel download: {error}"))?;
    expect_download(&mut supervisor, |event| {
        matches!(event, Event::DownloadFailed { request_id: 1, .. })
    })?;

    // An object without a complete download is not registered for a
    // re-check: the role refuses and keeps answering.
    supervisor
        .send(&Request::Validate { hash: object_hash })
        .map_err(|error| format!("validate object: {error}"))?;
    expect_error(&mut supervisor, Fault::UnknownObject)?;
    supervisor
        .send(&Request::GameRunning(false))
        .map_err(|error| format!("game stopped: {error}"))?;
    expect_status(&mut supervisor, |mode| matches!(mode, Mode::Public))?;

    // An invalid Start must terminate the role, which reports why first.
    // The supervisor then restarts it from its original Start.
    supervisor
        .send(&Request::Start {
            mode: Mode::Invisible,
            limits: Limits::default(),
            network: NetworkOptions {
                dht_bootstrap: vec!["not a node".into()],
                ..NetworkOptions::default()
            },
        })
        .map_err(|error| format!("send invalid start request: {error}"))?;
    expect_error(&mut supervisor, Fault::StartFailed)?;
    wait_for_exit(&mut supervisor)?;
    wait_for_restart(&mut supervisor)?;
    // With sharing on, the launcher's monitor sends `SetMode(Public)` right
    // after the restart; the new process must come back public.
    supervisor
        .send(&Request::SetMode(Mode::Public))
        .map_err(|error| format!("restore public mode: {error}"))?;
    expect_status(&mut supervisor, |mode| matches!(mode, Mode::Invisible))?;
    expect_status(&mut supervisor, |mode| matches!(mode, Mode::Public))?;

    // Graceful shutdown: the role must exit by itself after `Shutdown`,
    // within the supervisor grace period, with a success status.
    match supervisor
        .shutdown()
        .map_err(|error| format!("shutdown role: {error}"))?
    {
        ShutdownOutcome::Exited(status) if status.success() => {}
        other => return Err(format!("role did not shut down gracefully: {other:?}")),
    }
    println!("net role AppContainer IPC/restart harness: PASS");
    Ok(())
}

struct Profile(String);
impl Drop for Profile {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            let name = self.0.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
            windows_sys::Win32::Security::Isolation::DeleteAppContainerProfile(name.as_ptr());
        }
    }
}

fn default_launcher_path() -> PathBuf {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.pop();
    path.pop();
    path.push("target");
    path.push("debug");
    path.push(if cfg!(windows) {
        "dodged.exe"
    } else {
        "dodged"
    });
    path
}

fn expect_status(
    supervisor: &mut RoleSupervisor,
    predicate: impl Fn(&Mode) -> bool,
) -> Result<(), String> {
    let event = next_event(supervisor)?;
    match event {
        Event::Status { mode, .. } if predicate(&mode) => Ok(()),
        other => Err(format!("expected matching Status event, got {other:?}")),
    }
}

/// The next event of a download; the `Status` ticks of a busy role are
/// skipped.
fn expect_download(
    supervisor: &mut RoleSupervisor,
    expected: impl Fn(&Event) -> bool,
) -> Result<(), String> {
    loop {
        match next_event(supervisor)? {
            Event::Status { .. } => {}
            event if expected(&event) => return Ok(()),
            other => return Err(format!("unexpected download event {other:?}")),
        }
    }
}

fn expect_public_status(supervisor: &mut RoleSupervisor) -> Result<[u8; 32], String> {
    match next_event(supervisor)? {
        Event::Status {
            mode: Mode::Public,
            public_node_id: Some(id),
            ..
        } => Ok(id),
        other => Err(format!(
            "expected public Status with node id, got {other:?}"
        )),
    }
}

fn expect_error(supervisor: &mut RoleSupervisor, fault: Fault) -> Result<(), String> {
    let event = next_event(supervisor)?;
    match event {
        Event::Error(actual) if actual == fault => Ok(()),
        other => Err(format!("expected Error {fault:?}, got {other:?}")),
    }
}

fn next_event(supervisor: &mut RoleSupervisor) -> Result<Event, String> {
    let deadline = Instant::now() + EVENT_TIMEOUT;
    loop {
        match supervisor.poll() {
            PollResult::Event(event) => return Ok(event),
            PollResult::Exited(status) => {
                return Err(format!("role exited before expected event: {status}"))
            }
            PollResult::Failed(error) => return Err(format!("role poll failed: {error}")),
            PollResult::Running => {}
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for role event".into());
        }
        thread::sleep(POLL_STEP);
    }
}

fn wait_for_exit(supervisor: &mut RoleSupervisor) -> Result<(), String> {
    let deadline = Instant::now() + EVENT_TIMEOUT;
    loop {
        match supervisor.poll() {
            PollResult::Exited(_) => return Ok(()),
            PollResult::Failed(error) => return Err(format!("role failed: {error}")),
            PollResult::Event(_) | PollResult::Running => {}
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for role crash".into());
        }
        thread::sleep(POLL_STEP);
    }
}

fn wait_for_restart(supervisor: &mut RoleSupervisor) -> Result<(), String> {
    let deadline = Instant::now() + EVENT_TIMEOUT;
    loop {
        match supervisor.restart_if_due() {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(dodged_roles::RoleError::RestartNotDue(_)) => {}
            Err(error) => return Err(format!("role restart failed: {error}")),
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for bounded role restart".into());
        }
        thread::sleep(POLL_STEP);
    }
}
