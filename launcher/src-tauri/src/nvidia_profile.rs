//! Automatic NVIDIA Driver Settings (DRS) large shader heap configuration for
//! games that declare `payload.nvidiaShaderHeap` in their manifest.
//!
//! NVIDIA's Windows driver limits per-process shader heaps by default unless
//! bit `0x4000_0000` of setting `0x001A_BC0F` is set in the driver settings
//! database (`nvdrsdb*.bin`), which requires Administrator privileges to write.
//!
//! Because games run inside a Windows AppContainer sandbox (where UAC elevation
//! is forbidden by the OS), DODGED itself performs a read-only check before
//! launching the game and, only when an entry is missing, triggers a single
//! self-elevated UAC helper (`dodged.exe --nvidia-shader-heap=<exe,...>`).
//! Game code is NEVER elevated.

use anyhow::{bail, ensure, Result};
use std::collections::HashSet;
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// NVAPI function IDs for `nvapi_QueryInterface`.
const INITIALIZE: u32 = 0x0150_E828;
const CREATE_SESSION: u32 = 0x0694_D52E;
const DESTROY_SESSION: u32 = 0xDAD9_CFF8;
const LOAD_SETTINGS: u32 = 0x375D_BD6B;
const SAVE_SETTINGS: u32 = 0xFCBC_7E14;
const CREATE_PROFILE: u32 = 0xCC17_6068;
const FIND_PROFILE_BY_NAME: u32 = 0x7E4A_9A0B;
const CREATE_APPLICATION: u32 = 0x4347_A9DE;
const FIND_APPLICATION_BY_NAME: u32 = 0xEEE5_66B2;
const SET_SETTING: u32 = 0x577D_D202;
const GET_SETTING: u32 = 0x73BF_8338;

/// NVIDIA large shader heap setting ID and bit.
const SETTING: u32 = 0x001A_BC0F;
const BIT: u32 = 0x4000_0000;

/// Profile created for executables not already assigned to a user/driver profile.
const PROFILE: &str = "dodged";

/// Relevant `NvAPI_Status` codes.
const SETTING_NOT_FOUND: i32 = -160;
const PROFILE_NOT_FOUND: i32 = -163;
const EXECUTABLE_NOT_FOUND: i32 = -166;

type Query = unsafe extern "C" fn(u32) -> *mut c_void;
type Handle = *mut c_void;
type Text = [u16; 2048];

const fn nv_version<T>() -> u32 {
    std::mem::size_of::<T>() as u32 | (1 << 16)
}

#[repr(C)]
struct Profile {
    version: u32,
    name: Text,
    gpu_support: u32,
    is_predefined: u32,
    applications: u32,
    settings: u32,
}

#[repr(C)]
struct Application {
    version: u32,
    is_predefined: u32,
    name: Text,
    friendly_name: Text,
    launcher: Text,
}

#[repr(C)]
struct Value {
    dword: u32,
    rest: [u8; 4096],
}

#[repr(C)]
struct Setting {
    version: u32,
    name: Text,
    id: u32,
    /// `NVDRS_SETTING_TYPE`: 0 is DWORD.
    kind: u32,
    location: u32,
    is_current_predefined: u32,
    is_predefined_valid: u32,
    predefined: Value,
    current: Value,
}

const _: () = assert!(
    std::mem::size_of::<Profile>() == 4116
        && std::mem::size_of::<Application>() == 12296
        && std::mem::size_of::<Setting>() == 12320
);

struct Api {
    create_session: unsafe extern "C" fn(*mut Handle) -> i32,
    destroy_session: unsafe extern "C" fn(Handle) -> i32,
    load_settings: unsafe extern "C" fn(Handle) -> i32,
    save_settings: unsafe extern "C" fn(Handle) -> i32,
    create_profile: unsafe extern "C" fn(Handle, *mut Profile, *mut Handle) -> i32,
    find_profile_by_name: unsafe extern "C" fn(Handle, *mut u16, *mut Handle) -> i32,
    create_application: unsafe extern "C" fn(Handle, Handle, *mut Application) -> i32,
    find_application_by_name:
        unsafe extern "C" fn(Handle, *mut u16, *mut Handle, *mut Application) -> i32,
    set_setting: unsafe extern "C" fn(Handle, Handle, *mut Setting) -> i32,
    get_setting: unsafe extern "C" fn(Handle, Handle, u32, *mut Setting) -> i32,
}

