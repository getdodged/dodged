//! Дочерний процесс роли в AppContainer: каналы stdin/stdout и ограниченный
//! по размеру журнал stderr. Запуск без песочницы — только у тестов
//! (`plain.rs`).

use dodged_ipc::{read_frame, FrameError, Message};
use std::{
    fs::{self, OpenOptions},
    io::{self, BufReader, Read, Write},
    path::Path,
    process::ExitStatus,
    sync::mpsc::{self, Receiver},
};

use crate::input::RoleInput;
#[cfg(any(test, feature = "test-util"))]
use crate::plain;
#[cfg(windows)]
use crate::sandbox;

use super::{RoleError, RoleEvent, RoleIsolation, RoleSpec};

pub(super) struct SpawnedRole {
    pub(super) events: Receiver<RoleEvent>,
    pub(super) child: RoleChild,
    pub(super) stdin: RoleInput,
}

pub(super) enum RoleChild {
    /// Without a sandbox, under the Job that ends it with the supervisor.
    #[cfg(any(test, feature = "test-util"))]
    Plain {
        child: std::process::Child,
        _job: Option<plain::Job>,
    },
    #[cfg(windows)]
    Sandbox(sandbox::SandboxProcess),
}

impl RoleChild {
    pub(super) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        match *self {
            #[cfg(any(test, feature = "test-util"))]
            Self::Plain { ref mut child, .. } => child.try_wait(),
            #[cfg(windows)]
            Self::Sandbox(ref mut child) => child.try_wait(),
        }
    }

    pub(super) fn terminate(&mut self) {
        match *self {
            #[cfg(any(test, feature = "test-util"))]
            Self::Plain { ref mut child, .. } => {
                let _ = child.kill();
                let _ = child.wait();
            }
            #[cfg(windows)]
            Self::Sandbox(ref mut child) => {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

pub(super) fn spawn_process(spec: &RoleSpec) -> Result<SpawnedRole, RoleError> {
    match &spec.isolation {
        #[cfg(any(test, feature = "test-util"))]
        RoleIsolation::JobObject => plain::spawn(spec),
        #[cfg(windows)]
        RoleIsolation::AppContainer(resources) => spawn_sandboxed_role(spec, resources),
        #[cfg(not(windows))]
        RoleIsolation::AppContainer(_) => Err(RoleError::SandboxUnavailable),
    }
}

#[cfg(windows)]
fn spawn_sandboxed_role(
    spec: &RoleSpec,
    resources: &super::RoleSandbox,
) -> Result<SpawnedRole, RoleError> {
    use super::{INPUT_WRITE_TIMEOUT, ROLE_LOG_BYTES};
    use dodged_ipc::encode_frame;
    use std::{thread, time::Instant};
    let (mut stdin, input) = RoleInput::pipe().map_err(RoleError::Spawn)?;
    let (stdout, output) = output_pipe().map_err(RoleError::Spawn)?;
    // The log's thread ends by itself if the start fails: its writer closes.
    let log = spec
        .stderr_log
        .clone()
        .map(|path| crate::bounded_log(path, ROLE_LOG_BYTES))
        .transpose()
        .map_err(RoleError::Spawn)?;
    let mut child = RoleChild::Sandbox(
        sandbox::spawn(sandbox::SandboxSpec {
            stdin: Some(input),
            stdout: Some(output),
            stderr: log.map(|(writer, _)| writer),
            ..sandbox::SandboxSpec::net_role(spec.executable.clone(), spec.args.clone(), resources)
        })
        .map_err(RoleError::Spawn)?,
    );
    let sent = encode_frame(&Message::Request(spec.start.clone()))
        .map_err(RoleError::Frame)
        .and_then(|frame| {
            stdin
                .write_until(&frame, Instant::now() + INPUT_WRITE_TIMEOUT)
                .map_err(input_error)
        });
    if let Err(error) = sent {
        child.terminate();
        return Err(error);
    }
    let (tx, events) = mpsc::sync_channel(EVENT_QUEUE);
    if let Err(error) = thread::Builder::new()
        .name("dodged-role-output".into())
        .spawn(move || read_events(stdout, tx))
    {
        child.terminate();
        return Err(RoleError::Spawn(error));
    }
    Ok(SpawnedRole {
        events,
        child,
        stdin,
    })
}

#[cfg(windows)]
pub(super) fn output_pipe() -> io::Result<(fs::File, fs::File)> {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::System::Pipes::CreatePipe;
    let mut read = std::ptr::null_mut();
    let mut write = std::ptr::null_mut();
    if unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // Both parent handles start non-inheritable. sandbox duplicates only the
    // child end into its explicit HANDLE_LIST.
    Ok(unsafe {
        (
            fs::File::from_raw_handle(read),
            fs::File::from_raw_handle(write),
        )
    })
}

pub(super) fn input_error(error: io::Error) -> RoleError {
    if error.kind() == io::ErrorKind::TimedOut {
        RoleError::InputTimeout
    } else {
        RoleError::Process(error)
    }
}

/// Appends the role's stderr to `path`; above `limit` the log moves to
/// `<name>.old`. Output is drained even when the file cannot be written.
pub(super) fn copy_log(mut stderr: impl Read, path: &Path, limit: u64) {
    let open = || OpenOptions::new().create(true).append(true).open(path);
    let mut file = open().ok();
    let mut written = file
        .as_ref()
        .and_then(|file| file.metadata().ok())
        .map_or(0, |meta| meta.len());
    let mut buffer = [0u8; 4096];
    while let Ok(read @ 1..) = stderr.read(&mut buffer) {
        let mut rest = &buffer[..read];
        while !rest.is_empty() {
            if written >= limit {
                drop(file.take());
                let mut old = path.as_os_str().to_owned();
                old.push(".old");
                if fs::rename(path, old).is_err() {
                    // Reopening the same full file in append mode would bypass
                    // the bound. Keep stderr flowing even if rotation is blocked.
                    let _ = io::copy(&mut stderr, &mut io::sink());
                    return;
                }
                file = open().ok();
                written = 0;
            }
            let (now, later) = rest.split_at(rest.len().min((limit - written) as usize));
            if let Some(log) = file.as_mut() {
                let _ = log.write_all(now);
            }
            written += now.len() as u64;
            rest = later;
        }
    }
    let _ = io::copy(&mut stderr, &mut io::sink());
}

/// Events read from the role and not yet polled. When the queue is full the
/// reader waits, the pipe fills and the role blocks on its stdout: a role
/// cannot grow the memory of the main process (a frame is at most 1 MiB).
pub(super) const EVENT_QUEUE: usize = 256;

pub(super) fn read_events(stdout: impl Read, tx: mpsc::SyncSender<RoleEvent>) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_frame(&mut reader) {
            Ok(Some(Message::Event(event))) => {
                if tx.send(RoleEvent::Event(event)).is_err() {
                    return;
                }
            }
            Ok(Some(Message::Request(_))) => {
                let _ = tx.send(RoleEvent::OutputError(RoleError::Frame(
                    FrameError::Decode("role output contained Request".to_owned()),
                )));
                return;
            }
            Ok(None) => {
                let _ = tx.send(RoleEvent::OutputError(RoleError::OutputClosed));
                return;
            }
            Err(error) => {
                let _ = tx.send(RoleEvent::OutputError(RoleError::Frame(error)));
                return;
            }
        }
    }
}
