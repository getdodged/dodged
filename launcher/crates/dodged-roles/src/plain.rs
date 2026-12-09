//! Запуск роли без песочницы — только для тестов (возможность `test-util`):
//! боевой код роль иначе как в AppContainer не запускает. Окружение только
//! из разрешённых переменных, на Windows — Job Object, завершающий процесс
//! вместе с супервизором.

use dodged_ipc::{encode_frame, Message};
use std::{
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Instant,
};

use crate::{
    input::RoleInput,
    process::{copy_log, input_error, read_events, RoleChild, SpawnedRole, EVENT_QUEUE},
    RoleError, RoleSpec, INPUT_WRITE_TIMEOUT, ROLE_LOG_BYTES,
};

/// The kill-on-close Job of a role started without a sandbox.
#[cfg(windows)]
pub(crate) struct Job(windows_sys::Win32::Foundation::HANDLE);
#[cfg(not(windows))]
pub(crate) struct Job;

// The handle is owned by RoleSupervisor and only accessed while the
// supervisor is protected by the caller's Mutex. Moving that owner between
// threads does not duplicate or concurrently use the kernel handle.
#[cfg(windows)]
unsafe impl Send for Job {}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// Variables that survive `env_clear`. Windows keeps only the system
/// variables Winsock and the loader need; the role resolves its data root via
/// Known Folders (`dodged_ipc::managed_data_root`), not `LOCALAPPDATA`.
/// Other OSes keep the XDG data home inputs used by the same function.
#[cfg(windows)]
const ROLE_ENVIRONMENT: &[&str] = &["SystemRoot", "WINDIR", "SystemDrive"];
#[cfg(not(windows))]
const ROLE_ENVIRONMENT: &[&str] = &["XDG_DATA_HOME", "HOME"];

pub(super) fn spawn(spec: &RoleSpec) -> Result<SpawnedRole, RoleError> {
    let mut command = Command::new(&spec.executable);
    command
        .args(&spec.args)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(if spec.stderr_log.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    for name in ROLE_ENVIRONMENT {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    let spawning = crate::spawn_lock();
    #[cfg(windows)]
    let mut stdin = RoleInput::prepare(&mut command).map_err(RoleError::Spawn)?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.spawn().map_err(RoleError::Spawn)?;
    // In particular release the parent's copy of the Windows read end.
    drop(command);
    drop(spawning);
    #[cfg(windows)]
    let job = match attach_job(&child) {
        Ok(job) => Some(job),
        Err(error) => {
            terminate_child(&mut child);
            return Err(error);
        }
    };
    #[cfg(not(windows))]
    let job = None;
    #[cfg(unix)]
    let mut stdin = match child.stdin.take().map(RoleInput::new) {
        Some(Ok(stdin)) => stdin,
        Some(Err(error)) => {
            terminate_child(&mut child);
            return Err(RoleError::Process(error));
        }
        None => {
            terminate_child(&mut child);
            return Err(RoleError::MissingStdin);
        }
    };
    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            terminate_child(&mut child);
            return Err(RoleError::MissingStdout);
        }
    };
    if let (Some(stderr), Some(path)) = (child.stderr.take(), spec.stderr_log.clone()) {
        // Without the thread the pipe fills and the role blocks on stderr.
        if let Err(error) = thread::Builder::new()
            .name("dodged-role-log".into())
            .spawn(move || copy_log(stderr, &path, ROLE_LOG_BYTES))
        {
            terminate_child(&mut child);
            return Err(RoleError::Spawn(error));
        }
    }
    let start = encode_frame(&Message::Request(spec.start.clone()));
    let sent = start.map_err(RoleError::Frame).and_then(|frame| {
        stdin
            .write_until(&frame, Instant::now() + INPUT_WRITE_TIMEOUT)
            .map_err(input_error)
    });
    if let Err(error) = sent {
        terminate_child(&mut child);
        return Err(error);
    }

    let (tx, rx) = mpsc::sync_channel(EVENT_QUEUE);
    if let Err(error) = thread::Builder::new()
        .name("dodged-role-output".into())
        .spawn(move || read_events(stdout, tx))
    {
        terminate_child(&mut child);
        return Err(RoleError::Spawn(error));
    }
    Ok(SpawnedRole {
        events: rx,
        child: RoleChild::Plain { child, _job: job },
        stdin,
    })
}

fn terminate_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(windows)]
fn attach_job(child: &Child) -> Result<Job, RoleError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(RoleError::Process(std::io::Error::last_os_error()));
        }
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok: windows_sys::core::BOOL = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&mut limits as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok == 0 || AssignProcessToJobObject(job, child.as_raw_handle() as _) == 0 {
            windows_sys::Win32::Foundation::CloseHandle(job);
            return Err(RoleError::Process(std::io::Error::last_os_error()));
        }
        Ok(Job(job))
    }
}
