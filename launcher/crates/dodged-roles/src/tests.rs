//! Тесты супервизора ролей: бюджет и задержки перезапуска, журнал stderr,
//! мягкое и принудительное завершение, срок записи во входной канал.

use super::process::{copy_log, read_events, EVENT_QUEUE};
use super::*;
use dodged_ipc::{read_frame, Limits, Mode, NetworkOptions};
use std::{
    fs::{self, OpenOptions},
    io::{self, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
};

fn start_request() -> Request {
    Request::Start {
        mode: Mode::Invisible,
        limits: Limits {
            upload_bytes_per_second: 0,
            download_bytes_per_second: 0,
            slots: 1,
        },
        network: NetworkOptions::default(),
    }
}

fn spec(executable: &str, args: &[&str]) -> RoleSpec {
    RoleSpec {
        executable: PathBuf::from(executable),
        args: args.iter().map(OsString::from).collect(),
        start: start_request(),
        isolation: RoleIsolation::JobObject,
        stderr_log: None,
    }
}

#[test]
fn default_restart_policy_has_bounded_window_budget() {
    let policy = RestartPolicy::default();
    assert_eq!(policy.max_attempts, 3);
    assert!(policy.max_delay <= Duration::from_secs(30));
}

#[test]
fn backoff_is_bounded_and_monotonic() {
    let policy = RestartPolicy {
        max_delay: Duration::from_millis(500),
        ..RestartPolicy::default()
    };
    let mut supervisor = RoleSupervisor {
        spec: spec("unused", &[]),
        policy,
        child: None,
        stdin: None,
        events: mpsc::channel().1,
        restart_attempts: 0,
        restart_after: None,
        restart_window_start: None,
    };
    supervisor.schedule_restart();
    let first = supervisor.restart_after.expect("deadline");
    supervisor.child = Some(RoleChild::Plain {
        child: fake_child_for_test(),
        _job: None,
    });
    let _ = supervisor.child.take();
    supervisor.schedule_restart();
    let second = supervisor.restart_after.expect("deadline");
    assert!(second >= first);
    assert_eq!(supervisor.restart_attempts(), 2);
    // §7.2: three restarts per ten-minute window, however long the role
    // ran in between; the budget never resets inside the window.
    supervisor.schedule_restart();
    supervisor.schedule_restart();
    supervisor.restart_after = Some(Instant::now());
    assert!(matches!(
        supervisor.restart_if_due(),
        Err(RoleError::RestartBudgetExhausted(4))
    ));
    // Reported once: the stopped role waits for a new start.
    assert!(matches!(supervisor.restart_if_due(), Ok(false)));
}

#[test]
fn failed_spawn_consumes_restart_budget_and_schedules_backoff() {
    let policy = RestartPolicy {
        max_attempts: 3,
        base_delay: Duration::from_secs(1),
        max_delay: Duration::from_secs(3),
    };
    let mut role = spec("unused", &[]);
    // An executable is a file, so this child path cannot be spawned on
    // either OS. No real process or mutable environment is required.
    role.executable = std::env::current_exe()
        .expect("current exe")
        .join("missing-role");
    let mut supervisor = RoleSupervisor {
        spec: role,
        policy,
        child: None,
        stdin: None,
        events: mpsc::channel().1,
        restart_attempts: 0,
        restart_after: None,
        restart_window_start: None,
    };
    supervisor.schedule_restart();
    for attempt in 1..=policy.max_attempts {
        supervisor.restart_after = Some(Instant::now());
        let before = Instant::now();
        assert!(matches!(
            supervisor.restart_if_due(),
            Err(RoleError::Spawn(_))
        ));
        assert_eq!(supervisor.restart_attempts(), attempt + 1);
        let expected = (policy.base_delay * (1 << attempt)).min(policy.max_delay);
        assert!(supervisor.restart_after.expect("retry deadline") >= before + expected);
        assert!(matches!(
            supervisor.restart_if_due(),
            Err(RoleError::RestartNotDue(_))
        ));
    }
    supervisor.restart_after = Some(Instant::now());
    assert!(matches!(
        supervisor.restart_if_due(),
        Err(RoleError::RestartBudgetExhausted(4))
    ));
    assert!(matches!(supervisor.restart_if_due(), Ok(false)));
}

#[test]
fn role_log_is_bounded_and_rotated() {
    let dir = std::env::temp_dir().join(format!("dodged-role-log-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("log dir");
    let path = dir.join("net-role.log");
    copy_log(&vec![b'x'; 2500][..], &path, 1000);
    let len = |path: &Path| fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    assert!(len(&path) <= 1000 && len(&path) > 0);
    assert!(len(&dir.join("net-role.log.old")) <= 1000);
    let _ = fs::remove_dir_all(&dir);
}

/// S7: what a child writes to the handle of `bounded_log` lands in a log
/// that cannot grow past the limit, and the newest bytes are the ones kept.
#[cfg(windows)]
#[test]
fn child_log_is_bounded_and_keeps_the_newest_output() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("log dir");
    let path = dir.path().join("game-stdout.log");
    let (mut writer, copier) = crate::bounded_log(path.clone(), 1000).expect("log pipe");
    writer.write_all(&vec![b'x'; 2500]).expect("write");
    writer.write_all(b"last line").expect("write");
    drop(writer);
    copier.join().expect("copier");
    let log = fs::read(&path).expect("log");
    assert!(log.len() <= 1000 && log.ends_with(b"last line"));
    let old = fs::metadata(dir.path().join("game-stdout.log.old")).expect("old log");
    assert_eq!(old.len(), 1000);
}

#[cfg(windows)]
#[test]
fn role_log_rotation_failure_drains_without_growing_log() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

    let output = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../.work");
    fs::create_dir_all(&output).expect("fixture parent");
    let suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = output.join(format!("role-log-{}-{suffix}", std::process::id()));
    fs::create_dir(&dir).expect("fixture directory");
    let path = dir.join("net-role.log");
    let old = dir.join("net-role.log.old");
    fs::write(&path, vec![b'x'; 1000]).expect("full log");
    fs::write(&old, b"keep previous log").expect("previous log");
    let old_handle = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&old)
        .expect("lock previous log against replacement");
    let mut stderr = io::Cursor::new(vec![b'y'; 12_000]);

    copy_log(&mut stderr, &path, 1000);

    assert_eq!(stderr.position(), 12_000, "stderr is fully drained");
    assert_eq!(fs::metadata(&path).expect("log").len(), 1000);
    assert_eq!(fs::read(&old).expect("previous log"), b"keep previous log");
    drop(old_handle);
    fs::remove_file(path).expect("remove own log");
    fs::remove_file(old).expect("remove own previous log");
    fs::remove_dir(dir).expect("remove own fixture directory");
}