struct Session<'a> {
    api: &'a Api,
    handle: Handle,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        // SAFETY: `self.handle` was returned by `NvAPI_DRS_CreateSession`.
        unsafe {
            (self.api.destroy_session)(self.handle);
        }
    }
}

fn nv_text(text: &str) -> Result<Box<Text>> {
    let units: Vec<u16> = text.encode_utf16().collect();
    ensure!(units.len() < 2048, "NVAPI string is too long");
    let mut out = Box::new([0u16; 2048]);
    out[..units.len()].copy_from_slice(&units);
    Ok(out)
}

fn zeroed<T>() -> Box<T> {
    // SAFETY: called only for plain-integer NVAPI C structs above.
    Box::new(unsafe { std::mem::zeroed() })
}

fn check(status: i32, call: &str) -> Result<()> {
    if status == 0 {
        Ok(())
    } else {
        bail!("{call}: status {status}")
    }
}

/// Loads `nvapi64.dll` exclusively from System32 and initializes NVAPI once.
/// Returns `Ok(None)` when the machine has no NVIDIA driver installed.
fn query_interface() -> Result<Option<Query>> {
    static QUERY: OnceLock<std::result::Result<Option<Query>, String>> = OnceLock::new();
    match QUERY.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::{
            GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
        };
        let dll: Vec<u16> = "nvapi64.dll\0".encode_utf16().collect();
        // SAFETY: NUL-terminated UTF-16 DLL name; System32-only search.
        let module = unsafe { LoadLibraryExW(dll.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if module.is_null() {
            return Ok(None);
        }
        // SAFETY: valid module handle and NUL-terminated ASCII export name.
        let Some(export) = (unsafe { GetProcAddress(module, c"nvapi_QueryInterface".as_ptr().cast()) }) else {
            return Err("nvapi64.dll has no nvapi_QueryInterface".to_owned());
        };
        // SAFETY: `nvapi_QueryInterface` has signature `extern "C" fn(u32) -> *mut c_void`.
        let query: Query = unsafe { std::mem::transmute(export) };
        // SAFETY: querying `NvAPI_Initialize`.
        let init = unsafe { query(INITIALIZE) };
        if init.is_null() {
            return Err("NVAPI has no NvAPI_Initialize".to_owned());
        }
        // SAFETY: `NvAPI_Initialize` takes no arguments and returns `NvAPI_Status`.
        let status = unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> i32>(init)() };
        if status != 0 {
            // Non-NVIDIA card or disabled GPU where nvapi64.dll still lingers.
            return Ok(None);
        }
        Ok(Some(query))
    }) {
        Ok(q) => Ok(*q),
        Err(msg) => bail!("{msg}"),
    }
}

fn load_api() -> Result<Option<Api>> {
    let Some(query) = query_interface()? else {
        return Ok(None);
    };
    let find = |id: u32, name: &str| -> Result<*mut c_void> {
        // SAFETY: `query` is the initialized `nvapi_QueryInterface` export.
        let ptr = unsafe { query(id) };
        ensure!(!ptr.is_null(), "NVAPI has no {name}");
        Ok(ptr)
    };
    // SAFETY: each function pointer matches its official NVAPI DRS signature.
    let api = unsafe {
        Api {
            create_session: std::mem::transmute(find(CREATE_SESSION, "NvAPI_DRS_CreateSession")?),
            destroy_session: std::mem::transmute(find(
                DESTROY_SESSION,
                "NvAPI_DRS_DestroySession",
            )?),
            load_settings: std::mem::transmute(find(LOAD_SETTINGS, "NvAPI_DRS_LoadSettings")?),
            save_settings: std::mem::transmute(find(SAVE_SETTINGS, "NvAPI_DRS_SaveSettings")?),
            create_profile: std::mem::transmute(find(CREATE_PROFILE, "NvAPI_DRS_CreateProfile")?),
            find_profile_by_name: std::mem::transmute(find(
                FIND_PROFILE_BY_NAME,
                "NvAPI_DRS_FindProfileByName",
            )?),
            create_application: std::mem::transmute(find(
                CREATE_APPLICATION,
                "NvAPI_DRS_CreateApplication",
            )?),
            find_application_by_name: std::mem::transmute(find(
                FIND_APPLICATION_BY_NAME,
                "NvAPI_DRS_FindApplicationByName",
            )?),
            set_setting: std::mem::transmute(find(SET_SETTING, "NvAPI_DRS_SetSetting")?),
            get_setting: std::mem::transmute(find(GET_SETTING, "NvAPI_DRS_GetSetting")?),
        }
    };
    Ok(Some(api))
}

