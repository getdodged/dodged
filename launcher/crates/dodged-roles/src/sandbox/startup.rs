//! What `CreateProcessW` is given: the Job Object with its process and UI
//! limits, the attribute list, inheritable handles, the environment block
//! and the command line.

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Seek},
    mem::{size_of, zeroed},
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Security::*,
    Storage::FileSystem::{
        GetFileInformationByHandle, GetFileType, BY_HANDLE_FILE_INFORMATION,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_GENERIC_READ, FILE_TYPE_DISK,
    },
    System::{Com::CoTaskMemFree, JobObjects::*, Threading::*},
    UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath},
};

use super::{check, invalid, ui_restrictions, wide};

/// The Job of a sandboxed process: killed when its handle closes, at most
/// `process_limit` processes (at least 1, given by the caller), the UI limits of
/// `clipboard`. `BREAKAWAY_OK` is never set, so no process leaves the Job.
pub(super) fn make_job(clipboard: bool, process_limit: u32) -> io::Result<OwnedHandle> {
    unsafe {
        let raw = CreateJobObjectW(null(), null());
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(raw as _);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        limits.BasicLimitInformation.ActiveProcessLimit = process_limit;
        check(SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of_val(&limits) as u32,
        ))?;
        let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
            UIRestrictionsClass: ui_restrictions(clipboard),
        };
        check(SetInformationJobObject(
            raw,
            JobObjectBasicUIRestrictions,
            (&ui as *const JOBOBJECT_BASIC_UI_RESTRICTIONS).cast(),
            size_of_val(&ui) as u32,
        ))
        .map_err(|e| io::Error::new(e.kind(), format!("Job UI restrictions: {e}")))?;
        Ok(job)
    }
}

pub(super) fn inherit_handle(file: &File) -> io::Result<OwnedHandle> {
    unsafe {
        let mut handle = null_mut();
        check(DuplicateHandle(
            GetCurrentProcess(),
            file.as_raw_handle() as _,
            GetCurrentProcess(),
            &mut handle,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        ))?;
        Ok(OwnedHandle::from_raw_handle(handle as _))
    }
}

pub(super) fn inherit_read_input(file: &File) -> io::Result<File> {
    unsafe {
        let raw = file.as_raw_handle() as HANDLE;
        let mut info: BY_HANDLE_FILE_INFORMATION = zeroed();
        if GetFileType(raw) != FILE_TYPE_DISK {
            return Err(invalid("sandbox input must be a regular disk file"));
        }
        check(GetFileInformationByHandle(raw, &mut info))?;
        if info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(invalid(
                "sandbox input must not be a directory or reparse point",
            ));
        }
        let mut handle = null_mut();
        check(DuplicateHandle(
            GetCurrentProcess(),
            raw,
            GetCurrentProcess(),
            &mut handle,
            FILE_GENERIC_READ,
            1,
            0,
        ))?;
        let mut input = File::from_raw_handle(handle as _);
        input.rewind()?;
        Ok(input)
    }
}

pub(super) struct Attributes {
    _storage: Vec<usize>,
    pub(super) pointer: LPPROC_THREAD_ATTRIBUTE_LIST,
}
impl Attributes {
    /// The list keeps raw pointers: `security`, `handles`, `child_policy` and
    /// `mitigation_policy` must outlive `CreateProcessW`, which the caller's
    /// borrows guarantee.
    pub(super) fn new(
        security: &SECURITY_CAPABILITIES,
        handles: &[HANDLE],
        child_policy: &u32,
        mitigation_policy: Option<&u64>,
    ) -> io::Result<Self> {
        unsafe {
            let count = if mitigation_policy.is_some() { 4 } else { 3 };
            let mut bytes = 0;
            InitializeProcThreadAttributeList(null_mut(), count, 0, &mut bytes);
            let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            let pointer = storage.as_mut_ptr().cast();
            check(InitializeProcThreadAttributeList(
                pointer, count, 0, &mut bytes,
            ))?;
            let result = Self {
                _storage: storage,
                pointer,
            };
            check(UpdateProcThreadAttribute(
                pointer,
                0,
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                (security as *const SECURITY_CAPABILITIES).cast(),
                size_of_val(security),
                null_mut(),
                null(),
            ))?;
            check(UpdateProcThreadAttribute(
                pointer,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                size_of_val(handles),
                null_mut(),
                null(),
            ))?;
            check(UpdateProcThreadAttribute(
                pointer,
                0,
                PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY as usize,
                (child_policy as *const u32).cast(),
                size_of::<u32>(),
                null_mut(),
                null(),
            ))
            .map_err(|e| io::Error::new(e.kind(), format!("child-process policy: {e}")))?;
            if let Some(policy) = mitigation_policy {
                check(UpdateProcThreadAttribute(
                    pointer,
                    0,
                    PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY as usize,
                    (policy as *const u64).cast(),
                    size_of::<u64>(),
                    null_mut(),
                    null(),
                ))
                .map_err(|e| io::Error::new(e.kind(), format!("mitigation policy: {e}")))?;
            }
            Ok(result)
        }
    }
}
impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.pointer) }
    }
}

