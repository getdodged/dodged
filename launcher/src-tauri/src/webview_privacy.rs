//! The launcher creates its WebView2 environment before Wry creates a controller.
//! Call this helper from Tauri's UI-thread setup, never from `spawn_blocking`.
//!
//! InPrivate and disabled form/password storage are separate controller checks in
//! main.rs. Custom crash reporting disables Microsoft's crash-data upload; it does
//! not prevent local minidumps, Windows diagnostics, or all WebView2 telemetry.

mod windows {
    use std::{
        fs::{self, File, OpenOptions},
        os::windows::{ffi::OsStrExt, fs::MetadataExt, fs::OpenOptionsExt, io::AsRawHandle},
        path::{Component, Path, PathBuf},
        ptr,
        sync::mpsc,
    };
    use webview2_com::{
        take_pwstr, wait_with_pump, CoreWebView2EnvironmentOptions,
        CreateCoreWebView2EnvironmentCompletedHandler,
        Microsoft::Web::WebView2::Win32::{
            CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2Environment,
            ICoreWebView2Environment11, ICoreWebView2Environment7, ICoreWebView2EnvironmentOptions,
        },
    };
    use windows_core::{Interface, HRESULT, PCWSTR, PWSTR};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, LocalFree, HANDLE},
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                GetSecurityInfo, SetSecurityInfo, SE_FILE_OBJECT,
            },
            AclSizeInformation, EqualSid, GetAce, GetAclInformation, GetSecurityDescriptorControl,
            GetSecurityDescriptorDacl, GetTokenInformation, TokenUser, ACCESS_ALLOWED_ACE,
            ACE_HEADER, ACL, ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION,
            PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SE_DACL_PROTECTED,
            TOKEN_QUERY, TOKEN_USER,
        },
        System::{
            Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    };

    struct UiApartment;
    impl UiApartment {
        fn initialize() -> Result<Self, String> {
            // Keep our matching CoUninitialize until the UI thread exits, not just
            // until environment creation finishes. Tao uses the same TLS pattern.
            let result = unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) };
            HRESULT(result).ok().map_err(|_| {
                "WebView2 requires the launcher UI thread in an STA apartment".to_owned()
            })?;
            Ok(Self)
        }
    }
    impl Drop for UiApartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    thread_local! {
        static UI_APARTMENT: Result<UiApartment, String> = UiApartment::initialize();
    }

    struct OwnedHandle(HANDLE);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }
    struct LocalAllocation(*mut std::ffi::c_void);
    impl Drop for LocalAllocation {
        fn drop(&mut self) {
            unsafe { LocalFree(self.0) };
        }
    }

    fn check_directory_chain(path: &Path) -> Result<(), String> {
        if !path.is_absolute()
            || path
                .components()
                .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
            || path.as_os_str().encode_wide().any(|unit| unit == 0)
        {
            return Err("WebView2 data directory must be an absolute managed path".into());
        }
        for ancestor in path.ancestors() {
            match fs::symlink_metadata(ancestor) {
                Ok(meta) => {
                    if !meta.is_dir()
                        || meta.file_type().is_symlink()
                        || meta.file_attributes() & 0x400 != 0
                    {
                        return Err(
                            "WebView2 data directory cannot contain links or reparse points".into(),
                        );
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err("Cannot inspect WebView2 data directory".into()),
            }
        }
        Ok(())
    }

    /// O(1) check that `directory` already has `SE_DACL_PROTECTED` and the exact
    /// same explicit ACEs as `expected_dacl`, avoiding a recursive `SetSecurityInfo`
    /// walk over the entire WebView2 Chromium profile cache on every cold start.
    unsafe fn dacl_matches(directory: &File, expected_dacl: *const ACL) -> bool {
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        let mut current_dacl = ptr::null_mut();
        if GetSecurityInfo(
            directory.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut current_dacl,
            ptr::null_mut(),
            &mut sd,
        ) != 0
        {
            return false;
        }
        let _sd_alloc = LocalAllocation(sd);
        if current_dacl.is_null() {
            return false;
        }
        let mut control = 0u16;
        let mut revision = 0u32;
        if GetSecurityDescriptorControl(sd, &mut control, &mut revision) == 0
            || control & SE_DACL_PROTECTED == 0
        {
            return false;
        }
        let mut cur_info: ACL_SIZE_INFORMATION = std::mem::zeroed();
        let mut exp_info: ACL_SIZE_INFORMATION = std::mem::zeroed();
        let info_size = std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32;
        if GetAclInformation(
            current_dacl,
            (&mut cur_info as *mut ACL_SIZE_INFORMATION).cast(),
            info_size,
            AclSizeInformation,
        ) == 0
            || GetAclInformation(
                expected_dacl,
                (&mut exp_info as *mut ACL_SIZE_INFORMATION).cast(),
                info_size,
                AclSizeInformation,
            ) == 0
            || cur_info.AceCount != exp_info.AceCount
        {
            return false;
        }
        let min_ace_size = std::mem::size_of::<ACCESS_ALLOWED_ACE>();
        for i in 0..cur_info.AceCount {
            let mut cur_ace = ptr::null_mut();
            let mut exp_ace = ptr::null_mut();
            if GetAce(current_dacl, i, &mut cur_ace) == 0
                || GetAce(expected_dacl, i, &mut exp_ace) == 0
            {
                return false;
            }
            let cur_hdr = &*(cur_ace.cast::<ACE_HEADER>());
            let exp_hdr = &*(exp_ace.cast::<ACE_HEADER>());
            if cur_hdr.AceType != exp_hdr.AceType
                || cur_hdr.AceFlags != exp_hdr.AceFlags
                || usize::from(cur_hdr.AceSize) < min_ace_size
                || usize::from(exp_hdr.AceSize) < min_ace_size
            {
                return false;
            }
            let cur = &*(cur_ace.cast::<ACCESS_ALLOWED_ACE>());
            let exp = &*(exp_ace.cast::<ACCESS_ALLOWED_ACE>());
            if cur.Mask != exp.Mask
                || EqualSid(
                    (&cur.SidStart as *const u32).cast_mut().cast(),
                    (&exp.SidStart as *const u32).cast_mut().cast(),
                ) == 0
            {
                return false;
            }
        }
        true
    }

    fn protect_directory(directory: &File) -> Result<(), String> {
        unsafe {
            let mut raw_token = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) == 0 {
                return Err("Cannot identify the WebView2 profile owner".into());
            }
            let token = OwnedHandle(raw_token);
            let mut length = 0;
            GetTokenInformation(token.0, TokenUser, ptr::null_mut(), 0, &mut length);
            if length < std::mem::size_of::<TOKEN_USER>() as u32 || length > 64 * 1024 {
                return Err("Cannot read the WebView2 profile owner".into());
            }
            let mut token_data =
                vec![0usize; (length as usize).div_ceil(std::mem::size_of::<usize>())];
            if GetTokenInformation(
                token.0,
                TokenUser,
                token_data.as_mut_ptr().cast(),
                length,
                &mut length,
            ) == 0
            {
                return Err("Cannot read the WebView2 profile owner".into());
            }
            let user = &*(token_data.as_ptr().cast::<TOKEN_USER>());
            let mut raw_sid = ptr::null_mut();
            if ConvertSidToStringSidW(user.User.Sid, &mut raw_sid) == 0 {
                return Err("Cannot encode the WebView2 profile owner".into());
            }
            let _sid_allocation = LocalAllocation(raw_sid.cast());
            let mut sid_length = 0;
            while *raw_sid.add(sid_length) != 0 {
                sid_length += 1;
            }
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(raw_sid, sid_length));
            // Only the current Windows user and SYSTEM; child files inherit this
            // protected DACL. This is not isolation from another process of that user.
            let sddl: Vec<u16> = format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{sid})")
                .encode_utf16()
                .chain(Some(0))
                .collect();
            let mut raw_descriptor = ptr::null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut raw_descriptor,
                ptr::null_mut(),
            ) == 0
            {
                return Err("Cannot construct private WebView2 profile permissions".into());
            }
            let _descriptor_allocation = LocalAllocation(raw_descriptor);
            let mut present = 0;
            let mut defaulted = 0;
            let mut dacl = ptr::null_mut();
            if GetSecurityDescriptorDacl(raw_descriptor, &mut present, &mut dacl, &mut defaulted)
                == 0
                || present == 0
                || dacl.is_null()
            {
                return Err("Cannot read private WebView2 profile permissions".into());
            }
            if dacl_matches(directory, dacl) {
                return Ok(());
            }
            let result = SetSecurityInfo(
                directory.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                dacl,
                ptr::null_mut(),
            );
            if result != 0 {
                return Err(format!(
                    "Cannot protect WebView2 profile permissions (Windows error {result})"
                ));
            }
        }
        Ok(())
    }

    fn prepare_profile(app_data: &Path) -> Result<(PathBuf, File), String> {
        check_directory_chain(app_data)?;
        if !app_data.is_dir() {
            return Err("The launcher data directory must exist before WebView2 starts".into());
        }
        let root = app_data.join("webview");
        check_directory_chain(&root)?;
        match fs::create_dir(&root) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err("Cannot create the WebView2 data directory".into()),
        }
        check_directory_chain(&root)?;
        let guard = OpenOptions::new()
            // READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES; no directory writes.
            .access_mode(0x0002_0000 | 0x0004_0000 | 0x80)
            // FILE_SHARE_READ | FILE_SHARE_WRITE; prevent replacement during setup.
            .share_mode(0x1 | 0x2)
            // FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT.
            .custom_flags(0x0200_0000 | 0x0020_0000)
            .open(&root)
            .map_err(|_| "Cannot open the private WebView2 data directory".to_owned())?;
        let meta = guard
            .metadata()
            .map_err(|_| "Cannot inspect the WebView2 profile handle".to_owned())?;
        if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
            return Err("WebView2 profile must be a normal directory".into());
        }
        protect_directory(&guard)?;
        check_directory_chain(&root)?;
        Ok((root, guard))
    }

    /// Create a private, fixed-location environment on Tauri's UI thread.
    /// The controller still needs `.incognito(true)` and an actual profile check.
    pub fn create_environment(app_data: &Path) -> Result<ICoreWebView2Environment, String> {
        // These WebView2 loader overrides can redirect storage or enable debugging.
        // Reject their presence without inspecting or including their values in errors.
        for name in [
            "WEBVIEW2_USER_DATA_FOLDER",
            "WEBVIEW2_BROWSER_EXECUTABLE_FOLDER",
            "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
            "WEBVIEW2_PIPE_FOR_SCRIPT_DEBUGGER",
        ] {
            if std::env::var_os(name).is_some_and(|value| !value.is_empty()) {
                return Err(format!(
                    "External WebView2 override {name} must be removed before opening the wallet"
                ));
            }
        }
        let (root, _directory_guard) = prepare_profile(app_data)?;
        UI_APARTMENT.with(|apartment| apartment.as_ref().map(|_| ()).map_err(Clone::clone))?;

        let (sender, receiver) = mpsc::channel();
        let options = CoreWebView2EnvironmentOptions::default();
        unsafe {
            options.set_is_custom_crash_reporting_enabled(true);
            options.set_are_browser_extensions_enabled(false);
            // Do not add Chromium flags disabling sandbox, Safe Browsing, or TLS.
        }
        let options: ICoreWebView2EnvironmentOptions = options.into();
        let callback = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |error, environment| {
                let result = error.and_then(|_| {
                    environment
                        .ok_or_else(|| windows_core::Error::from(HRESULT(0x8000_4003u32 as i32)))
                });
                // The callback is dispatched on this STA by wait_with_pump. A receiver
                // that disappeared during shutdown must not turn into a second failure.
                let _ = sender.send(result);
                Ok(())
            },
        ));
        let wide_root: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
        unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(wide_root.as_ptr()),
                &options,
                &callback,
            )
            .map_err(|error| format!("Cannot start private WebView2 environment: {error}"))?;
        }
        // Blocking recv would deadlock: WebView2 delivers completion on this UI STA.
        // This is the same message-pumping wait used by Wry 0.57.1 itself.
        let environment = wait_with_pump(receiver)
            .map_err(|error| {
                format!("WebView2 environment initialization was interrupted: {error}")
            })?
            .map_err(|error| format!("Cannot create private WebView2 environment: {error}"))?;

        // Environment11 shipped with Options3 (SDK 1.0.1518.46). Require that API
        // generation instead of silently using a runtime too old for crash control.
        environment
            .cast::<ICoreWebView2Environment11>()
            .map_err(|_| {
                "Update Microsoft Edge WebView2 Runtime to enable private crash handling".to_owned()
            })?;
        let environment7 = environment
            .cast::<ICoreWebView2Environment7>()
            .map_err(|_| "WebView2 cannot verify its data directory".to_owned())?;
        let mut raw_actual = PWSTR::null();
        let read_result = unsafe { environment7.UserDataFolder(&mut raw_actual) };
        let actual = take_pwstr(raw_actual);
        read_result.map_err(|_| "WebView2 cannot report its data directory".to_owned())?;
        let actual = Path::new(&actual);
        check_directory_chain(actual)?;
        let expected = fs::canonicalize(&root)
            .map_err(|_| "Cannot verify managed WebView2 directory".to_owned())?;
        let actual = fs::canonicalize(actual)
            .map_err(|_| "Cannot verify actual WebView2 directory".to_owned())?;
        if actual != expected {
            return Err("WebView2 storage was redirected outside the managed profile".into());
        }
        Ok(environment)
    }
}

pub use windows::create_environment;