fn open_session(api: &Api) -> Result<Session<'_>> {
    let mut handle: Handle = std::ptr::null_mut();
    // SAFETY: out-pointer for DRS session handle.
    check(unsafe { (api.create_session)(&mut handle) }, "NvAPI_DRS_CreateSession")?;
    let session = Session { api, handle };
    // SAFETY: valid session handle.
    check(unsafe { (api.load_settings)(session.handle) }, "NvAPI_DRS_LoadSettings")?;
    Ok(session)
}

/// Extracts deduplicated safe `.exe` basenames from manifest relative paths.
pub fn extract_exe_names(rel_paths: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for path in rel_paths {
        let name = path.rsplit('/').next().unwrap_or(path);
        if dodged_package::is_safe_exe_basename(name) && seen.insert(name.to_ascii_lowercase()) {
            out.push(name.to_owned());
        }
    }
    out
}

/// Read-only DRS check: returns the subset of `names` that do not yet have
/// `SETTING & BIT != 0`. Returns an empty list on non-NVIDIA systems.
fn missing_shader_heap(names: &[String]) -> Result<Vec<String>> {
    let Some(api) = load_api()? else {
        return Ok(Vec::new());
    };
    let session = open_session(&api)?;
    let mut missing = Vec::new();
    for exe in names {
        let mut query_name = nv_text(exe)?;
        let mut profile: Handle = std::ptr::null_mut();
        let mut app = zeroed::<Application>();
        app.version = nv_version::<Application>();
        // SAFETY: valid session, NUL-terminated UTF-16 name, and out-pointers.
        let found = unsafe {
            (api.find_application_by_name)(
                session.handle,
                query_name.as_mut_ptr(),
                &mut profile,
                &mut *app,
            )
        };
        if found == EXECUTABLE_NOT_FOUND {
            missing.push(exe.clone());
            continue;
        }
        check(found, "NvAPI_DRS_FindApplicationByName")?;

        let mut setting = zeroed::<Setting>();
        setting.version = nv_version::<Setting>();
        // SAFETY: valid session, profile handle, and out-pointer.
        let status = unsafe { (api.get_setting)(session.handle, profile, SETTING, &mut *setting) };
        let configured = status == 0 && setting.kind == 0 && (setting.current.dword & BIT) != 0;
        if !configured {
            missing.push(exe.clone());
        }
    }
    Ok(missing)
}

/// One-shot elevated helper (`dodged.exe --nvidia-shader-heap=<exe,...>`):
/// writes the large shader heap bit for each validated `.exe` basename and exits.
pub fn apply_elevated(names: &[String]) -> Result<()> {
    ensure!(
        !names.is_empty() && names.len() <= dodged_package::MAX_NVIDIA_SHADER_HEAP,
        "invalid nvidia shader heap target count"
    );
    for name in names {
        ensure!(
            dodged_package::is_safe_exe_basename(name),
            "invalid executable name: {name:?}"
        );
    }
    let Some(api) = load_api()? else {
        return Ok(());
    };
    let session = open_session(&api)?;
    let mut dirty = false;

    for exe in names {
        let mut exe_text = nv_text(exe)?;
        let mut profile: Handle = std::ptr::null_mut();
        let mut app = zeroed::<Application>();
        app.version = nv_version::<Application>();
        // SAFETY: valid session, NUL-terminated UTF-16 name, and out-pointers.
        let found = unsafe {
            (api.find_application_by_name)(
                session.handle,
                exe_text.as_mut_ptr(),
                &mut profile,
                &mut *app,
            )
        };
        if found == EXECUTABLE_NOT_FOUND {
            let mut ours = nv_text(PROFILE)?;
            // SAFETY: valid session, NUL-terminated UTF-16 profile name, and out-pointer.
            let status = unsafe {
                (api.find_profile_by_name)(session.handle, ours.as_mut_ptr(), &mut profile)
            };
            if status == PROFILE_NOT_FOUND {
                let mut made = zeroed::<Profile>();
                made.version = nv_version::<Profile>();
                made.name = *ours;
                // SAFETY: valid session, initialized `Profile`, and out-pointer.
                check(
                    unsafe { (api.create_profile)(session.handle, &mut *made, &mut profile) },
                    "NvAPI_DRS_CreateProfile",
                )?;
            } else {
                check(status, "NvAPI_DRS_FindProfileByName")?;
            }
            let mut created = zeroed::<Application>();
            created.version = nv_version::<Application>();
            created.name = *exe_text;
            // SAFETY: valid session, profile handle, and initialized `Application`.
            check(
                unsafe { (api.create_application)(session.handle, profile, &mut *created) },
                "NvAPI_DRS_CreateApplication",
            )?;
            dirty = true;
        } else {
            check(found, "NvAPI_DRS_FindApplicationByName")?;
        }

        let mut setting = zeroed::<Setting>();
        setting.version = nv_version::<Setting>();
        // SAFETY: valid session, profile handle, and out-pointer.
        let status = unsafe { (api.get_setting)(session.handle, profile, SETTING, &mut *setting) };
        let before = match status {
            0 if setting.kind == 0 => setting.current.dword,
            0 => bail!("NVIDIA setting {SETTING:#010x} has unexpected type {}", setting.kind),
            SETTING_NOT_FOUND => 0,
            other => bail!("NvAPI_DRS_GetSetting: status {other}"),
        };
        let now = before | BIT;
        if now != before {
            let mut updated = zeroed::<Setting>();
            updated.version = nv_version::<Setting>();
            updated.id = SETTING;
            updated.current.dword = now;
            // SAFETY: valid session, profile handle, and initialized `Setting`.
            check(
                unsafe { (api.set_setting)(session.handle, profile, &mut *updated) },
                "NvAPI_DRS_SetSetting",
            )?;
            dirty = true;
        }
    }

    if dirty {
        // SAFETY: valid session handle.
        check(unsafe { (api.save_settings)(session.handle) }, "NvAPI_DRS_SaveSettings")?;
    }
    Ok(())
}

