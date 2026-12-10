#![cfg(windows)]

//! Probes whether a game process in an AppContainer can `LoadLibraryExW` a DLL
//! written to its own isolated AppContainer `%LOCALAPPDATA%` (`AC\`) when the
//! parent launcher enabled `harden_image_loads()` (`ProcessImageLoadPolicy`:
//! `NoRemoteImages | NoLowMandatoryLabelImages | PreferSystem32Images`), while
//! still blocking execution from `saves/` and `data_read_only`.

use dodged_roles::sandbox::{delete_profile, spawn, SandboxSpec};
use dodged_sdk_proto::permissions::Permissions;
use std::{
    ffi::OsString,
    fs,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::{FreeLibrary, GetLastError},
    System::{
        LibraryLoader::LoadLibraryExW,
        Threading::{
            GetCurrentProcess, GetProcessMitigationPolicy, ProcessImageLoadPolicy,
            SetProcessMitigationPolicy,
        },
    },
};

fn load_copy(from: &Path, into: &Path) -> Result<(), u32> {
    fs::create_dir_all(into).unwrap();
    let dst = into.join("probe-image.dll");
    fs::copy(from, &dst).unwrap();
    let wide: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();
    let result = unsafe {
        let module = LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), 0);
        if module.is_null() {
            Err(GetLastError())
        } else {
            FreeLibrary(module);
            Ok(())
        }
    };
    let _ = fs::remove_file(&dst);
    result
}

#[test]
#[ignore]
fn image_load_child() {
    let mut policy = 0u32;
    let queried = unsafe {
        GetProcessMitigationPolicy(
            GetCurrentProcess(),
            ProcessImageLoadPolicy,
            (&mut policy as *mut u32).cast(),
            std::mem::size_of::<u32>(),
        )
    };
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join("System32")
        .join("version.dll");
    let local_app_data = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
    let ac_dir = local_app_data.join("dodged-probe").join("images");
    let ac_res = load_copy(&system, &ac_dir);
    let saves_dir = PathBuf::from(std::env::var_os("DODGED_TEMP_DIR").unwrap());
    let saves_res = load_copy(&system, &saves_dir);
    println!(
        "CHILD_PROBE policy_queried={queried} policy={policy:#x} local_app_data={} ac={ac_res:?} saves={saves_res:?}",
        local_app_data.display()
    );
    assert_eq!(saves_res, Err(5), "DLL from writable temp/saves must fail with ACCESS_DENIED");
    assert_eq!(ac_res, Ok(()), "DLL written into own AppContainer LOCALAPPDATA must load");
}

#[test]
fn game_loads_dll_from_own_appcontainer_even_when_parent_hardened_image_loads() {
    // Enable exact `runtime::harden_image_loads()` policy in the parent process
    // (`NoRemoteImages | PreferSystem32Images`; `NoLowMandatoryLabelImages` is
    // kept off on the parent because Windows monotonically inherits it into
    // game AppContainers and breaks `LoadLibraryExW` on `AC\`).
    const WANTED: u32 = 0x1 | 0x4;
    unsafe {
        let mut current = 0u32;
        let _ = GetProcessMitigationPolicy(
            GetCurrentProcess(),
            ProcessImageLoadPolicy,
            (&mut current as *mut u32).cast(),
            std::mem::size_of::<u32>(),
        );
        let policy = current | WANTED;
        assert_ne!(
            SetProcessMitigationPolicy(
                ProcessImageLoadPolicy,
                (&policy as *const u32).cast(),
                std::mem::size_of::<u32>(),
            ),
            0,
            "parent SetProcessMitigationPolicy(ProcessImageLoadPolicy)"
        );
    }

    let work = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../.work");
    fs::create_dir_all(&work).unwrap();
    let work = fs::canonicalize(&work).unwrap();
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = work.join(format!("sandbox-image-load-{}-{unique}", std::process::id()));
    let code = root.join("code");
    let data = root.join("data");
    let saves = root.join("saves");
    let temp = saves.join("temp");
    for dir in [&code, &data, &saves, &temp] {
        fs::create_dir_all(dir).unwrap();
    }
    let exe = code.join("fixture.exe");
    fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
    let log_path = root.join("child.log");
    let stdout = fs::File::create(&log_path).unwrap();
    let stderr = stdout.try_clone().unwrap();

    let profile = format!("DODGED.ImageLoadTest.{unique}");
    let mut spec = SandboxSpec::game(
        &profile,
        exe,
        code,
        vec![data],
        vec![saves],
        temp,
        Permissions::default(),
    );
    spec.args = vec![
        OsString::from("--exact"),
        OsString::from("image_load_child"),
        OsString::from("--ignored"),
        OsString::from("--nocapture"),
    ];
    spec.stdout = Some(stdout);
    spec.stderr = Some(stderr);

    let mut child = spawn(spec).unwrap();
    let status = child.wait().unwrap();
    let output = fs::read_to_string(&log_path).unwrap_or_default();
    let _ = delete_profile(&profile);
    let _ = fs::remove_dir_all(&root);
    println!("{output}");
    assert!(status.success(), "child failed ({status}):\n{output}");
}
