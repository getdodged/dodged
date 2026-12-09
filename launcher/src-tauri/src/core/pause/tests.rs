//! The pause of the games under a native window (policy §1, §3), with real
//! probe processes on the screen.
use super::*;
use std::time::{Duration, Instant};

// ---- the overlay probe: a topmost window of another process ----

/// The probe's «game»: this test binary started again with
/// `DODGED_OVERLAY_PROBE` = a counter file. It opens a topmost window
/// over everything and counts up while its thread runs. With
/// `DODGED_OVERLAY_HUNG` it never processes a message: its window cannot
/// be hidden from outside. With `DODGED_OVERLAY_LOCKED` it first gives its
/// process object an empty DACL: no other process of the user can open it.
#[test]
#[ignore = "helper process of the_window_pauses_and_hides_the_game"]
fn overlay_probe_game() {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let Some(counter) = std::env::var_os("DODGED_OVERLAY_PROBE") else {
        return;
    };
    let hung = std::env::var_os("DODGED_OVERLAY_HUNG").is_some();
    if std::env::var_os("DODGED_OVERLAY_LOCKED").is_some() {
        lock_own_process();
    }
    let class: Vec<u16> = "STATIC".encode_utf16().chain([0]).collect();
    let title: Vec<u16> = "DODGED overlay probe".encode_utf16().chain([0]).collect();
    // SAFETY: plain Win32 calls on this thread with NUL-terminated strings.
    unsafe {
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_VISIBLE | WS_BORDER,
            100,
            100,
            300,
            120,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        );
        assert!(!window.is_null());
        let started = Instant::now();
        let mut ticks = 0u64;
        let mut msg = std::mem::zeroed::<MSG>();
        while started.elapsed() < Duration::from_secs(60) {
            while !hung && PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            ticks += 1;
            let _ = std::fs::write(&counter, ticks.to_string());
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Gives this process an empty DACL, as a hostile game may do.
fn lock_own_process() {
    use windows_sys::Win32::Security::Authorization::{SetSecurityInfo, SE_KERNEL_OBJECT};
    use windows_sys::Win32::Security::{
        InitializeAcl, ACL, ACL_REVISION, DACL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: an ACL header in a buffer of its size; the pseudo handle of
    // this process.
    unsafe {
        let mut acl: ACL = std::mem::zeroed();
        let size = std::mem::size_of::<ACL>() as u32;
        assert_ne!(InitializeAcl(&mut acl, size, ACL_REVISION), 0);
        let set = SetSecurityInfo(
            GetCurrentProcess(),
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &acl,
            std::ptr::null(),
        );
        assert_eq!(set, 0, "SetSecurityInfo");
    }
}

/// Started probes in one Job, as the launcher holds the processes of a game:
/// the first is the game, the others are processes it started.
pub(crate) struct Probes {
    children: Vec<std::process::Child>,
    counters: Vec<std::path::PathBuf>,
    job: std::os::windows::io::OwnedHandle,
    dir: tempfile::TempDir,
}

impl Probes {
    fn pid(&self) -> u32 {
        self.children[0].id()
    }
    /// The ticks of the probe `index`.
    fn ticks_of(&self, index: usize) -> u64 {
        std::fs::read_to_string(&self.counters[index])
            .ok()
            .and_then(|t| t.trim().parse().ok())
            .unwrap_or(0)
    }
    pub(crate) fn ticks(&self) -> u64 {
        self.ticks_of(0)
    }
    /// The processes of these probes, as a launch hands them to `start_game`.
    fn processes(&self) -> dodged_roles::sandbox::JobProcesses {
        dodged_roles::sandbox::JobProcesses::from_job(self.job.try_clone().unwrap())
    }
    pub(crate) fn game(&self) -> GameProcess {
        GameProcess {
            processes: self.processes(),
        }
    }
}

impl Drop for Probes {
    fn drop(&mut self) {
        for child in &mut self.children {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Runs `test` against one started probe and stops it whatever the outcome.
pub(crate) fn with_probe(hung: bool, test: impl FnOnce(&Probes)) {
    with_probes(hung, 1, test)
}

/// Runs `test` against `count` started probes in one Job and stops them
/// whatever the outcome.
fn with_probes(hung: bool, count: usize, test: impl FnOnce(&Probes)) {
    with_locked_probes(hung, count, &[], test)
}

/// [`with_probes`] where the probes at the indexes `locked` lock their
/// process objects ([`lock_own_process`]).
fn with_locked_probes(hung: bool, count: usize, locked: &[usize], test: impl FnOnce(&Probes)) {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
    let _screen = crate::core::window::SCREEN
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // SAFETY: an unnamed Job; a null handle means failure.
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    assert!(!job.is_null());
    let mut probes = Probes {
        children: Vec::new(),
        counters: Vec::new(),
        // SAFETY: a fresh handle, owned from here on.
        job: unsafe { OwnedHandle::from_raw_handle(job as _) },
        dir: tempfile::tempdir().unwrap(),
    };
    for index in 0..count {
        let counter = probes.dir.path().join(format!("ticks-{index}"));
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "core::pause::tests::overlay_probe_game",
                "--ignored",
                "--nocapture",
            ])
            .env("DODGED_OVERLAY_PROBE", &counter)
            .stdout(std::process::Stdio::null());
        if hung {
            command.env("DODGED_OVERLAY_HUNG", "1");
        }
        if locked.contains(&index) {
            command.env("DODGED_OVERLAY_LOCKED", "1");
        }
        let child = command.spawn().unwrap();
        // SAFETY: both handles are open.
        let assigned = unsafe {
            AssignProcessToJobObject(probes.job.as_raw_handle() as _, child.as_raw_handle() as _)
        };
        probes.children.push(child);
        probes.counters.push(counter);
        assert_ne!(assigned, 0, "{}", std::io::Error::last_os_error());
    }
    for (index, child) in probes.children.iter().enumerate() {
        wait("the probe shows its window", &|| {
            !native::visible_windows(child.id()).is_empty() && probes.ticks_of(index) > 0
        });
    }
    test(&probes);
}

/// The reading of a paused game when it holds still: suspension is
/// asynchronous, and a write the probe was in the middle of (the file is
/// cut, then written) still lands after `pause` returns — so the first
/// reading is taken a moment later, and none when the second differs.
fn still<T: PartialEq>(read: impl Fn() -> T) -> Option<T> {
    std::thread::sleep(Duration::from_millis(50));
    let first = read();
    std::thread::sleep(Duration::from_millis(300));
    (read() == first).then_some(first)
}

pub(crate) fn wait(what: &str, until: &dyn Fn() -> bool) {
    let started = Instant::now();
    while !until() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Policy §3 «на время окна процесс игры приостановлен, её окна скрыты»: a
/// process with a topmost window (an overlay) is paused for the window — its
/// window hidden, its process not running — and runs and shows again after.
#[test]
fn the_window_pauses_and_hides_the_game() {
    with_probe(false, |probe| {
        let pid = probe.pid();
        let process = probe.game();
        let paused = process.pause().expect("every window of the game is hidden");
        assert!(native::visible_windows(pid).is_empty());
        let frozen = still(|| probe.ticks()).expect("the game does not run while paused");
        drop(paused);
        wait("the game runs again", &|| probe.ticks() > frozen + 5);
        wait("its window is shown again", &|| {
            !native::visible_windows(pid).is_empty()
        });
    });
}

/// Policy §1: a game may start processes of its own (here a second probe in
/// its Job). A question of the launcher suspends every one of them and
/// hides all their windows — no process of the game can draw over the
/// payment, a consent or the seed phrase — and they run and show again
/// after it.
#[test]
fn a_question_pauses_and_hides_every_process_of_the_game() {
    with_probes(false, 2, |probes| {
        let _game = start_game(|| Ok::<_, ()>(probes.processes())).unwrap();
        let pids: Vec<u32> = probes.children.iter().map(|child| child.id()).collect();
        let counters = probes.counters.clone();
        let seen = std::rc::Rc::new(std::cell::RefCell::new(None));
        let answer = seen.clone();
        crate::core::sign::TEST_ANSWER.set(Some(Box::new(move |_| {
            let ticks = |path: &std::path::Path| std::fs::read_to_string(path).unwrap_or_default();
            let hidden = pids
                .iter()
                .all(|&pid| native::visible_windows(pid).is_empty());
            let all = || counters.iter().map(|path| ticks(path)).collect::<Vec<_>>();
            *answer.borrow_mut() = Some((hidden, still(all).is_some()));
            Some(())
        })));
        assert!(crate::core::sign::confirm("Вопрос лаунчера"));
        assert_eq!(
            *seen.borrow(),
            Some((true, true)),
            "(every window hidden, no process ran) while the question was open"
        );
        for (index, child) in probes.children.iter().enumerate() {
            let before = probes.ticks_of(index);
            wait("every process runs again", &|| {
                probes.ticks_of(index) > before + 5
            });
            wait("its window is shown again", &|| {
                !native::visible_windows(child.id()).is_empty()
            });
        }
    });
}

/// S6: a question of the launcher (a consent, the seed phrase, a launcher
/// version) pauses every running game as the payment window does — while it
/// is open the game's window is hidden, so the game cannot draw over the
/// text — and the game runs and shows again after it. A game is counted
/// from its start until its last process is gone, wherever its SDK channel
/// is: with the channel ended (or never opened) the question still hides
/// it; once the launch lets it go, it does not.
#[test]
fn a_question_hides_every_running_game() {
    with_probe(false, |probe| {
        let pid = probe.pid();
        let game = start_game(|| Ok::<_, ()>(probe.processes())).unwrap();
        // The channel borrowed the game and has ended.
        drop(game.clone());
        let hidden = std::rc::Rc::new(std::cell::Cell::new(false));
        let ask = |expect_hidden: bool| {
            let seen = hidden.clone();
            crate::core::sign::TEST_ANSWER.set(Some(Box::new(move |_| {
                seen.set(native::visible_windows(pid).is_empty());
                Some(())
            })));
            assert!(crate::core::sign::confirm("Вопрос лаунчера"));
            assert_eq!(hidden.get(), expect_hidden);
            let before = probe.ticks();
            wait("the game runs again", &|| probe.ticks() > before + 5);
            wait("its window is shown again", &|| {
                !native::visible_windows(pid).is_empty()
            });
        };
        ask(true);
        // The game is gone for the launch: nothing is paused any more.
        drop(game);
        // A window of another test may have counted the game before the
        // drop and hidden it: one window under the gate waits it out, then
        // its asynchronous show-again must land before the question.
        let _ = while_games_paused(None, || ());
        wait("no other window hides the game", &|| {
            !native::visible_windows(pid).is_empty()
        });
        ask(false);
    });
}

/// S6: with a game whose windows stay on the screen no window of the
/// launcher is shown at all, and the game is not left suspended.
#[test]
fn no_window_is_shown_over_a_game_that_stays_on_the_screen() {
    with_probe(true, |probe| {
        let game = probe.game();
        let shown = while_games_paused(Some(&game), || panic!("a window was shown"));
        assert_eq!(shown, None::<()>);
        let before = probe.ticks();
        wait("the game runs again", &|| probe.ticks() > before + 5);
    });
}

/// The gate: no game and no preparer starts under an open native window —
/// the start waits until the window closes — and `window_open` is true exactly while a
/// window is shown. A window that panicked leaves the gate usable.
#[test]
fn a_game_does_not_start_under_an_open_window() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (opened, is_open) = std::sync::mpsc::channel();
    let (close, closed) = std::sync::mpsc::channel::<()>();
    let window = std::thread::spawn(move || {
        while_games_paused(None, || {
            assert!(window_open());
            opened.send(()).unwrap();
            closed.recv().unwrap();
        })
    });
    is_open.recv().expect("the window is shown");
    let launched = std::sync::Arc::new(AtomicBool::new(false));
    let flag = launched.clone();
    let start = std::thread::spawn(move || {
        let launch = || {
            flag.store(true, Ordering::Release);
            Err::<dodged_roles::sandbox::JobProcesses, ()>(())
        };
        start_game(launch).is_err()
    });
    // A preparer starts deep inside the preparation, through the same
    // `start_game` that `games::prepare_operation` calls: it waits too.
    let prepared = std::sync::Arc::new(AtomicBool::new(false));
    let flag = prepared.clone();
    let preparer = std::thread::spawn(move || {
        start_game(|| -> anyhow::Result<dodged_roles::sandbox::JobProcesses> {
            flag.store(true, Ordering::Release);
            anyhow::bail!("the preparer did not start")
        })
        .is_err()
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !launched.load(Ordering::Acquire) && !prepared.load(Ordering::Acquire),
        "the starts of a game and a preparer wait for the window to close"
    );
    close.send(()).unwrap();
    assert_eq!(window.join().unwrap(), Some(()));
    assert!(start.join().unwrap() && preparer.join().unwrap());
    assert!(launched.load(Ordering::Acquire) && prepared.load(Ordering::Acquire));

    let died = std::panic::catch_unwind(|| while_games_paused(None, || panic!("the window died")));
    assert!(died.is_err());
    assert_eq!(while_games_paused(None, || 7), Some(7));
    // Under the gate no window is open.
    let _gate = gate();
    assert!(!window_open());
}

/// A process of the game that the launcher cannot open (it locked its
/// process object) cannot be suspended: no window of the launcher is shown,
/// and the whole game runs on with its windows on the screen.
#[test]
fn no_window_is_shown_over_a_process_that_cannot_be_paused() {
    with_locked_probes(false, 2, &[1], |probes| {
        let open = probes.processes().open(0).map(|_| ()).unwrap_err();
        assert_eq!(open.kind(), std::io::ErrorKind::PermissionDenied);
        let game = probes.game();
        let shown = while_games_paused(Some(&game), || panic!("a window was shown"));
        assert_eq!(shown, None::<()>);
        for (index, child) in probes.children.iter().enumerate() {
            let before = probes.ticks_of(index);
            wait("every process runs on", &|| {
                probes.ticks_of(index) > before + 5
            });
            assert!(!native::visible_windows(child.id()).is_empty());
        }
    });
}

/// While the game is paused no process joins it (its Job is held at one);
/// after the window it may start processes again.
#[test]
fn no_process_joins_a_paused_game() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    with_probe(false, |probe| {
        let join = || {
            let mut late = std::process::Command::new("cmd")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            // SAFETY: both handles are open.
            let joined = unsafe {
                AssignProcessToJobObject(probe.job.as_raw_handle() as _, late.as_raw_handle() as _)
            } != 0;
            late.kill().unwrap();
            late.wait().unwrap();
            joined
        };
        let game = probe.game();
        let paused = game.pause().expect("every window of the game is hidden");
        assert!(!join(), "no process joins a paused game");
        drop(paused);
        assert!(join(), "after the window it may start processes");
    });
}

/// A process of the game that ended during the pause does not cancel the
/// window: one that cannot be suspended because it has ended is left out.
#[test]
fn an_ended_process_does_not_cancel_the_pause() {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SUSPEND_RESUME, PROCESS_SYNCHRONIZE,
    };
    let mut child = std::process::Command::new("cmd")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    // SAFETY: a fresh handle, owned from here on.
    let process = unsafe {
        let raw = OpenProcess(PROCESS_SUSPEND_RESUME | PROCESS_SYNCHRONIZE, 0, child.id());
        assert!(!raw.is_null());
        OwnedHandle::from_raw_handle(raw as _)
    };
    assert_eq!(native::suspend(&process), Some(true), "a running one stops");
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(
        native::suspend(&process),
        Some(false),
        "an ended one is left out"
    );
}

/// Only the pause that suspended the game resumes it: what `pause` drops
/// when its own suspension failed leaves the suspension of another window.
#[test]
fn a_pause_that_did_not_suspend_the_game_does_not_resume_it() {
    with_probe(false, |probe| {
        let process = probe.game();
        let paused = process.pause().expect("every window of the game is hidden");
        drop(Paused {
            _held: probe.processes().hold().unwrap(),
            suspended: Vec::new(),
            windows: Vec::new(),
        });
        let frozen = still(|| probe.ticks()).expect("still suspended by the first pause");
        drop(paused);
        wait("the game runs again", &|| probe.ticks() > frozen + 5);
    });
}