#[test]
fn role_stderr_reaches_its_log() {
    let dir = std::env::temp_dir().join(format!("dodged-role-err-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("log dir");
    let path = dir.join("net-role.log");
    #[cfg(windows)]
    let role = spec("cmd.exe", &["/C", "echo role-says-hi 1>&2"]);
    #[cfg(unix)]
    let role = spec("sh", &["-c", "echo role-says-hi >&2"]);
    let role = role.with_stderr_log(path.clone());
    let mut supervisor = RoleSupervisor::spawn(role, RestartPolicy::default()).expect("spawn");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline
        && !fs::read_to_string(&path).is_ok_and(|log| log.contains("role-says-hi"))
    {
        thread::sleep(Duration::from_millis(10));
    }
    let _ = supervisor.shutdown();
    assert!(fs::read_to_string(&path).is_ok_and(|log| log.contains("role-says-hi")));
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
fn fake_child_for_test() -> Child {
    Command::new("sh")
        .arg("-c")
        .arg("exit 0")
        .spawn()
        .expect("sh")
}

#[cfg(windows)]
fn fake_child_for_test() -> Child {
    Command::new("cmd")
        .args(["/C", "exit", "0"])
        .spawn()
        .expect("cmd")
}

#[test]
fn role_spec_runs_in_the_sandbox_it_was_made_with() {
    let sandbox = RoleSandbox {
        profile_name: "DODGED.Test".to_owned(),
        read_only: vec![PathBuf::from("library")],
        writable: vec![PathBuf::from("state")],
        working_directory: PathBuf::from("state"),
        temp_directory: PathBuf::from("temp"),
    };
    let spec = RoleSpec::current_executable(start_request(), sandbox.clone()).expect("current exe");
    assert!(spec.args.iter().any(|arg| arg == "--role=net"));
    assert_eq!(spec.isolation, RoleIsolation::AppContainer(sandbox));
}

#[test]
fn crashed_role_is_detected_and_can_restart_after_backoff() {
    let policy = RestartPolicy {
        max_attempts: 2,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(2),
    };
    let mut supervisor = RoleSupervisor::spawn(crashing_spec(), policy).expect("spawn");
    // Windows process creation can be delayed by concurrent cargo builds
    // and Defender scans; the assertion is about eventual lifecycle
    // detection, so keep the test bound generous without sleeping blindly.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut exited = false;
    while Instant::now() < deadline {
        if matches!(supervisor.poll(), PollResult::Exited(_)) {
            exited = true;
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(exited, "role did not exit in time");
    assert_eq!(supervisor.restart_attempts(), 1);
    while Instant::now() < deadline {
        match supervisor.restart_if_due() {
            Ok(true) => {
                let _ = supervisor.shutdown();
                return;
            }
            Err(RoleError::RestartNotDue(_)) => thread::sleep(Duration::from_millis(2)),
            other => panic!("unexpected restart result: {other:?}"),
        }
    }
    panic!("restart did not become due");
}

#[cfg(unix)]
fn crashing_spec() -> RoleSpec {
    spec("sh", &["-c", "exit 17"])
}

#[cfg(windows)]
fn crashing_spec() -> RoleSpec {
    spec("cmd.exe", &["/C", "exit", "17"])
}

#[test]
fn graceful_shutdown_waits_for_exit_without_kill() {
    // The fake role reads stdin until EOF and exits by itself, as the
    // real role does after `Shutdown`.
    let mut supervisor =
        RoleSupervisor::spawn(stdin_draining_spec(), RestartPolicy::default()).expect("spawn");
    match supervisor.shutdown().expect("shutdown") {
        ShutdownOutcome::Exited(_) => {}
        other => panic!("role was not allowed to exit gracefully: {other:?}"),
    }
    assert!(!supervisor.is_running().expect("state"));
}

#[test]
fn shutdown_kills_role_that_ignores_shutdown_after_grace() {
    let mut supervisor =
        RoleSupervisor::spawn(stubborn_spec(), RestartPolicy::default()).expect("spawn");
    let started = Instant::now();
    let outcome = supervisor
        .shutdown_within(Duration::from_millis(300))
        .expect("shutdown");
    assert!(matches!(outcome, ShutdownOutcome::Killed), "{outcome:?}");
    assert!(started.elapsed() >= Duration::from_millis(300));
}

// This non-reading process exits on its own after a few seconds even if
// a regression reintroduces a blocking write. No test can strand a child.
fn short_nonreader_spec() -> RoleSpec {
    #[cfg(windows)]
    {
        spec("ping.exe", &["-n", "6", "127.0.0.1"])
    }
    #[cfg(unix)]
    {
        spec("/bin/sh", &["-c", "exec /bin/sleep 5"])
    }
}

fn fill_pipe(supervisor: &mut RoleSupervisor) {
    let stdin = supervisor.stdin.as_mut().expect("input");
    // Large writes approach the capacity cheaply; one-byte writes then
    // fill its last fragment, so even the tiny Shutdown cannot fit.
    for bytes in [&[0x6d; 1024][..], &[0x6d][..]] {
        let mut full = false;
        for _ in 0..2048 {
            match stdin.write_until(bytes, Instant::now() + Duration::from_millis(50)) {
                Ok(()) => {}
                Err(error) => {
                    assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
                    full = true;
                    break;
                }
            }
        }
        assert!(full, "fixture did not fill the real input pipe");
    }
    assert!(supervisor.is_running().expect("live non-reader"));
}

#[test]
fn full_input_pipe_cannot_delay_shutdown_beyond_grace() {
    let mut supervisor =
        RoleSupervisor::spawn(short_nonreader_spec(), RestartPolicy::default()).expect("spawn");
    fill_pipe(&mut supervisor);
    let started = Instant::now();
    let outcome = supervisor
        .shutdown_within(Duration::from_millis(200))
        .expect("shutdown");
    assert!(matches!(outcome, ShutdownOutcome::Killed), "{outcome:?}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "shutdown bypassed its deadline: {:?}",
        started.elapsed()
    );
    assert!(!supervisor.is_running().expect("stopped"));
    assert!(supervisor.stdin.is_none());
}

#[test]
fn full_input_pipe_times_out_send_and_allows_fresh_restart() {
    let policy = RestartPolicy {
        base_delay: Duration::ZERO,
        max_delay: Duration::ZERO,
        ..Default::default()
    };
    let mut supervisor = RoleSupervisor::spawn(short_nonreader_spec(), policy).expect("spawn");
    fill_pipe(&mut supervisor);
    let started = Instant::now();
    assert!(matches!(
        supervisor.send_within(&Request::SetMode(Mode::Public), Duration::from_millis(200)),
        Err(RoleError::InputTimeout)
    ));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(!supervisor.is_running().expect("stopped"));
    assert_eq!(supervisor.restart_attempts(), 1);
    assert!(matches!(
        supervisor.send(&Request::Shutdown),
        Err(RoleError::OutputClosed)
    ));
    supervisor.spec = stdin_draining_spec();
    assert!(supervisor.restart_if_due().expect("fresh pipe"));
    supervisor
        .send(&Request::SetMode(Mode::Invisible))
        .expect("fresh write");
    assert!(matches!(
        supervisor.shutdown().expect("shutdown"),
        ShutdownOutcome::Exited(_)
    ));
}

#[test]
fn nonreader_cannot_block_initial_start_frame() {
    let mut role = short_nonreader_spec();
    // Still below the IPC frame bound, but beyond the OS pipe capacity.
    // A misconfigured Start must not hang before a supervisor exists.
    role.start = Request::Start {
        mode: Mode::Invisible,
        limits: Limits::default(),
        network: NetworkOptions {
            dht_bootstrap: vec!["x".repeat(1024); 512],
            ..Default::default()
        },
    };
    let started = Instant::now();
    assert!(matches!(
        RoleSupervisor::spawn(role, RestartPolicy::default()),
        Err(RoleError::InputTimeout)
    ));
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[test]
fn input_preserves_order_and_eof_for_a_reading_child() {
    #[cfg(windows)]
    let role = spec(
        "powershell.exe",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::OpenStandardInput().CopyTo([Console]::OpenStandardOutput())",
        ],
    );
    #[cfg(unix)]
    let role = spec("/bin/cat", &[]);
    let mut command = Command::new(role.executable);
    command
        .args(role.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    let mut stdin = {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
        RoleInput::prepare(&mut command).expect("pipe")
    };
    let mut child = command.spawn().expect("echo child");
    drop(command);
    #[cfg(unix)]
    let mut stdin = RoleInput::new(child.stdin.take().expect("stdin")).expect("nonblocking pipe");
    let requests = [
        start_request(),
        Request::SetMode(Mode::Public),
        Request::Shutdown,
    ];
    for request in &requests {
        let frame = encode_frame(&Message::Request(request.clone())).expect("frame");
        stdin
            .write_until(&frame, Instant::now() + Duration::from_secs(2))
            .expect("write");
    }
    drop(stdin);
    let stdout = child.stdout.take().expect("stdout");
    let mut child = RoleChild::Plain { child, _job: None };
    let outcome = wait_or_kill(&mut child, Duration::from_secs(5)).expect("echo exit");
    assert!(matches!(outcome, ShutdownOutcome::Exited(_)), "{outcome:?}");
    let mut reader = BufReader::new(stdout);
    for request in requests {
        assert_eq!(
            read_frame(&mut reader).expect("read"),
            Some(Message::Request(request))
        );
    }
    assert_eq!(read_frame(&mut reader).expect("EOF"), None);
}

#[cfg(unix)]
fn stdin_draining_spec() -> RoleSpec {
    spec("/bin/sh", &["-c", "/bin/cat >/dev/null"])
}

#[cfg(windows)]
fn stdin_draining_spec() -> RoleSpec {
    // findstr consumes the piped frames and exits on EOF.
    spec("findstr.exe", &["dodged-no-match"])
}

#[cfg(unix)]
fn stubborn_spec() -> RoleSpec {
    spec("/bin/sh", &["-c", "exec /bin/sleep 30"])
}

#[cfg(windows)]
fn stubborn_spec() -> RoleSpec {
    // ping ignores stdin; loopback only. The Job Object kills the tree.
    spec("ping.exe", &["-n", "30", "127.0.0.1"])
}

/// B13: the queue of role events is bounded. A role that floods its stdout
/// is not read further until the events are polled, and none is lost.
#[test]
fn role_event_queue_is_bounded() {
    let frame = encode_frame(&Message::Event(Event::Error(dodged_ipc::Fault::BadFrame))).unwrap();
    let total = EVENT_QUEUE * 4;
    let read = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    struct Counted(
        io::Cursor<Vec<u8>>,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    );
    impl io::Read for Counted {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            // One byte at a time, so the count is exact despite BufReader.
            let read = self.0.read(&mut buffer[..1])?;
            self.1.fetch_add(read, std::sync::atomic::Ordering::SeqCst);
            Ok(read)
        }
    }
    let output = Counted(io::Cursor::new(frame.repeat(total)), read.clone());
    let (tx, rx) = mpsc::sync_channel(EVENT_QUEUE);
    let reader = std::thread::spawn(move || read_events(output, tx));
    std::thread::sleep(Duration::from_millis(300));
    // The queue plus the one event the blocked reader holds.
    let taken = read.load(std::sync::atomic::Ordering::SeqCst);
    assert!(
        taken <= frame.len() * (EVENT_QUEUE + 1),
        "read {taken} bytes"
    );
    let events = rx.iter().filter(|e| matches!(e, RoleEvent::Event(_)));
    assert_eq!(events.count(), total);
    reader.join().unwrap();
}