pub(super) fn environment(temp: &Path, inputs: &[File]) -> io::Result<Vec<u16>> {
    let mut variables = BTreeMap::new();
    // Windows needs LOCALAPPDATA to locate the AppContainer profile during
    // creation, then redirects it to that profile's isolated storage.
    // ALLUSERSPROFILE lets GPU drivers (notably NVIDIA DRS / nvdrsdb0.bin)
    // read machine-wide application profiles from %ALLUSERSPROFILE%\NVIDIA Corporation\Drs.
    for name in ["SystemRoot", "WINDIR", "SystemDrive", "ALLUSERSPROFILE"] {
        if let Some(value) = std::env::var_os(name) {
            variables.insert(name, value);
        }
    }
    // Resolve the actual Windows profile, not a possibly overridden caller
    // variable (tests intentionally use an isolated LOCALAPPDATA).
    variables.insert("LOCALAPPDATA", local_app_data()?);
    variables.insert("TEMP", temp.as_os_str().to_owned());
    variables.insert("TMP", temp.as_os_str().to_owned());
    // Windows rewrites TEMP/TMP during AppContainer process creation. Keep an
    // explicit launcher-owned path for preparers to bind again on each entry.
    variables.insert("DODGED_TEMP_DIR", temp.as_os_str().to_owned());
    if !inputs.is_empty() {
        variables.insert(
            "DODGED_INPUT_HANDLES",
            OsString::from(
                inputs
                    .iter()
                    .map(|file| (file.as_raw_handle() as usize).to_string())
                    .collect::<Vec<_>>()
                    .join(";"),
            ),
        );
    }
    let mut block = Vec::new();
    for (key, value) in variables {
        let mut entry = OsString::from(key);
        entry.push("=");
        entry.push(value);
        block.extend(wide(&entry)?);
    }
    block.push(0);
    Ok(block)
}

fn local_app_data() -> io::Result<OsString> {
    unsafe {
        let mut value = null_mut();
        let result = SHGetKnownFolderPath(&FOLDERID_LocalAppData, 0, null_mut(), &mut value);
        if result < 0 {
            return Err(io::Error::from_raw_os_error(result));
        }
        struct Folder(*mut u16);
        impl Drop for Folder {
            fn drop(&mut self) {
                unsafe {
                    CoTaskMemFree(self.0.cast());
                }
            }
        }
        let _folder = Folder(value);
        let mut length = 0;
        while length < 32767 && *value.add(length) != 0 {
            length += 1;
        }
        if length == 32767 {
            return Err(invalid("Windows LocalAppData path too long"));
        }
        Ok(OsString::from_wide(std::slice::from_raw_parts(
            value, length,
        )))
    }
}

pub(super) fn command_line(exe: &OsStr, args: &[OsString]) -> io::Result<Vec<u16>> {
    let mut command = Vec::new();
    for value in std::iter::once(exe).chain(args.iter().map(OsString::as_os_str)) {
        if !command.is_empty() {
            command.push(b' ' as u16);
        }
        let units = wide(value)?;
        command.push(b'"' as u16);
        let mut slashes = 0;
        for &unit in &units[..units.len() - 1] {
            if unit == b'\\' as u16 {
                slashes += 1;
                continue;
            }
            command.extend(std::iter::repeat_n(
                b'\\' as u16,
                slashes * if unit == b'"' as u16 { 2 } else { 1 },
            ));
            slashes = 0;
            if unit == b'"' as u16 {
                command.push(b'\\' as u16);
            }
            command.push(unit);
        }
        command.extend(std::iter::repeat_n(b'\\' as u16, slashes * 2));
        command.push(b'"' as u16);
    }
    command.push(0);
    if command.len() > 32767 {
        return Err(invalid("sandbox command line too long"));
    }
    Ok(command)
}
