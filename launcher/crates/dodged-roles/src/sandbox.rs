//! Windows AppContainer launch. The caller supplies already verified managed
//! files; this module restricts their use and never authorizes a release.
//!
//! Creation remains suspended until the token, the child-process policy and
//! the Job Object are verified. Dropping the process kills its job before
//! releasing file/ACL leases.
//!
//! Beyond files, network and the process count, every sandboxed process gets:
//! - Job UI limits: no creating or switching desktops (fake full-screen
//!   prompts), no logging off or shutting down the session, no windows of
//!   other processes (their handles and titles), and no clipboard unless
//!   [`SandboxSpec::clipboard`] grants it (clippers swap copied wallet
//!   addresses and harvest seed phrases). The screen itself stays readable:
//!   a sandboxed process can still take a screenshot;
//! - processes: the network role is a single process — the child-process
//!   policy in its token refuses children even through a broker such as WMI.
//!   A game or a preparer may start up to [`GAME_PROCESSES`]; every one stays
//!   in its Job and container, and the game lasts while one of them lives
//!   (reference-launcher-policy §1).

mod acl;
mod startup;
mod token;
mod validation;

use dodged_sdk_proto::permissions::Permissions;
use std::{
    ffi::{OsStr, OsString},
    fs::{File, OpenOptions},
    io,
    mem::{size_of, zeroed},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
        process::ExitStatusExt,
    },
    path::{Path, PathBuf},
    process::ExitStatus,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Security::*,
    System::{JobObjects::*, Threading::*},
};

pub use acl::{inherit_parent_acl, linked_entry, LinkedEntry};
use startup::{
    command_line, environment, inherit_handle, inherit_read_input, make_job, Attributes,
};
use token::{child_policy_flags, profile_registry, verify_token, ActiveProfile, AppSid, LocalSid};
use validation::{validate_profile_name, validate_spec};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetworkAccess {
    None,
    /// The `net` role: internet client and host. No private-network
    /// capability is granted.
    InternetClientServer,
    /// A game: exactly its manifest flags `internet` and `lan` (protocol
    /// §7.1), nothing more. Loopback to other local processes, this PC's own
    /// LAN address included, stays closed (AppContainer rule, no exemption).
    Game {
        internet: bool,
        lan: bool,
    },
}

/// `internetClient`: outgoing connections to the internet. On a network with
/// the Windows profile "Public" every address but loopback counts as
/// internet, so this also reaches the LAN (router, other devices).
const INTERNET_CLIENT: &str = "S-1-15-3-1";
/// `internetClientServer`: internetClient plus incoming connections.
const INTERNET_CLIENT_SERVER: &str = "S-1-15-3-2";
/// `privateNetworkClientServer`: the LAN of a network with the profile
/// "Private" (or a domain); on a "Public" network it gives nothing.
const PRIVATE_NETWORK_CLIENT_SERVER: &str = "S-1-15-3-3";

/// The capability SIDs of `network`: the one place where permission flags
/// meet the OS (reference-launcher-policy §1). A game without flags gets no
/// network capability at all.
pub fn capability_sids(network: NetworkAccess) -> Vec<&'static str> {
    match network {
        NetworkAccess::None => vec![],
        NetworkAccess::InternetClientServer => vec![INTERNET_CLIENT_SERVER],
        NetworkAccess::Game { internet, lan } => [
            internet.then_some(INTERNET_CLIENT),
            lan.then_some(PRIVATE_NETWORK_CLIENT_SERVER),
        ]
        .into_iter()
        .flatten()
        .collect(),
    }
}

/// `PROCESS_CREATION_CHILD_PROCESS_RESTRICTED` (winbase.h): the token flag that
/// forbids creating child processes, including through brokers such as WMI.
const CHILD_PROCESS_RESTRICTED: u32 = 0x1;
/// Bit 0 of `PROCESS_MITIGATION_CHILD_PROCESS_POLICY`: NoChildProcessCreation.
const NO_CHILD_PROCESS_CREATION: u32 = 0x1;

/// How many processes a game or a preparer may run at once, itself included.
/// The probe of 2026-11-13 (`child_creation_paths_stay_in_the_job_and_container`
/// in `tests/sandbox_windows.rs`) showed that, with this limit and without
/// `CHILD_PROCESS_RESTRICTED`, `CreateProcess`, `ShellExecuteEx` and
/// `Shell.Application` start the process inside the Job and the AppContainer,
/// while WMI and `CREATE_BREAKAWAY_FROM_JOB` are refused.
pub const GAME_PROCESSES: u32 = 32;

