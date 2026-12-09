//! The Windows side of the pause (policy §3): while a native window of the
//! launcher is open, every process of the game is suspended and its windows
//! are hidden.

use super::{GameProcess, Paused};
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HANDLE, HWND, LPARAM, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{WaitForSingleObject, PROCESS_SUSPEND_RESUME};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible, ShowWindowAsync, SW_HIDE, SW_SHOW,
};

/// A game has this long to take its windows off the screen for a window of
/// the launcher.
const HIDE_TIME: Duration = Duration::from_millis(500);

/// How long a process that refused the suspension may take to end.
const ENDING_TIME: u32 = 100;

// The whole process at once: no thread of it runs between the call and its
// return, whatever threads it starts meanwhile.
#[link(name = "ntdll")]
extern "system" {
    fn NtSuspendProcess(process: HANDLE) -> i32;
    fn NtResumeProcess(process: HANDLE) -> i32;
}

impl GameProcess {
    /// Hides the windows of every process of the game and suspends them all
    /// until the result is dropped; meanwhile the game starts no process (its
    /// Job is held at one). `None`: a window of the game stays on the
    /// screen, a process of the game cannot be opened or did not stop, or
    /// the game's processes cannot be read — the game runs again and no
    /// window of the launcher may be shown over it.
    pub(crate) fn pause(&self) -> Option<Paused> {
        let mut paused = Paused {
            _held: self.processes.hold().ok()?,
            suspended: Vec::new(),
            windows: Vec::new(),
        };
        // From here the list only shrinks: no process joins a held Job.
        let members = self.processes.open(PROCESS_SUSPEND_RESUME).ok()?;
        let pids: Vec<u32> = members.iter().map(|(pid, _)| *pid).collect();
        let started = Instant::now();
        loop {
            // Hide first: a suspended process cannot process the hide. Every
            // round asks anew: a window may come back late, brought by the
            // launcher's window that has just closed.
            let visible = windows_of(&pids);
            for &window in &visible {
                // SAFETY: async: a hung or hostile game cannot block main.
                unsafe { ShowWindowAsync(window, SW_HIDE) };
                if !paused.windows.contains(&window) {
                    paused.windows.push(window);
                }
            }
            if !visible.is_empty() && started.elapsed() < HIDE_TIME {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            for (_, process) in &members {
                // Kept before the suspension, so that `paused` resumes it.
                let process = process.try_clone().ok()?;
                if suspend(&process)? {
                    paused.suspended.push(process);
                }
            }
            // A window shown between the hide and the suspension: the game
            // runs on and the next round hides it.
            if windows_of(&pids).is_empty() {
                return Some(paused);
            } else if started.elapsed() >= HIDE_TIME {
                return None;
            }
            paused.resume();
        }
    }
}

/// Suspends `process`: `Some(true)`. A process that has ended meanwhile
/// cannot be suspended and needs not be: `Some(false)`. `None`: a running
/// process did not stop.
pub(super) fn suspend(process: &OwnedHandle) -> Option<bool> {
    let handle = process.as_raw_handle() as HANDLE;
    // SAFETY: the handle is open with PROCESS_SUSPEND_RESUME and SYNCHRONIZE.
    if unsafe { NtSuspendProcess(handle) } >= 0 {
        return Some(true);
    }
    // A process that is ending is gone within moments.
    // SAFETY: as above.
    let ended = unsafe { WaitForSingleObject(handle, ENDING_TIME) } == WAIT_OBJECT_0;
    ended.then_some(false)
}

impl Paused {
    /// Resumes only what this value suspended: a resume without it would
    /// undo the suspension of another window.
    fn resume(&mut self) {
        for process in self.suspended.drain(..) {
            // SAFETY: suspended once by this value; the handle is open.
            unsafe { NtResumeProcess(process.as_raw_handle() as _) };
        }
    }
}

fn show_again(window: HWND) {
    // SAFETY: a stale handle is ignored by the system.
    unsafe { ShowWindowAsync(window, SW_SHOW) };
}

impl Drop for Paused {
    fn drop(&mut self) {
        self.resume();
        self.windows.drain(..).for_each(show_again);
    }
}

/// Visible top-level windows of process `pid`.
#[cfg(test)]
pub(crate) fn visible_windows(pid: u32) -> Vec<HWND> {
    windows_of(&[pid])
}

/// Visible top-level windows of the processes `pids`.
fn windows_of(pids: &[u32]) -> Vec<HWND> {
    struct Find<'a> {
        pids: &'a [u32],
        found: Vec<HWND>,
    }
    unsafe extern "system" fn each(window: HWND, l: LPARAM) -> windows_sys::core::BOOL {
        let find = &mut *(l as *mut Find);
        let mut owner = 0;
        GetWindowThreadProcessId(window, &mut owner);
        if find.pids.contains(&owner) && IsWindowVisible(window) != 0 {
            find.found.push(window);
        }
        1
    }
    let mut find = Find {
        pids,
        found: Vec::new(),
    };
    // SAFETY: `find` outlives the synchronous enumeration.
    unsafe { EnumWindows(Some(each), &mut find as *mut Find as LPARAM) };
    find.found
}
