//! Управление изолированными процессами DODGED.
//!
//! Крейт не знает путей игры и не передаёт их в роль. Он отвечает только за
//! жизненный цикл дочернего процесса и типизированный канал `dodged-ipc`.
//! Роль запускается только в AppContainer: модуль `sandbox` запускает процесс
//! с явными ресурсами. Запуск без песочницы есть
//! только у тестов (возможность `test-util`).

use dodged_ipc::{encode_frame, Event, FrameError, Message, Request};
use std::{
    ffi::OsString,
    path::PathBuf,
    process::ExitStatus,
    sync::mpsc::{Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};
use thiserror::Error;

mod input;
#[cfg(any(test, feature = "test-util"))]
mod plain;
mod process;
use input::RoleInput;
use process::{input_error, spawn_process, RoleChild};

#[cfg(windows)]
pub mod sandbox;

#[derive(Debug, Error)]
pub enum RoleError {
    #[error("cannot start role: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("role stdin is unavailable")]
    MissingStdin,
    #[error("role stdout is unavailable")]
    MissingStdout,
    #[error("IPC frame failed: {0}")]
    Frame(#[from] FrameError),
    #[error("role process failed: {0}")]
    Process(#[source] std::io::Error),
    #[error("role output reader stopped")]
    OutputClosed,
    #[error("role did not consume its IPC input before the deadline")]
    InputTimeout,
    #[error("the role sandbox exists on Windows only")]
    SandboxUnavailable,
    #[error("role restart is not due until {0:?}")]
    RestartNotDue(Duration),
    #[error("restart budget exhausted after {0} attempts")]
    RestartBudgetExhausted(u32),
    #[error("role is already running")]
    AlreadyRunning,
}

/// Описание запуска роли. В args роли передаётся только проверенный
/// абсолютный корень данных её AppContainer (`--dodged-net-root`); пути игр и
/// пользователя в args не передаются.
#[derive(Clone, Debug)]
pub struct RoleSpec {
    pub executable: PathBuf,
    pub args: Vec<OsString>,
    pub start: Request,
    pub isolation: RoleIsolation,
    /// The role's stderr goes here, bounded by [`ROLE_LOG_BYTES`]; `None`
    /// discards it.
    pub stderr_log: Option<PathBuf>,
}

/// Where a role runs: production code names the sandbox's resources when it
/// makes the spec ([`RoleSpec::current_executable`]).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RoleIsolation {
    AppContainer(RoleSandbox),
    /// Without a sandbox, for tests only.
    #[cfg(any(test, feature = "test-util"))]
    JobObject,
}

/// Explicit main-owned resources for the network role. Code access is limited
/// to the role executable; these read-only roots contain data, never code.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoleSandbox {
    pub profile_name: String,
    pub read_only: Vec<PathBuf>,
    pub writable: Vec<PathBuf>,
    pub working_directory: PathBuf,
    pub temp_directory: PathBuf,
}

impl RoleSpec {
    pub fn current_executable(start: Request, sandbox: RoleSandbox) -> Result<Self, RoleError> {
        std::env::current_exe()
            .map(|executable| Self {
                executable,
                args: vec![OsString::from("--role=net")],
                start,
                isolation: RoleIsolation::AppContainer(sandbox),
                stderr_log: None,
            })
            .map_err(RoleError::Spawn)
    }

    /// Keeps the role's stderr in `path` (see [`RoleSpec::stderr_log`]).
    pub fn with_stderr_log(self, path: PathBuf) -> Self {
        Self {
            stderr_log: Some(path),
            ..self
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RestartPolicy {
    pub max_attempts: u32,
    pub base_delay: Duration,
    pub max_delay: Duration,
}

impl Default for RestartPolicy {
    fn default() -> Self {
        Self {
            // The architecture permits three restarts in a ten-minute
            // window. A supervisor never turns an unstable role into an
            // unbounded process factory.
            max_attempts: 3,
            base_delay: Duration::from_millis(250),
            max_delay: Duration::from_secs(30),
        }
    }
}

#[derive(Debug)]
pub enum RoleEvent {
    Event(Event),
    OutputError(RoleError),
}

/// Как завершилась роль при `RoleSupervisor::shutdown`.
#[derive(Debug)]
pub enum ShutdownOutcome {
    /// Процесс не был запущен.
    NotRunning,
    /// Роль вышла сама после `Shutdown`/EOF в пределах `SHUTDOWN_GRACE`.
    Exited(ExitStatus),
    /// Роль не вышла за отведённое время и была принудительно завершена.
    Killed,
}

/// Время, которое роль получает на аккуратное завершение (остановка загрузок,
/// роутера и endpoint) до принудительного kill.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// The entire frame must enter the pipe in this time. A role which stops
/// reading is terminated; partially written frames cannot be retried safely.
pub const INPUT_WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// Time a role gets to exit by itself after its output closed.
const OUTPUT_CLOSED_GRACE: Duration = Duration::from_secs(1);

/// Size of the role log; a full log moves to `<name>.old`, so the role
/// keeps at most twice this on disk.
pub const ROLE_LOG_BYTES: u64 = 1024 * 1024;

/// The one lock of process creation in the launcher. Windows hands every
/// inheritable handle of the parent to a child created without an explicit
/// handle list (`std::process::Command`), and a sandbox launch has such
/// handles for a moment (the SDK pipe, the read-only originals). Hold the
/// guard across every `Command::spawn`; the sandbox takes it by itself.
pub fn spawn_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The write end for a sandboxed child's stdout or stderr. Its text lands in
/// `path`, bounded like a role log: above `limit` bytes the log moves to
/// `<name>.old`, so the child keeps at most twice `limit` on disk and the
/// newest lines survive. The thread ends once the child has exited.
#[cfg(windows)]
pub fn bounded_log(
    path: PathBuf,
    limit: u64,
) -> std::io::Result<(std::fs::File, thread::JoinHandle<()>)> {
    let (reader, writer) = process::output_pipe()?;
    let copier = thread::Builder::new()
        .name("dodged-child-log".into())
        .spawn(move || process::copy_log(reader, &path, limit))?;
    Ok((writer, copier))
}

#[derive(Debug)]
pub enum PollResult {
    Running,
    Event(Event),
    Exited(ExitStatus),
    Failed(RoleError),
}

/// Управляет одним экземпляром роли. Вывод читается в отдельном потоке, а
/// поток управления не блокируется на чтении; запись ограничена deadline.
pub struct RoleSupervisor {
    spec: RoleSpec,
    policy: RestartPolicy,
    child: Option<RoleChild>,
    stdin: Option<RoleInput>,
    events: Receiver<RoleEvent>,
    restart_attempts: u32,
    restart_after: Option<Instant>,
    restart_window_start: Option<Instant>,
}

impl std::fmt::Debug for RoleSupervisor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RoleSupervisor")
            .field("executable", &self.spec.executable)
            .field("running", &self.child.is_some())
            .field("restart_attempts", &self.restart_attempts)
            .field(
                "restart_window_active",
                &self.restart_window_start.is_some(),
            )
            .finish()
    }
}

impl RoleSupervisor {
    pub fn spawn(spec: RoleSpec, policy: RestartPolicy) -> Result<Self, RoleError> {
        let spawned = spawn_process(&spec)?;
        Ok(Self {
            spec,
            policy,
            child: Some(spawned.child),
            stdin: Some(spawned.stdin),
            events: spawned.events,
            restart_attempts: 0,
            restart_after: None,
            restart_window_start: None,
        })
    }

    pub fn send(&mut self, request: &Request) -> Result<(), RoleError> {
        self.send_within(request, INPUT_WRITE_TIMEOUT)
    }

    fn send_within(&mut self, request: &Request, timeout: Duration) -> Result<(), RoleError> {
        let frame = encode_frame(&Message::Request(request.clone()))?;
        let stdin = self.stdin.as_mut().ok_or(RoleError::OutputClosed)?;
        if let Err(error) = stdin.write_until(&frame, Instant::now() + timeout) {
            // The peer may have received a partial frame. Close this stream
            // and stop the process before any caller can send another one.
            self.stdin = None;
            if let Some(mut child) = self.child.take() {
                child.terminate();
            }
            self.schedule_restart();
            return Err(input_error(error));
        }
        Ok(())
    }

    pub fn poll(&mut self) -> PollResult {
        if self.child.is_none() {
            return PollResult::Running;
        }
        match self.events.try_recv() {
            Ok(RoleEvent::Event(event)) => PollResult::Event(event),
            Ok(RoleEvent::OutputError(error)) => {
                // The reader has stopped, so the role can no longer be
                // observed. EOF is usually seen slightly before the exit:
                // give the role a moment, stop it otherwise, then restart.
                let outcome = self.reap();
                match (error, outcome) {
                    (RoleError::OutputClosed, Some(ShutdownOutcome::Exited(status))) => {
                        PollResult::Exited(status)
                    }
                    (error, _) => PollResult::Failed(error),
                }
            }
            Err(TryRecvError::Empty) => match self.child.as_mut() {
                Some(child) => match child.try_wait() {
                    Ok(Some(status)) => {
                        self.child = None;
                        self.stdin = None;
                        self.schedule_restart();
                        PollResult::Exited(status)
                    }
                    Ok(None) => PollResult::Running,
                    Err(error) => PollResult::Failed(RoleError::Process(error)),
                },
                None => PollResult::Running,
            },
            Err(TryRecvError::Disconnected) => {
                self.reap();
                PollResult::Failed(RoleError::OutputClosed)
            }
        }
    }

    /// Takes the child whose output reader has stopped: waits briefly for its
    /// own exit, kills it otherwise, and schedules the restart.
    fn reap(&mut self) -> Option<ShutdownOutcome> {
        let outcome = self
            .child
            .take()
            .and_then(|mut child| wait_or_kill(&mut child, OUTPUT_CLOSED_GRACE).ok());
        self.stdin = None;
        self.schedule_restart();
        outcome
    }

    pub fn restart_if_due(&mut self) -> Result<bool, RoleError> {
        if self.child.is_some() {
            return Err(RoleError::AlreadyRunning);
        }
        let Some(deadline) = self.restart_after else {
            return Ok(false);
        };
        let now = Instant::now();
        if now < deadline {
            return Err(RoleError::RestartNotDue(
                deadline.saturating_duration_since(now),
            ));
        }
        // `restart_attempts` counts crashes and failed spawns in the window:
        // the third failure still allows a restart, the fourth exhausts the
        // budget. The role then stays stopped and reports it once; a new
        // `spawn` starts it again.
        if self.restart_attempts > self.policy.max_attempts {
            self.restart_after = None;
            return Err(RoleError::RestartBudgetExhausted(self.restart_attempts));
        }
        let spawned = match spawn_process(&self.spec) {
            Ok(spawned) => spawned,
            Err(error) => {
                self.schedule_restart();
                return Err(error);
            }
        };
        self.events = spawned.events;
        self.child = Some(spawned.child);
        self.stdin = Some(spawned.stdin);
        self.restart_after = None;
        Ok(true)
    }

    /// Отправляет `Shutdown`, закрывает stdin (EOF — второй сигнал), ждёт
    /// выхода до `SHUTDOWN_GRACE` и только затем завершает процесс kill.
    pub fn shutdown(&mut self) -> Result<ShutdownOutcome, RoleError> {
        self.shutdown_within(SHUTDOWN_GRACE)
    }

    fn shutdown_within(&mut self, grace: Duration) -> Result<ShutdownOutcome, RoleError> {
        let deadline = Instant::now() + grace;
        if let Some(mut stdin) = self.stdin.take() {
            if let Ok(frame) = encode_frame(&Message::Request(Request::Shutdown)) {
                let write_deadline = deadline.min(Instant::now() + INPUT_WRITE_TIMEOUT);
                let _ = stdin.write_until(&frame, write_deadline);
            }
            // Closing the pipe sends EOF. Never flush pipe buffers: Windows
            // would wait for the non-reading peer and bypass our deadline.
        }
        let outcome = match self.child.take() {
            None => Ok(ShutdownOutcome::NotRunning),
            Some(mut child) => wait_or_kill(
                &mut child,
                deadline.saturating_duration_since(Instant::now()),
            ),
        };
        self.restart_after = None;
        self.restart_window_start = None;
        outcome
    }

    pub fn is_running(&mut self) -> Result<bool, RoleError> {
        let Some(child) = self.child.as_mut() else {
            return Ok(false);
        };
        child
            .try_wait()
            .map(|status| status.is_none())
            .map_err(RoleError::Process)
    }

    pub fn restart_attempts(&self) -> u32 {
        self.restart_attempts
    }

    fn schedule_restart(&mut self) {
        let now = Instant::now();
        if self
            .restart_window_start
            .is_none_or(|start| now.duration_since(start) > Duration::from_secs(10 * 60))
        {
            self.restart_window_start = Some(now);
            self.restart_attempts = 0;
        }
        self.restart_attempts = self.restart_attempts.saturating_add(1);
        let exp = self.restart_attempts.saturating_sub(1).min(16);
        let factor = 1u32 << exp;
        let delay = self
            .policy
            .base_delay
            .checked_mul(factor)
            .unwrap_or(self.policy.max_delay)
            .min(self.policy.max_delay);
        self.restart_after = Some(now + delay);
    }
}

fn wait_or_kill(child: &mut RoleChild, grace: Duration) -> Result<ShutdownOutcome, RoleError> {
    let deadline = Instant::now() + grace;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(ShutdownOutcome::Exited(status)),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                child.terminate();
                return Ok(ShutdownOutcome::Killed);
            }
            Err(error) => {
                child.terminate();
                return Err(RoleError::Process(error));
            }
        }
    }
}

impl Drop for RoleSupervisor {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod tests;
