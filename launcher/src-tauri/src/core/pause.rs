//! The games under a native window of the launcher (policy §1, §3): every
//! window — a payment, a question, a notice — is shown only through
//! [`while_games_paused`], with every running game and preparer paused and
//! its windows hidden; a game or a preparer starts only through
//! [`start_game`], never under an open window.

mod native;

/// The processes of a running game or preparer: its Job, held from its start
/// to its end, so it names every process the game starts.
pub(crate) struct GameProcess {
    processes: dodged_roles::sandbox::JobProcesses,
}

/// What a game is answered when its windows could not be hidden.
pub(crate) const NOT_HIDDEN: &str =
    "Окно DODGED не показано: окна игры не удалось скрыть на время этого окна.";

/// The game paused for a window: its processes suspended, its windows
/// hidden, its Job held at one process. Dropping it resumes the processes
/// this value suspended — only those — shows the windows again and lets the
/// game start processes.
pub(crate) struct Paused {
    /// Dropped after the resume: the game starts processes again.
    _held: dodged_roles::sandbox::HeldJob,
    /// The processes this value suspended, so it is the one that resumes them.
    suspended: Vec<std::os::windows::io::OwnedHandle>,
    windows: Vec<windows_sys::Win32::Foundation::HWND>,
}

/// The games and preparers that run now, each from its start until its
/// process is gone — whether it has an SDK channel or not.
static RUNNING: std::sync::Mutex<Vec<std::sync::Weak<GameProcess>>> =
    std::sync::Mutex::new(Vec::new());

/// The gate between a native window and the start of a game: held while a
/// window is prepared and open, and while a game starts and is counted. No
/// game starts under an open window, and a window opens only after a
/// starting game is counted. Not reentrant.
static GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// True while a native window of the launcher is on the screen.
static WINDOW_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn gate() -> std::sync::MutexGuard<'static, ()> {
    GATE.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Counts the `processes` of a game right after its start among the running
/// games until the result is dropped; only [`start_game`] calls it, under
/// the gate.
fn running_game(processes: dodged_roles::sandbox::JobProcesses) -> std::sync::Arc<GameProcess> {
    let game = std::sync::Arc::new(GameProcess { processes });
    let mut running = RUNNING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    running.retain(|other| other.strong_count() > 0);
    running.push(std::sync::Arc::downgrade(&game));
    game
}

/// Starts a game or a preparer (`launch` returns the Job of its processes)
/// and counts it, both under the gate: the start waits for an open native
/// window to close, and the next window pauses it. `launch` shows no native
/// window — the gate is not reentrant. The caller keeps the counted game
/// until its last process is gone.
pub(crate) fn start_game<E>(
    launch: impl FnOnce() -> Result<dodged_roles::sandbox::JobProcesses, E>,
) -> Result<std::sync::Arc<GameProcess>, E> {
    let _gate = gate();
    Ok(running_game(launch()?))
}

/// True while [`while_games_paused`] shows a window: the player is answering
/// it, and nothing else of the launcher may take the focus.
pub(crate) fn window_open() -> bool {
    WINDOW_OPEN.load(std::sync::atomic::Ordering::Acquire)
}

/// Shows a native window of the launcher (`window`) with every running game
/// paused and its windows hidden — and `asking`, the game the window is for,
/// when it is not among them: no game can draw over a window the player
/// answers. `None`: a game kept a window on the screen, nothing was shown.
/// One window at a time, under the gate; `window` must not show another
/// native window or start a game — the gate is not reentrant.
pub(crate) fn while_games_paused<R>(
    asking: Option<&GameProcess>,
    window: impl FnOnce() -> R,
) -> Option<R> {
    struct Open;
    impl Drop for Open {
        fn drop(&mut self) {
            WINDOW_OPEN.store(false, std::sync::atomic::Ordering::Release);
        }
    }
    let _gate = gate();
    let running: Vec<_> = RUNNING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter_map(std::sync::Weak::upgrade)
        .collect();
    let asking = asking.filter(|asking| running.iter().all(|game| !std::ptr::eq(&**game, *asking)));
    let mut paused = Vec::new();
    for game in running.iter().map(|game| &**game).chain(asking) {
        paused.push(game.pause()?);
    }
    WINDOW_OPEN.store(true, std::sync::atomic::Ordering::Release);
    let _open = Open;
    Some(window())
}

#[cfg(test)]
pub(super) mod tests;