/// `JOB_OBJECT_QUERY` (winnt.h): the right to read a Job's information.
const JOB_OBJECT_QUERY: u32 = 0x0004;
/// `JOB_OBJECT_SET_ATTRIBUTES` (winnt.h): the right to change its limits.
const JOB_OBJECT_SET_ATTRIBUTES: u32 = 0x0010;

/// Job UI limits for `clipboard`. `HANDLES` hides the windows of every
/// process outside the Job: the game cannot enumerate them or read their
/// titles (its own windows work as usual). `SYSTEMPARAMETERS` and
/// `DISPLAYSETTINGS` stay allowed: games use them (sticky keys, resolution).
/// `GLOBALATOMS` waits for a compatibility run with Unity, IME and overlays.
pub fn ui_restrictions(clipboard: bool) -> u32 {
    let mut flags =
        JOB_OBJECT_UILIMIT_DESKTOP | JOB_OBJECT_UILIMIT_EXITWINDOWS | JOB_OBJECT_UILIMIT_HANDLES;
    if !clipboard {
        flags |= JOB_OBJECT_UILIMIT_READCLIPBOARD | JOB_OBJECT_UILIMIT_WRITECLIPBOARD;
    }
    flags
}

pub struct SandboxSpec {
    pub profile_name: String,
    pub executable: PathBuf,
    pub args: Vec<OsString>,
    /// Exact files, or dedicated immutable directories. Directories must not
    /// contain unrelated data; their descendants receive read/execute access.
    pub read_only: Vec<PathBuf>,
    /// Launcher-owned immutable data only; descendants may be read, never
    /// written or executed. Original game installations must not appear here.
    pub data_read_only: Vec<PathBuf>,
    /// Main-owned shared data, such as installed packs. The child only reads;
    /// main may add/remove files while it runs. No immutable descendant pins.
    pub shared_data_read_only: Vec<PathBuf>,
    /// Already validated original files. Only reduced read handles are inherited;
    /// their paths and DACLs are never opened or changed by the sandbox.
    /// DODGED_INPUT_HANDLES lists decimal handles separated by ';', in this
    /// order, for indices in the launcher's context. Each starts at offset zero.
    /// Windows duplicates share a cursor: the caller must stop using that cursor.
    pub read_inputs: Vec<File>,
    /// Dedicated save/temp directories only. Never the launcher's state root.
    pub writable: Vec<PathBuf>,
    pub working_directory: PathBuf,
    pub temp_directory: PathBuf,
    pub network: NetworkAccess,
    /// Clipboard read/write (the manifest permission `clipboard`, granted with
    /// the player's consent). Without it the Job blocks clipboard access.
    pub clipboard: bool,
    /// How many processes the sandbox allows. `0` (the network role) forbids
    /// children outright: the token carries `CHILD_PROCESS_RESTRICTED` and the
    /// Job's `ActiveProcessLimit` is 1. A non-zero `N` (a game or a preparer:
    /// [`GAME_PROCESSES`]) lets the process spawn children, caps the Job at
    /// `N` processes and drops the token flag, never granting `BREAKAWAY_OK`.
    pub child_processes: u32,
    /// Parent-opened standard handles; None uses NUL. No arbitrary handles leak.
    pub stdin: Option<File>,
    pub stdout: Option<File>,
    pub stderr: Option<File>,
}

/// Who may do what in the sandbox: the one table of the launcher's three
/// kinds of sandboxed process (reference-launcher-policy §1).
///
/// | | network | clipboard | processes | code (read, execute) | data (read) | writable |
/// | --- | --- | --- | --- | --- | --- | --- |
/// | `net_role` | internet, incoming too | no | one | its executable | main's packs, shared | its cache, state and temp |
/// | `preparer` | none | no | up to [`GAME_PROCESSES`] | its directory | its context; originals by handle | its output and temp |
/// | `game` | the flags `internet`, `lan` | the flag `clipboard` | up to [`GAME_PROCESSES`] | the release | prepared data, its context; originals by handle | saves, logs and temp |
///
/// The caller adds what is not policy: arguments, the handles of the
/// originals and the standard streams.
impl SandboxSpec {
    /// The network role `executable` with the folders main gave it.
    pub fn net_role(
        executable: PathBuf,
        args: Vec<OsString>,
        folders: &crate::RoleSandbox,
    ) -> Self {
        Self {
            profile_name: folders.profile_name.clone(),
            read_only: vec![executable.clone()],
            executable,
            args,
            data_read_only: Vec::new(),
            shared_data_read_only: folders.read_only.clone(),
            read_inputs: Vec::new(),
            writable: folders.writable.clone(),
            working_directory: folders.working_directory.clone(),
            temp_directory: folders.temp_directory.clone(),
            network: NetworkAccess::InternetClientServer,
            clipboard: false,
            child_processes: 0,
            stdin: None,
            stdout: None,
            stderr: None,
        }
    }