/// Ensures the NVIDIA large shader heap bit is configured for all executables
/// declared in `payload.nvidiaShaderHeap` before launching the game.
///
/// Fast no-op when `rel_paths` is empty, the machine has no NVIDIA GPU, or
/// every executable already has the bit set. Only triggers a single UAC prompt
/// for `dodged.exe` itself when an entry is missing; declining UAC never blocks
/// game launch.
pub fn ensure(rel_paths: &[String], cancel: &AtomicBool) {
    let names = extract_exe_names(rel_paths);
    if names.is_empty() || cancel.load(Ordering::Acquire) {
        return;
    }
    let missing = match missing_shader_heap(&names) {
        Ok(list) => list,
        Err(error) => {
            eprintln!("nvidia_profile: read-only check skipped: {error:#}");
            return;
        }
    };
    if missing.is_empty() || cancel.load(Ordering::Acquire) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if !elevate_apply(&exe, &missing, cancel) {
        eprintln!(
            "nvidia_profile: elevated configuration was declined or failed for {}",
            missing.join(",")
        );
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn elevate_apply(exe: &Path, names: &[String], cancel: &AtomicBool) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let verb = wide("runas");
    let file = wide_path(exe);
    let params = wide(&format!(
        "{}{}",
        crate::links::NVIDIA_SHADER_HEAP_ARG,
        names.join(",")
    ));
    // SAFETY: `info` points to stack-lived NUL-terminated UTF-16 buffers, and
    // the returned process handle is waited on and closed here.
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = SW_HIDE;
        if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
            return false;
        }
        let deadline = Instant::now() + Duration::from_secs(60);
        let finished = loop {
            if WaitForSingleObject(info.hProcess, 100) == WAIT_OBJECT_0 {
                break true;
            }
            if cancel.load(Ordering::Acquire) || Instant::now() >= deadline {
                break false;
            }
        };
        let mut code = 1u32;
        let ok = finished && GetExitCodeProcess(info.hProcess, &mut code) != 0 && code == 0;
        CloseHandle(info.hProcess);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_deduplicated_safe_exe_names_from_manifest_paths() {
        let paths = vec![
            "bin/runtime/larp.exe".to_owned(),
            "other/LARP.EXE".to_owned(),
            "bad/with space.exe".to_owned(),
            "tool.dll".to_owned(),
            "helper_64.exe".to_owned(),
        ];
        assert_eq!(
            extract_exe_names(&paths),
            vec!["larp.exe".to_owned(), "helper_64.exe".to_owned()]
        );
    }

    #[test]
    fn read_only_check_runs_safely_on_host_driver() {
        // Must succeed on both NVIDIA (reporting configured or missing) and
        // non-NVIDIA hosts (returning empty list) without ever elevating.
        let result = missing_shader_heap(&["larp.exe".to_owned()]);
        assert!(result.is_ok(), "unexpected NVAPI error: {result:?}");
    }
}
