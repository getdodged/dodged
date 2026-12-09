//! Identity of a sandboxed process: the AppContainer SID of its profile, the
//! capability SIDs, the check of the created token and its child-process
//! policy, and the rule of one live process per profile.

use std::{
    collections::HashSet,
    ffi::OsStr,
    io,
    mem::{size_of, zeroed},
    os::windows::io::{FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    sync::{Mutex, OnceLock},
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::ConvertStringSidToSidW, Isolation::*, *},
    System::Threading::*,
};

use super::{check, invalid, wide};

pub(super) unsafe fn verify_token(
    process: HANDLE,
    sid: PSID,
    caps: &[SID_AND_ATTRIBUTES],
) -> io::Result<()> {
    let mut raw = null_mut();
    check(OpenProcessToken(process, TOKEN_QUERY, &mut raw))?;
    let token = OwnedHandle::from_raw_handle(raw as _);
    let mut value = 0u32;
    let mut written = 0;
    check(GetTokenInformation(
        raw,
        TokenIsAppContainer,
        (&mut value as *mut u32).cast(),
        4,
        &mut written,
    ))?;
    if value != 1 {
        return Err(invalid("child token is not an AppContainer"));
    }
    let mut info: TOKEN_APPCONTAINER_INFORMATION = zeroed();
    // TokenAppContainerSid contains an inline SID after the pointer structure.
    let mut buffer = vec![0usize; 32];
    check(GetTokenInformation(
        raw,
        TokenAppContainerSid,
        buffer.as_mut_ptr().cast(),
        (buffer.len() * size_of::<usize>()) as u32,
        &mut written,
    ))?;
    info.TokenAppContainer =
        (*(buffer.as_ptr() as *const TOKEN_APPCONTAINER_INFORMATION)).TokenAppContainer;
    if EqualSid(info.TokenAppContainer, sid) == 0 {
        return Err(invalid("child AppContainer SID mismatch"));
    }
    let mut needed = 0;
    GetTokenInformation(raw, TokenCapabilities, null_mut(), 0, &mut needed);
    if needed == 0 || needed > 64 * 1024 {
        return Err(invalid("invalid child capability data"));
    }
    let mut groups = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
    check(GetTokenInformation(
        raw,
        TokenCapabilities,
        groups.as_mut_ptr().cast(),
        needed,
        &mut written,
    ))?;
    let groups = &*(groups.as_ptr() as *const TOKEN_GROUPS);
    if groups.GroupCount as usize != caps.len() {
        return Err(invalid("unexpected child capabilities"));
    }
    let actual = std::slice::from_raw_parts(groups.Groups.as_ptr(), groups.GroupCount as usize);
    if !caps
        .iter()
        .all(|expected| actual.iter().any(|a| EqualSid(a.Sid, expected.Sid) != 0))
    {
        return Err(invalid("child capabilities differ from launch policy"));
    }
    drop(token);
    Ok(())
}

/// `PROCESS_MITIGATION_CHILD_PROCESS_POLICY` flags of `process`.
pub(super) unsafe fn child_policy_flags(process: HANDLE) -> io::Result<u32> {
    let mut flags = 0u32;
    check(GetProcessMitigationPolicy(
        process,
        ProcessChildProcessPolicy,
        (&mut flags as *mut u32).cast(),
        size_of::<u32>(),
    ))?;
    Ok(flags)
}

pub(super) struct AppSid(pub(super) PSID);
/// One creation or deletion of a profile at a time in this process: Windows
/// does neither atomically, and a creation that meets the deletion of the
/// same name half-way fails with `E_UNEXPECTED`.
pub(super) fn profile_registry() -> std::sync::MutexGuard<'static, ()> {
    static REGISTRY: Mutex<()> = Mutex::new(());
    REGISTRY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl AppSid {
    /// The SID of `name`, its profile created when it is not there.
    pub(super) fn create(name: &str) -> io::Result<Self> {
        let name = wide(OsStr::new(name))?;
        let _registry = profile_registry();
        unsafe {
            let mut sid = null_mut();
            let code = CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                null(),
                0,
                &mut sid,
            );
            if code == 0 {
                return Ok(Self(sid));
            }
            if code as u32 != 0x800700b7 {
                return Err(io::Error::from_raw_os_error(code));
            }
        }
        Self::derive_wide(&name)
    }
    /// The SID of `name` without creating its profile.
    pub(super) fn derive(name: &str) -> io::Result<Self> {
        Self::derive_wide(&wide(OsStr::new(name))?)
    }
    fn derive_wide(name: &[u16]) -> io::Result<Self> {
        unsafe {
            let mut sid = null_mut();
            let code = DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid);
            if code < 0 {
                return Err(io::Error::from_raw_os_error(code));
            }
            Ok(Self(sid))
        }
    }
}
impl Drop for AppSid {
    fn drop(&mut self) {
        unsafe {
            FreeSid(self.0);
        }
    }
}
pub(super) struct LocalSid(pub(super) PSID);
impl LocalSid {
    pub(super) fn parse(value: &str) -> io::Result<Self> {
        let value = wide(OsStr::new(value))?;
        unsafe {
            let mut sid = null_mut();
            check(ConvertStringSidToSidW(value.as_ptr(), &mut sid))?;
            Ok(Self(sid))
        }
    }
}
impl Drop for LocalSid {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}

// A single local game/profile cannot race changes to its writable tree with a
// second launch. Other game profiles may safely share immutable runtime files.
pub(super) struct ActiveProfile(String);
fn active_profiles() -> &'static Mutex<HashSet<String>> {
    static ACTIVE: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(HashSet::new()))
}
impl ActiveProfile {
    pub(super) fn acquire(name: &str) -> io::Result<Self> {
        let mut active = active_profiles()
            .lock()
            .map_err(|_| invalid("sandbox profile lock poisoned"))?;
        if !active.insert(name.to_ascii_lowercase()) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "sandbox profile is already running",
            ));
        }
        Ok(Self(name.to_ascii_lowercase()))
    }
}
impl Drop for ActiveProfile {
    fn drop(&mut self) {
        if let Ok(mut active) = active_profiles().lock() {
            active.remove(&self.0);
        }
    }
}