    /// The preparer of a game: it runs in its own `directory`, reads
    /// `context` and writes `output` and `temporary`.
    pub fn preparer(
        profile_name: &str,
        executable: PathBuf,
        directory: PathBuf,
        context: PathBuf,
        output: PathBuf,
        temporary: PathBuf,
    ) -> Self {
        Self {
            profile_name: profile_name.to_owned(),
            executable,
            args: Vec::new(),
            read_only: vec![directory.clone()],
            data_read_only: vec![context],
            shared_data_read_only: Vec::new(),
            read_inputs: Vec::new(),
            writable: vec![output, temporary.clone()],
            working_directory: directory,
            temp_directory: temporary,
            network: NetworkAccess::None,
            clipboard: false,
            child_processes: GAME_PROCESSES,
            stdin: None,
            stdout: None,
            stderr: None,
        }
    }

    /// A game with exactly the manifest flags `permissions` (protocol §7.1):
    /// it runs in `code`, reads `data` and writes `writable`, where
    /// `temporary` lies.
    pub fn game(
        profile_name: &str,
        executable: PathBuf,
        code: PathBuf,
        data: Vec<PathBuf>,
        writable: Vec<PathBuf>,
        temporary: PathBuf,
        permissions: Permissions,
    ) -> Self {
        Self {
            profile_name: profile_name.to_owned(),
            executable,
            args: Vec::new(),
            read_only: vec![code.clone()],
            data_read_only: data,
            shared_data_read_only: Vec::new(),
            read_inputs: Vec::new(),
            writable,
            working_directory: code,
            temp_directory: temporary,
            network: NetworkAccess::Game {
                internet: permissions.internet,
                lan: permissions.lan,
            },
            clipboard: permissions.clipboard,
            child_processes: GAME_PROCESSES,
            stdin: None,
            stdout: None,
            stderr: None,
        }
    }
}

pub struct SandboxProcess {
    process: OwnedHandle,
    job: OwnedHandle,
    _grants: Vec<acl::Lease>,
    _profile: ActiveProfile,
}

impl SandboxProcess {
    /// The exit status of the first process once every process of the Job
    /// has ended: a game runs while any process it started lives.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        unsafe {
            match WaitForSingleObject(self.handle(), 0) {
                WAIT_TIMEOUT => Ok(None),
                WAIT_OBJECT_0 if active_processes(self.job())? > 0 => Ok(None),
                WAIT_OBJECT_0 => self.exit_status().map(Some),
                _ => Err(io::Error::last_os_error()),
            }
        }
    }

    /// [`Self::try_wait`] that blocks until the Job is empty.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        unsafe {
            if WaitForSingleObject(self.handle(), INFINITE) != WAIT_OBJECT_0 {
                return Err(io::Error::last_os_error());
            }
            wait_empty(self.job())?;
            self.exit_status()
        }
    }

    /// The processes of the Job, for the pause under a native window: a
    /// handle that can query the Job and change its limits (the pause holds
    /// it at one process), valid after this value is gone.
    pub fn processes(&self) -> io::Result<JobProcesses> {
        unsafe {
            let mut handle = null_mut();
            check(DuplicateHandle(
                GetCurrentProcess(),
                self.job(),
                GetCurrentProcess(),
                &mut handle,
                JOB_OBJECT_QUERY | JOB_OBJECT_SET_ATTRIBUTES,
                0,
                0,
            ))?;
            Ok(JobProcesses(OwnedHandle::from_raw_handle(handle as _)))
        }
    }

    /// Ends every process of the Job.
    pub fn kill(&mut self) -> io::Result<()> {
        unsafe { check(TerminateJobObject(self.job(), 1)) }
    }

    /// CPU time (user and kernel) of every process of the Job so far.
    pub fn cpu_time(&self) -> io::Result<std::time::Duration> {
        unsafe {
            let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = zeroed();
            check(QueryInformationJobObject(
                self.job.as_raw_handle() as _,
                JobObjectBasicAccountingInformation,
                (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                size_of_val(&info) as u32,
                null_mut(),
            ))?;
            // 100-nanosecond units.
            let ticks = info.TotalUserTime.max(0) as u64 + info.TotalKernelTime.max(0) as u64;
            Ok(std::time::Duration::from_nanos(ticks.saturating_mul(100)))
        }
    }

    /// The Job's `JOB_OBJECT_UILIMIT_*` flags, as Windows reports them.
    pub fn ui_restrictions(&self) -> io::Result<u32> {
        unsafe {
            let mut ui: JOBOBJECT_BASIC_UI_RESTRICTIONS = zeroed();
            check(QueryInformationJobObject(
                self.job.as_raw_handle() as _,
                JobObjectBasicUIRestrictions,
                (&mut ui as *mut JOBOBJECT_BASIC_UI_RESTRICTIONS).cast(),
                size_of_val(&ui) as u32,
                null_mut(),
            ))?;
            Ok(ui.UIRestrictionsClass)
        }
    }

    /// Whether the process token forbids creating child processes.
    pub fn child_processes_restricted(&self) -> io::Result<bool> {
        unsafe { child_policy_flags(self.handle()).map(|f| f & NO_CHILD_PROCESS_CREATION != 0) }
    }

    fn handle(&self) -> HANDLE {
        self.process.as_raw_handle() as _
    }

    fn job(&self) -> HANDLE {
        self.job.as_raw_handle() as _
    }

    unsafe fn exit_status(&self) -> io::Result<ExitStatus> {
        let mut code = 0;
        check(GetExitCodeProcess(self.handle(), &mut code))?;
        Ok(ExitStatus::from_raw(code))
    }
}

