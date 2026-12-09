//! Tests of the sandbox policy tables: each network flag maps to exactly its
//! capability SID.

use super::*;

#[test]
fn each_flag_gets_only_its_capability() {
    let game = |internet, lan| capability_sids(NetworkAccess::Game { internet, lan });
    assert!(game(false, false).is_empty(), "no flags, no network");
    assert_eq!(game(true, false), [INTERNET_CLIENT]);
    assert_eq!(game(false, true), [PRIVATE_NETWORK_CLIENT_SERVER]);
    assert_eq!(
        game(true, true),
        [INTERNET_CLIENT, PRIVATE_NETWORK_CLIENT_SERVER]
    );
    assert!(capability_sids(NetworkAccess::None).is_empty());
    // Only the net role may accept connections from the internet.
    assert_eq!(
        capability_sids(NetworkAccess::InternetClientServer),
        [INTERNET_CLIENT_SERVER]
    );
}

/// A launch Windows refused by policy carries its code; any other failure of
/// `CreateProcessW` keeps the system error under the name of the call.
#[test]
fn a_policy_refusal_of_create_process_is_told_apart() {
    for code in [786, 1260, 4551, 4556, 4557, 4558, 4559, 4580, 4581, 4582] {
        let error = create_process_error(io::Error::from_raw_os_error(code));
        assert_eq!(policy_refusal(&error), Some(code as u32), "{error}");
    }
    // Access denied, file not found, the antivirus, an invalid policy file.
    for code in [5, 2, 225, 226, 4552] {
        let system = io::Error::from_raw_os_error(code);
        let error = create_process_error(io::Error::from_raw_os_error(code));
        assert_eq!(policy_refusal(&error), None, "{error}");
        assert_eq!(error.kind(), system.kind());
        assert_eq!(
            error.to_string(),
            format!("CreateProcessW(AppContainer): {system}")
        );
    }
}

/// Policy §1: a game and its preparer may start processes, up to
/// [`GAME_PROCESSES`]; the network role stays a single process.
#[test]
fn only_a_game_and_its_preparer_start_processes() {
    let folders = crate::RoleSandbox {
        profile_name: "DODGED.Test.Unused".into(),
        read_only: Vec::new(),
        writable: Vec::new(),
        working_directory: PathBuf::new(),
        temp_directory: PathBuf::new(),
    };
    let role = SandboxSpec::net_role(PathBuf::from("role.exe"), Vec::new(), &folders);
    assert_eq!(role.child_processes, 0);
    let path = PathBuf::new;
    let preparer = SandboxSpec::preparer("p", path(), path(), path(), path(), path());
    assert_eq!(preparer.child_processes, GAME_PROCESSES);
    let permissions = Permissions::default();
    let game = SandboxSpec::game("g", path(), path(), vec![], vec![], path(), permissions);
    assert_eq!(game.child_processes, GAME_PROCESSES);
}

/// The pause under a native window: a held Job takes no new process while
/// its running ones go on, keeps its other limits (here
/// `KILL_ON_JOB_CLOSE`) and gets its own process limit back after.
#[test]
fn a_held_job_takes_no_new_process_and_keeps_its_running_ones() {
    use std::process::{Command, Stdio};
    // `cmd` reading its commands from a pipe runs until the pipe closes.
    let shell = || {
        Command::new("cmd")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    };
    let job = startup::make_job(false, 4).unwrap();
    let assign = |child: &std::process::Child| unsafe {
        AssignProcessToJobObject(job.as_raw_handle() as _, child.as_raw_handle() as _) != 0
    };
    let mut running = [shell(), shell()];
    assert!(running.iter().all(&assign));
    let processes = JobProcesses::from_job(job.try_clone().unwrap());
    let limits = || unsafe { extended_limits(job.as_raw_handle() as _).unwrap() };
    let before = limits().BasicLimitInformation;

    let held = processes.hold().unwrap();
    let during = limits().BasicLimitInformation;
    assert_eq!(during.ActiveProcessLimit, 1);
    assert_eq!(during.LimitFlags, before.LimitFlags);
    assert_eq!(processes.active().unwrap(), 2, "the running ones go on");
    for child in &mut running {
        assert!(child.try_wait().unwrap().is_none());
    }
    let mut late = shell();
    assert!(!assign(&late), "no process joins a held Job");
    late.kill().unwrap();
    late.wait().unwrap();

    drop(held);
    let after = limits().BasicLimitInformation;
    assert_eq!(after.ActiveProcessLimit, 4);
    assert_eq!(after.LimitFlags, before.LimitFlags);
    let mut joined = shell();
    assert!(assign(&joined), "after the hold a process joins again");
    assert_eq!(processes.active().unwrap(), 3);
    drop(processes);
    // KILL_ON_JOB_CLOSE survived the hold: closing the Job ends them all,
    // though their input is still open.
    drop(job);
    let started = std::time::Instant::now();
    for child in running.iter_mut().chain([&mut joined]) {
        while child.try_wait().unwrap().is_none() {
            assert!(started.elapsed().as_secs() < 10, "the Job kills them");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}