impl AsRawHandle for SandboxProcess {
    fn as_raw_handle(&self) -> RawHandle {
        self.process.as_raw_handle()
    }
}

impl Drop for SandboxProcess {
    fn drop(&mut self) {
        unsafe {
            // On an error before job assignment, terminate the initial suspended
            // process directly too. No child can run before assignment succeeds.
            TerminateJobObject(self.job(), 1);
            if WaitForSingleObject(self.handle(), 0) == WAIT_TIMEOUT {
                TerminateProcess(self.handle(), 1);
            }
            WaitForSingleObject(self.handle(), INFINITE);
        }
    }
}

/// The processes of one sandbox's Job, seen from outside it
/// ([`SandboxProcess::processes`]).
pub struct JobProcesses(OwnedHandle);

impl JobProcesses {
    /// A Job handle with `JOB_OBJECT_QUERY` and `JOB_OBJECT_SET_ATTRIBUTES`
    /// (tests make their own Job of ordinary processes).
    pub fn from_job(job: OwnedHandle) -> Self {
        Self(job)
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(Self)
    }

    /// How many processes of the Job are running now.
    pub fn active(&self) -> io::Result<u32> {
        unsafe { active_processes(self.job()) }
    }

    /// Lowers the Job's `ActiveProcessLimit` to one until the result is
    /// dropped: no process joins the Job meanwhile, the running ones go on.
    /// Every other limit of the Job stays as it was.
    pub fn hold(&self) -> io::Result<HeldJob> {
        unsafe {
            // The handle that gives the limits back exists before they change.
            let job = self.0.try_clone()?;
            let saved = extended_limits(self.job())?;
            let mut held = saved;
            held.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            held.BasicLimitInformation.ActiveProcessLimit = 1;
            set_extended_limits(self.job(), &held)?;
            Ok(HeldJob { job, saved })
        }
    }

    /// The running processes of the Job, each opened with `access` (and
    /// `SYNCHRONIZE`, to wait for its end) and checked to be in the Job: an
    /// id freed meanwhile and given to another process is left out, as is a
    /// process that has already ended. A process of the Job that refuses
    /// the access is an error: it could not be paused.
    pub fn open(&self, access: u32) -> io::Result<Vec<(u32, OwnedHandle)>> {
        let job = self.job();
        let mut opened = Vec::new();
        for pid in unsafe { process_ids(job)? } {
            unsafe {
                let access = access | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
                let raw = OpenProcess(access, 0, pid);
                if raw.is_null() {
                    let error = io::Error::last_os_error();
                    // The id names no process any more.
                    if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
                        continue;
                    }
                    return Err(io::Error::new(
                        error.kind(),
                        format!("process {pid} of the Job: {error}"),
                    ));
                }
                let process = OwnedHandle::from_raw_handle(raw as _);
                let mut inside = 0;
                check(IsProcessInJob(raw, job, &mut inside))?;
                if inside != 0 {
                    opened.push((pid, process));
                }
            }
        }
        Ok(opened)
    }

    fn job(&self) -> HANDLE {
        self.0.as_raw_handle() as _
    }
}

/// A Job held at one process ([`JobProcesses::hold`]); dropping it gives the
/// Job back its own limits.
pub struct HeldJob {
    job: OwnedHandle,
    saved: JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
}

impl Drop for HeldJob {
    fn drop(&mut self) {
        unsafe {
            let _ = set_extended_limits(self.job.as_raw_handle() as _, &self.saved);
        }
    }
}

unsafe fn extended_limits(job: HANDLE) -> io::Result<JOBOBJECT_EXTENDED_LIMIT_INFORMATION> {
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
    check(QueryInformationJobObject(
        job,
        JobObjectExtendedLimitInformation,
        (&mut limits as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
        size_of_val(&limits) as u32,
        null_mut(),
    ))?;
    Ok(limits)
}

unsafe fn set_extended_limits(
    job: HANDLE,
    limits: &JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
) -> io::Result<()> {
    check(SetInformationJobObject(
        job,
        JobObjectExtendedLimitInformation,
        (limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
        size_of_val(limits) as u32,
    ))
}

unsafe fn active_processes(job: HANDLE) -> io::Result<u32> {
    let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = zeroed();
    check(QueryInformationJobObject(
        job,
        JobObjectBasicAccountingInformation,
        (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
        size_of_val(&info) as u32,
        null_mut(),
    ))?;
    Ok(info.ActiveProcesses)
}

/// Waits until no process of `job` runs. A Job has no signal for that, and
/// its last processes end within moments of the first one. A process the
/// Job has terminated stops counting at once.
unsafe fn wait_empty(job: HANDLE) -> io::Result<()> {
    while active_processes(job)? > 0 {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Ok(())
}

/// The ids of the processes in `job` (`JOBOBJECT_BASIC_PROCESS_ID_LIST`,
/// room for twice [`GAME_PROCESSES`]).
unsafe fn process_ids(job: HANDLE) -> io::Result<Vec<u32>> {
    #[repr(C)]
    struct List {
        assigned: u32,
        listed: u32,
        ids: [usize; 2 * GAME_PROCESSES as usize],
    }
    let mut list: List = zeroed();
    check(QueryInformationJobObject(
        job,
        JobObjectBasicProcessIdList,
        (&mut list as *mut List).cast(),
        size_of_val(&list) as u32,
        null_mut(),
    ))?;
    let listed = (list.listed as usize).min(list.ids.len());
    Ok(list.ids[..listed].iter().map(|&id| id as u32).collect())
}

/// A duplex channel to one sandboxed child: two anonymous pipes. The parent
/// keeps `read`/`write`; `child` = `[child read, child write]` go to the child
/// of [`spawn_with_channels`], which sees these handle values unchanged, so
/// the caller may name them in the child's context. They are inheritable only
/// inside that call. Drop `child` right after the spawn: then the parent reads
/// EOF when the child exits.
pub struct Channel {
    pub read: File,
    pub write: File,
    pub child: [OwnedHandle; 2],
}

/// DODGED API frames are at most 64 KiB; one fits the pipe buffer.
const CHANNEL_BUFFER: u32 = 64 * 1024 + 4;

pub fn channel() -> io::Result<Channel> {
    fn pipe() -> io::Result<(File, File)> {
        let (mut read, mut write) = (null_mut(), null_mut());
        unsafe {
            check(windows_sys::Win32::System::Pipes::CreatePipe(
                &mut read,
                &mut write,
                null(),
                CHANNEL_BUFFER,
            ))?;
            Ok((File::from_raw_handle(read), File::from_raw_handle(write)))
        }
    }
    let (parent_read, child_write) = pipe()?;
    let (child_read, parent_write) = pipe()?;
    Ok(Channel {
        read: parent_read,
        write: parent_write,
        child: [child_read.into(), child_write.into()],
    })
}

/// The channels' child ends, inheritable while this lives: one
/// `CreateProcessW` under [`crate::spawn_lock`].
struct Inheritable<'a>(&'a [Channel]);
impl<'a> Inheritable<'a> {
    fn new(channels: &'a [Channel]) -> io::Result<Self> {
        let marked = Self(channels);
        marked.set(HANDLE_FLAG_INHERIT)?;
        Ok(marked)
    }
    fn set(&self, flag: u32) -> io::Result<()> {
        for handle in self.0.iter().flat_map(|c| &c.child) {
            unsafe {
                check(SetHandleInformation(
                    handle.as_raw_handle() as _,
                    HANDLE_FLAG_INHERIT,
                    flag,
                ))?;
            }
        }
        Ok(())
    }
}
impl Drop for Inheritable<'_> {
    fn drop(&mut self) {
        let _ = self.set(0);
    }
}

pub fn spawn(spec: SandboxSpec) -> io::Result<SandboxProcess> {
    spawn_with_channels(spec, &[])
}

/// Applies inheritable read/execute or data-read ACEs for `profile_name` to an
/// empty staging directory before files are materialized into it, so NTFS
/// propagates the ACEs at file creation time instead of walking a 65k-file tree
/// on first launch.
pub fn pregrant_directory(profile_name: &str, path: &Path, code: bool) -> io::Result<()> {
    validate_profile_name(profile_name)?;
    let sid = AppSid::create(profile_name)
        .map_err(|e| io::Error::new(e.kind(), format!("AppContainer profile: {e}")))?;
    let access = if code {
        acl::Access::Code
    } else {
        acl::Access::Data
    };
    let _lease = acl::Lease::grant(path, sid.0, access, None)?;
    Ok(())
}

/// Removes the entries of `profile_name` from the directory `path` and, by
/// inheritance, from everything in it: a preparer that has finished loses the
/// right to write its output.
pub fn revoke_directory(profile_name: &str, path: &Path) -> io::Result<()> {
    validate_profile_name(profile_name)?;
    acl::revoke(path, AppSid::derive(profile_name)?.0)
}

/// Deletes the AppContainer profile of a removed game: its folder
/// `%LOCALAPPDATA%\Packages\<profile_name>` (the TEMP Windows gives the
/// process, with everything it wrote there) and its registry entries. A
/// profile that was never created is not an error; a running one is.
pub fn delete_profile(profile_name: &str) -> io::Result<()> {
    validate_profile_name(profile_name)?;
    let _stopped = ActiveProfile::acquire(profile_name)?;
    let name = wide(OsStr::new(profile_name))?;
    let _registry = profile_registry();
    let code = unsafe { Isolation::DeleteAppContainerProfile(name.as_ptr()) };
    if code < 0 {
        return Err(io::Error::from_raw_os_error(code));
    }
    Ok(())
}

/// Validated AppContainer profile, SID, and NTFS ACL leases ready to spawn a
/// process. Preparing this before taking the launcher's native-window gate
/// keeps filesystem/ACL work from blocking UI dialogs and lets cancellation
/// stop before `CreateProcessW`.
pub struct PreparedSandbox {
    spec: SandboxSpec,
    active_profile: ActiveProfile,
    sid: AppSid,
    grants: Vec<acl::Lease>,
}

/// Validates `spec`, creates or resolves the AppContainer profile, and applies
/// all required NTFS ACL leases (honouring `cancel` during any tree check).
pub fn prepare(
    spec: SandboxSpec,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> io::Result<PreparedSandbox> {
    validate_spec(&spec)?;
    let active_profile = ActiveProfile::acquire(&spec.profile_name)?;
    let sid = AppSid::create(&spec.profile_name)
        .map_err(|e| io::Error::new(e.kind(), format!("AppContainer profile: {e}")))?;
    let mut grants = Vec::new();
    for (paths, access, what) in [
        (&spec.read_only, acl::Access::Code, "read-only"),
        (&spec.data_read_only, acl::Access::Data, "data-only"),
        (
            &spec.shared_data_read_only,
            acl::Access::SharedData,
            "shared data",
        ),
        (&spec.writable, acl::Access::Writable, "writable"),
    ] {
        for path in paths {
            grants.push(acl::Lease::grant(path, sid.0, access, cancel).map_err(|e| {
                // A link or cancellation keeps its type for the caller.
                if linked_entry(&e).is_some() || e.kind() == io::ErrorKind::Interrupted {
                    return e;
                }
                io::Error::new(e.kind(), format!("{what} sandbox grant: {e}"))
            })?);
        }
    }
    Ok(PreparedSandbox {
        spec,
        active_profile,
        sid,
        grants,
    })
}

impl PreparedSandbox {
    /// Spawns the prepared sandbox process with `channels` in the explicit
    /// handle list.
    pub fn spawn_with_channels(self, channels: &[Channel]) -> io::Result<SandboxProcess> {
        if channels.len() > 4 {
            return Err(invalid("too many sandbox channels"));
        }
        let Self {
            spec,
            active_profile,
            sid,
            grants,
        } = self;
        spawn_prepared(spec, active_profile, sid, grants, channels)
    }
}

/// [`spawn`] plus the child ends of [`channel`]s in the explicit handle list.
pub fn spawn_with_channels(spec: SandboxSpec, channels: &[Channel]) -> io::Result<SandboxProcess> {
    if channels.len() > 4 {
        return Err(invalid("too many sandbox channels"));
    }
    prepare(spec, None)?.spawn_with_channels(channels)
}

fn spawn_prepared(
    spec: SandboxSpec,
    active_profile: ActiveProfile,
    sid: AppSid,
    grants: Vec<acl::Lease>,
    channels: &[Channel],
) -> io::Result<SandboxProcess> {

    let capabilities = capability_sids(spec.network)
        .into_iter()
        .map(LocalSid::parse)
        .collect::<io::Result<Vec<_>>>()?;
    let mut caps: Vec<SID_AND_ATTRIBUTES> = capabilities
        .iter()
        .map(|cap| SID_AND_ATTRIBUTES {
            Sid: cap.0,
            Attributes: 4, /* SE_GROUP_ENABLED */
        })
        .collect();
    let security = SECURITY_CAPABILITIES {
        AppContainerSid: sid.0,
        Capabilities: if caps.is_empty() {
            null_mut()
        } else {
            caps.as_mut_ptr()
        },
        CapabilityCount: caps.len() as u32,
        Reserved: 0,
    };

    // Inheritable handles exist from here to the end of this call only, and
    // no other process of the launcher is created meanwhile.
    let _spawning = crate::spawn_lock();
    let _channel_ends = Inheritable::new(channels)?;
    let input = inherit_handle(&match spec.stdin {
        Some(file) => file,
        None => OpenOptions::new().read(true).open("NUL")?,
    })?;
    let output = inherit_handle(&match spec.stdout {
        Some(file) => file,
        None => OpenOptions::new().write(true).open("NUL")?,
    })?;
    let error = inherit_handle(&match spec.stderr {
        Some(file) => file,
        None => OpenOptions::new().write(true).open("NUL")?,
    })?;
    let read_inputs = spec
        .read_inputs
        .iter()
        .map(inherit_read_input)
        .collect::<io::Result<Vec<_>>>()?;
    let mut handles = vec![
        input.as_raw_handle() as HANDLE,
        output.as_raw_handle() as HANDLE,
        error.as_raw_handle() as HANDLE,
    ];
    handles.extend(
        read_inputs
            .iter()
            .map(|file| file.as_raw_handle() as HANDLE),
    );
    handles.extend(
        channels
            .iter()
            .flat_map(|c| &c.child)
            .map(|h| h.as_raw_handle() as HANDLE),
    );

    // The network role gets no children at all (`child_processes == 0`): the
    // token flag below and the Job's limit of one. A game and a preparer get
    // the Job's limit alone; whatever they start stays in the Job.
    let child_policy = if spec.child_processes == 0 {
        CHILD_PROCESS_RESTRICTED
    } else {
        0
    };
    // Keep remote DLL loads blocked everywhere. For the network role
    // (`child_processes == 0`) also block Low-IL image loads; for game and
    // preparer AppContainers (`child_processes > 0`) allow DLLs generated into
    // their own isolated `AC\` folder while `saves/` and `data_read_only/`
    // remain non-executable via NTFS ACLs.
    const NETWORK_IMAGE_LOAD_MITIGATION: u64 = (0x0001u64 << 52) // IMAGE_LOAD_NO_REMOTE_ALWAYS_ON
        | (0x0001u64 << 56); // IMAGE_LOAD_NO_LOW_LABEL_ALWAYS_ON
    const GAME_IMAGE_LOAD_MITIGATION: u64 = (0x0001u64 << 52) // IMAGE_LOAD_NO_REMOTE_ALWAYS_ON
        | (0x0002u64 << 60); // IMAGE_LOAD_PREFER_SYSTEM32_ALWAYS_OFF
    let mitigation_policy = if spec.child_processes == 0 {
        NETWORK_IMAGE_LOAD_MITIGATION
    } else {
        GAME_IMAGE_LOAD_MITIGATION
    };
    let process_limit = spec.child_processes.max(1);
    let attributes = Attributes::new(&security, &handles, &child_policy, Some(&mitigation_policy))?;
    let exe = wide(spec.executable.as_os_str())?;
    let cwd = wide(spec.working_directory.as_os_str())?;
    let mut command = command_line(spec.executable.as_os_str(), &spec.args)?;
    let environment = environment(&spec.temp_directory, &read_inputs)?;
    let job = make_job(spec.clipboard, process_limit)?;
    unsafe {
        let mut startup: STARTUPINFOEXW = zeroed();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = handles[0];
        startup.StartupInfo.hStdOutput = handles[1];
        startup.StartupInfo.hStdError = handles[2];
        startup.lpAttributeList = attributes.pointer;
        let mut info: PROCESS_INFORMATION = zeroed();
        check(CreateProcessW(
            exe.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            1,
            // DETACHED_PROCESS: a console program gets no console, so Windows
            // does not create conhost.exe for it, which the network role's
            // child-process policy would refuse. Standard handles are passed
            // explicitly.
            CREATE_SUSPENDED
                | DETACHED_PROCESS
                | CREATE_UNICODE_ENVIRONMENT
                | EXTENDED_STARTUPINFO_PRESENT,
            environment.as_ptr().cast(),
            cwd.as_ptr(),
            &startup.StartupInfo,
            &mut info,
        ))
        .map_err(create_process_error)?;
        let thread = OwnedHandle::from_raw_handle(info.hThread as _);
        let process = SandboxProcess {
            process: OwnedHandle::from_raw_handle(info.hProcess as _),
            job,
            _grants: grants,
            _profile: active_profile,
        };
        check(AssignProcessToJobObject(
            process.job.as_raw_handle() as _,
            process.handle(),
        ))
        .map_err(|e| io::Error::new(e.kind(), format!("AssignProcessToJobObject: {e}")))?;
        verify_token(process.handle(), sid.0, &caps)
            .map_err(|e| io::Error::new(e.kind(), format!("verify child token: {e}")))?;
        if spec.child_processes == 0
            && child_policy_flags(process.handle()).map_err(|e| {
                io::Error::new(e.kind(), format!("verify child-process policy: {e}"))
            })? & NO_CHILD_PROCESS_CREATION
                == 0
        {
            return Err(invalid("child-process creation is not restricted"));
        }
        if ResumeThread(thread.as_raw_handle() as _) == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        Ok(process)
    }
}

fn wide(value: &OsStr) -> io::Result<Vec<u16>> {
    let mut value: Vec<u16> = value.encode_wide().collect();
    if value.contains(&0) {
        return Err(invalid("NUL in Windows argument"));
    }
    value.push(0);
    Ok(value)
}
fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
/// Windows itself refused to start the file: an application-control policy
/// (Smart App Control and App Control for Business, AppLocker, Software
/// Restriction Policies). Carries the Win32 code of `CreateProcessW`.
#[derive(Debug)]
pub struct PolicyRefusal(pub u32);
impl std::fmt::Display for PolicyRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a Windows policy refused to start the file ({})", self.0)
    }
}
impl std::error::Error for PolicyRefusal {}

/// The Win32 code of a refused launch, when a Windows policy was the reason.
pub fn policy_refusal(error: &io::Error) -> Option<u32> {
    Some(error.get_ref()?.downcast_ref::<PolicyRefusal>()?.0)
}

/// The codes of such a refusal. Names and numbers are those of `winerror.h`
/// (here through `windows-sys`); Microsoft lists them in "System Error
/// Codes" (learn.microsoft.com/windows/win32/debug/system-error-codes, pages
/// 500-999, 1000-1299 and 4000-5999). The system message of each says who
/// refused:
/// - 786 and 1260 — Software Restriction Policies and AppLocker ("restricted
///   by your Administrator by policy rule", "blocked by group policy");
/// - 4551 — "An Application Control policy has blocked this file": App
///   Control for Business (WDAC) and Smart App Control, which is built on it;
/// - 4556–4559 and 4580–4582 — the same refusal with the answer of the
///   reputation service Smart App Control asks about an unsigned file.
///
/// Not here: 225 and 226 (`ERROR_VIRUS_INFECTED`, `ERROR_VIRUS_DELETED`) are
/// the antivirus, not a policy, and Windows' own message already says so.
const POLICY_REFUSALS: [u32; 10] = [
    ERROR_ACCESS_DISABLED_NO_SAFER_UI_BY_POLICY,
    ERROR_ACCESS_DISABLED_BY_POLICY,
    ERROR_SYSTEM_INTEGRITY_POLICY_VIOLATION,
    ERROR_SYSTEM_INTEGRITY_REPUTATION_MALICIOUS,
    ERROR_SYSTEM_INTEGRITY_REPUTATION_PUA,
    ERROR_SYSTEM_INTEGRITY_REPUTATION_DANGEROUS_EXT,
    ERROR_SYSTEM_INTEGRITY_REPUTATION_OFFLINE,
    ERROR_SYSTEM_INTEGRITY_REPUTATION_UNFRIENDLY_FILE,
    ERROR_SYSTEM_INTEGRITY_REPUTATION_UNATTAINABLE,
    ERROR_SYSTEM_INTEGRITY_REPUTATION_EXPLICIT_DENY_FILE,
];

/// The error of a failed `CreateProcessW`: a [`PolicyRefusal`] for the codes
/// above, else the system error with the name of the call.
fn create_process_error(error: io::Error) -> io::Error {
    let code = error.raw_os_error().map(|code| code as u32);
    match code.filter(|code| POLICY_REFUSALS.contains(code)) {
        Some(code) => io::Error::new(io::ErrorKind::PermissionDenied, PolicyRefusal(code)),
        None => io::Error::new(
            error.kind(),
            format!("CreateProcessW(AppContainer): {error}"),
        ),
    }
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests;
