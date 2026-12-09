//! The rule of libraries next to the EXE on PE images of our own
//! ([`fixture`], [`image`]): none of them ever runs.

use super::*;
use tempfile::TempDir;

/// A folder with the 64-bit images `images` (path, imports) in it.
fn folder(images: &[(&str, &[&str])]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, imports) in images {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, fixture(imports)).unwrap();
    }
    dir
}

/// Windows of the tests: two DLLs in both folders, one only in System32 and
/// one only in SysWOW64.
fn system(wow64: bool, key: &str) -> bool {
    match key {
        "kernel32.dll" | "user32.dll" => true,
        "only64.dll" => !wow64,
        "only32.dll" => wow64,
        _ => false,
    }
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| name.to_string()).collect()
}

#[test]
fn the_import_table_is_read_as_written() {
    let dir = folder(&[("Game.exe", &["KERNEL32.dll", "MSVCP140.dll", "xinput1_3"])]);
    let (machine, names) = imports(&dir.path().join("Game.exe")).unwrap();
    assert_eq!(machine, 0x8664);
    assert_eq!(names, ["KERNEL32.dll", "MSVCP140.dll", "xinput1_3"]);
    fs::write(dir.path().join("plain.exe"), fixture(&[])).unwrap();
    assert!(imports(&dir.path().join("plain.exe")).unwrap().1.is_empty());
    fs::write(dir.path().join("old.exe"), image(true, &["KERNEL32.dll"])).unwrap();
    let (machine, names) = imports(&dir.path().join("old.exe")).unwrap();
    assert_eq!((machine, names), (I386, vec!["KERNEL32.dll".to_owned()]));
}

/// A DLL of the folder is found by name, case aside, and its own imports
/// are read in turn; API sets and the DLLs of Windows are found; each name
/// is reported once; a loop of DLLs ends.
#[test]
fn the_walk_goes_through_the_dlls_of_the_folder() {
    let dir = folder(&[
        (
            "Game.exe",
            &[
                "KERNEL32.dll",
                "Engine.DLL",
                "api-ms-win-crt-runtime-l1-1-0.dll",
                "ext-ms-win-gdi-desktop-l1-1-0.dll",
                "Missing.dll",
            ],
        ),
        (
            "engine.dll",
            &["kernel32.DLL", "MSVCP140.dll", "Audio", "missing.DLL"],
        ),
        ("AUDIO.dll", &["Engine.dll", "XInput1_3.dll"]),
    ]);
    let exe = dir.path().join("Game.exe");
    let missing = needed(&exe, false, &system).unwrap();
    assert_eq!(missing, ["Missing.dll", "MSVCP140.dll", "XInput1_3.dll"]);
    fs::write(
        dir.path().join("msvcp140.dll"),
        fixture(&["VCRUNTIME140.dll"]),
    )
    .unwrap();
    let missing = needed(&exe, false, &system).unwrap();
    assert_eq!(
        missing,
        ["Missing.dll", "VCRUNTIME140.dll", "XInput1_3.dll"]
    );
    // A DLL in another folder is not next to the EXE.
    fs::create_dir(dir.path().join("bin")).unwrap();
    fs::write(dir.path().join("bin/missing.dll"), fixture(&[])).unwrap();
    assert_eq!(needed(&exe, false, &system).unwrap(), missing);
}

/// The process is as wide as its EXE: a 64-bit one finds Windows' DLLs in
/// System32, a 32-bit one in SysWOW64 — its DLLs of the folder too.
#[test]
fn a_32_bit_exe_looks_into_syswow64() {
    let dir = tempfile::tempdir().unwrap();
    let put = |name: &str, pe32: bool, imports: &[&str]| {
        fs::write(dir.path().join(name), image(pe32, imports)).unwrap();
    };
    put("Game64.exe", false, &["only64.dll", "only32.dll"]);
    put("Game32.exe", true, &["only64.dll", "engine32.dll"]);
    put("engine32.dll", true, &["only32.dll", "kernel32.dll"]);
    let missing = |name: &str| needed(&dir.path().join(name), false, &system).unwrap();
    assert_eq!(missing("Game64.exe"), ["only32.dll"]);
    assert_eq!(missing("Game32.exe"), ["only64.dll"]);
    // This computer: KERNEL32 is in System32 and in SysWOW64.
    put("Real32.exe", true, &["KERNEL32.dll", "USER32.dll"]);
    check_launch(&dir.path().join("Real32.exe")).unwrap();
    check_package(dir.path(), &[]).unwrap_err();
    fs::remove_file(dir.path().join("Game64.exe")).unwrap();
    fs::remove_file(dir.path().join("Game32.exe")).unwrap();
    check_package(dir.path(), &[]).unwrap();
}

#[test]
fn the_walk_is_bounded_in_depth_and_in_files() {
    let dir = folder(&[("Game.exe", &["d0.dll"])]);
    for n in 0..=MAX_DEPTH {
        let next = format!("d{}.dll", n + 1);
        fs::write(dir.path().join(format!("d{n}.dll")), fixture(&[&next])).unwrap();
    }
    let exe = dir.path().join("Game.exe");
    let error = needed(&exe, false, &system).unwrap_err();
    assert!(format!("{error:#}").contains("цепочка"), "{error:#}");
    fs::remove_file(dir.path().join(format!("d{}.dll", MAX_DEPTH - 2))).unwrap();
    let missing = needed(&exe, false, &system).unwrap();
    assert_eq!(missing, [format!("d{}.dll", MAX_DEPTH - 2)]);

    let many: Vec<String> = (0..MAX_IMAGES).map(|n| format!("m{n}.dll")).collect();
    let names: Vec<&str> = many.iter().map(String::as_str).collect();
    let dir = folder(&[("Game.exe", &names)]);
    for name in &many {
        fs::write(dir.path().join(name), fixture(&[])).unwrap();
    }
    let error = needed(&dir.path().join("Game.exe"), false, &system).unwrap_err();
    assert!(format!("{error:#}").contains("слишком много"), "{error:#}");
}

/// A broken image — cut anywhere, a pointer past the file, a name without
/// its end, too many entries — is refused, and no byte of it panics the
/// reader.
#[test]
fn a_broken_image_is_refused_without_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("broken.exe");
    let read = |bytes: &[u8]| {
        fs::write(&path, bytes).unwrap();
        imports(&path)
    };
    for whole in [
        fixture(&["KERNEL32.dll", "MSVCP140.dll"]),
        image(true, &["KERNEL32.dll"]),
    ] {
        assert!(read(&whole).is_ok());
        for length in 0..whole.len() {
            assert!(read(&whole[..length]).is_err(), "cut at {length}");
        }
        for at in 0..whole.len() {
            for value in [0x00, 0xFF, 0x7F] {
                let mut bytes = whole.clone();
                bytes[at] = value;
                let _ = read(&bytes);
            }
        }
    }
    let whole = fixture(&["KERNEL32.dll", "MSVCP140.dll"]);
    let set = |at: usize, value: u32| {
        let mut bytes = whole.clone();
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        bytes
    };
    let reason = |bytes: &[u8]| format!("{:#}", read(bytes).unwrap_err());
    // The section's bytes past the end of the file; the table at an address
    // of no section; `e_lfanew` past the file; 0xFFFF sections; an optional
    // header too short for its own directories.
    assert!(reason(&set(0x148 + 20, 0x7FFF_0000)).contains(CUT));
    assert!(reason(&set(0x58 + 120, 0x9000)).contains(OUTSIDE));
    assert!(reason(&set(0x3C, 0xFFFF_FFF0)).contains(NOT_PE));
    assert!(reason(&set(0x46, 0xFFFF)).contains(NOT_PE));
    assert!(reason(&set(0x54, 0)).contains(NOT_PE));
    assert!(reason(b"not a program").contains(NOT_PE));
    let long = "a".repeat(MAX_NAME + 1);
    assert!(reason(&fixture(&[&long])).contains(BAD_NAME));
    assert!(reason(&fixture(&["bin/x.dll"])).contains(BAD_NAME));
    let names = vec!["x.dll"; MAX_IMPORTS as usize];
    assert!(reason(&fixture(&names)).contains("слишком много"));
    let fewer = vec!["x.dll"; MAX_IMPORTS as usize - 1];
    assert_eq!(read(&fixture(&fewer)).unwrap().1.len(), fewer.len());
}

/// Every name of the table is in its row; the DLLs of clean Windows with
/// similar names are in none (checked against the component store of
/// Windows 11, 17.11).
#[test]
fn the_table_holds_its_rows_and_nothing_of_windows() {
    let vc = "Microsoft Visual C++ 2015–2022";
    let dx = "DirectX (June 2010)";
    let (debug, sxs) = ("отладочная Visual C++", "Microsoft Visual C++ 2005/2008");
    let (vc10, vc7) = (
        "Microsoft Visual C++ 2010",
        "Microsoft Visual C++ 2002/2003",
    );
    for (name, row) in [
        ("msvcp140.dll", vc),
        ("vcruntime140_1.dll", vc),
        ("concrt140.dll", vc),
        ("vccorlib140.dll", vc),
        ("vcomp140.dll", vc),
        ("mfc140u.dll", vc),
        ("msvcr120.dll", "Microsoft Visual C++ 2013"),
        ("vcomp120.dll", "Microsoft Visual C++ 2013"),
        ("msvcp110.dll", "Microsoft Visual C++ 2012"),
        ("vcomp110.dll", "Microsoft Visual C++ 2012"),
        ("msvcr100.dll", vc10),
        ("vcomp100.dll", vc10),
        ("atl100.dll", vc10),
        ("msvcr70.dll", vc7),
        ("msvcp70.dll", vc7),
        ("mfc70.dll", vc7),
        ("mfc70u.dll", vc7),
        ("atl70.dll", vc7),
        ("msvcr71.dll", vc7),
        ("msvcp71.dll", vc7),
        ("mfc71.dll", vc7),
        ("mfc71u.dll", vc7),
        ("atl71.dll", vc7),
        ("d3dx9_43.dll", dx),
        ("d3dx10.dll", dx),
        ("d3dx11_43.dll", dx),
        ("d3dcompiler_33.dll", dx),
        ("d3dcompiler_43.dll", dx),
        ("xinput1_3.dll", dx),
        ("xaudio2_7.dll", dx),
        ("x3daudio1_7.dll", dx),
        ("xactengine3_7.dll", dx),
        ("xapofx1_5.dll", dx),
        ("vcruntime140d.dll", debug),
        ("vcruntime140_1d.dll", debug),
        ("msvcp140d.dll", debug),
        ("msvcp140d_atomic_wait.dll", debug),
        ("concrt140d.dll", debug),
        ("ucrtbased.dll", debug),
        ("msvcr90.dll", sxs),
        ("msvcp80.dll", sxs),
        ("mfc90u.dll", sxs),
        ("atl80.dll", sxs),
        ("vcomp.dll", sxs),
        ("vcomp90.dll", sxs),
    ] {
        assert_eq!(library(name).map(|row| row.name), Some(row), "{name}");
    }
    for name in [
        "xinput1_4.dll",
        "xinput9_1_0.dll",
        "xinputuap.dll",
        "xaudio2_8.dll",
        "xaudio2_9.dll",
        "d3dcompiler_47.dll",
        "mfc42.dll",
        "mfc42u.dll",
        "mfcsubs.dll",
        "mfcore.dll",
        "mfcaptureengine.dll",
        "msvcrt.dll",
        "msvcp60.dll",
        "msvcp_win.dll",
        "msvcp110_win.dll",
        "ucrtbase.dll",
        "vcruntime140_clr0400.dll",
        "vcruntime140_1_clr0400.dll",
        "msvcp140_clr0400.dll",
        "msvcr100_clr0400.dll",
        "msvcr120_clr0400.dll",
        "msvcp120_clr0400.dll",
        "kernel32.dll",
        "atl.dll",
        "d3d9.dll",
        "d3d11.dll",
        "dxgi.dll",
    ] {
        assert!(library(name).is_none(), "{name} is a file of Windows");
    }
    // Visual C++ 2002/2003 by exact names: the resource DLLs of MFC are
    // loaded by `LoadLibrary`, never imported.
    assert!(library("mfc71enu.dll").is_none() && library("msvcr7.dll").is_none());
}

/// Visual C++ 2002/2003 lies next to the EXE and has no installer: a
/// launch names the package and nothing to install.
#[test]
fn visual_cpp_2003_is_named_without_an_installer() {
    assert_eq!(
        launch_text(&names(&["MSVCR71.dll"])),
        "Игре не хватает файла MSVCR71.dll — он из Microsoft Visual C++ 2002/2003. Автор игры должен положить его рядом с EXE."
    );
    assert_eq!(
        launch_text(&names(&["MSVCR71.dll", "MSVCP140.dll"])),
        "Игре не хватает файлов MSVCR71.dll (Microsoft Visual C++ 2002/2003), MSVCP140.dll (Microsoft Visual C++ 2015–2022). Автор игры должен положить их рядом с EXE; пока можно установить Microsoft Visual C++ Redistributable с сайта Microsoft."
    );
    assert!(package_text("Game.exe", &names(&["atl71.dll"])).ends_with("Microsoft это разрешает."));
}

/// A debug DLL of Visual C++ is never published, next to the EXE or not; a
/// launch takes it where it lies and names a missing one the same way.
#[test]
fn a_debug_build_is_named_as_such() {
    let dir = folder(&[
        (
            "Game.exe",
            &["KERNEL32.dll", "VCRUNTIME140D.dll", "ucrtbased.dll"],
        ),
        ("vcruntime140d.dll", &["kernel32.dll"]),
    ]);
    let exe = dir.path().join("Game.exe");
    let both = ["VCRUNTIME140D.dll", "ucrtbased.dll"];
    assert_eq!(needed(&exe, true, &system).unwrap(), both);
    assert_eq!(needed(&exe, false, &system).unwrap(), ["ucrtbased.dll"]);
    assert_eq!(
        package_text("Game.exe", &names(&both)),
        "Игре нужны VCRUNTIME140D.dll, ucrtbased.dll для Game.exe — игра собрана в отладочном режиме (Debug): опубликуйте сборку Release."
    );
    assert_eq!(
        launch_text(&names(&["MSVCP140.dll", "ucrtbased.dll"])),
        "Игре не хватает файла ucrtbased.dll — игра собрана в отладочном режиме (Debug): опубликуйте сборку Release."
    );
}

/// Visual C++ 2005/2008 lives in WinSxS by the manifest of the EXE: neither
/// the wizard nor a launch looks for it.
#[test]
fn visual_cpp_2005_and_2008_are_left_to_windows() {
    let imports = ["MSVCR90.dll", "MSVCP80.dll", "mfc90u.dll", "ATL90.DLL"];
    let dir = folder(&[("Game.exe", &imports)]);
    let exe = dir.path().join("Game.exe");
    assert!(needed(&exe, true, &system).unwrap().is_empty());
    assert!(needed(&exe, false, &system).unwrap().is_empty());
    check_package(dir.path(), &["Game.exe"]).unwrap();
    check_launch(&exe).unwrap();
}

/// An EXE for the shared .NET is refused by its `runtimeconfig.json`, by
/// its name; a self-contained one passes; a BOM is no error; a file that
/// does not parse, or is too big, is refused by its name.
#[test]
fn an_exe_for_the_shared_dotnet_is_not_published() {
    let dir = folder(&[("bin/Game.exe", &["KERNEL32.dll"])]);
    let config = dir.path().join("bin/Game.runtimeconfig.json");
    let check =
        || check_package(dir.path(), &["bin/Game.exe"]).map_err(|error| format!("{error:#}"));
    check().unwrap();
    let refused = "Игре нужен общий .NET для bin/Game.exe, а в чистой Windows его нет. Соберите игру как self-contained.";
    assert_eq!(dotnet_text("bin/Game.exe"), refused);
    let framework = r#"{"runtimeOptions": {"tfm": "net8.0",
        "framework": {"name": "Microsoft.NETCore.App", "version": "8.0.0"}}}"#;
    fs::write(&config, framework).unwrap();
    assert_eq!(check().unwrap_err(), refused);
    // Visual Studio writes it with a BOM.
    fs::write(
        &config,
        [b"\xEF\xBB\xBF".as_slice(), framework.as_bytes()].concat(),
    )
    .unwrap();
    assert_eq!(check().unwrap_err(), refused);
    let frameworks = r#"{"runtimeOptions": {"frameworks": [
        {"name": "Microsoft.NETCore.App", "version": "8.0.0"},
        {"name": "Microsoft.WindowsDesktop.App", "version": "8.0.0"}]}}"#;
    fs::write(&config, frameworks).unwrap();
    assert_eq!(check().unwrap_err(), refused);
    let contained = r#"{"runtimeOptions": {"tfm": "net8.0", "includedFrameworks": [
        {"name": "Microsoft.NETCore.App", "version": "8.0.0"}]}}"#;
    fs::write(
        &config,
        [b"\xEF\xBB\xBF".as_slice(), contained.as_bytes()].concat(),
    )
    .unwrap();
    check().unwrap();
    fs::write(&config, contained).unwrap();
    check().unwrap();
    for (bytes, reason) in [
        (b"{\"runtimeOptions\": ".to_vec(), "это не JSON"),
        (b"[]".to_vec(), "в нём нет объекта runtimeOptions"),
        (
            b"{\"runtimeOptions\": 1}".to_vec(),
            "в нём нет объекта runtimeOptions",
        ),
        (
            vec![b' '; MAX_RUNTIMECONFIG as usize + 1],
            "больше 65536 байт",
        ),
    ] {
        fs::write(&config, bytes).unwrap();
        let refused = check().unwrap_err();
        let expected = format!("Файл игры Game.runtimeconfig.json не читается: {reason}");
        assert!(refused.starts_with(&expected), "{refused}");
    }
}

/// The wizard checks every EXE of the package, each with the DLLs next to
/// it, and names the one that lacks a file; installers and other service
/// programs are passed by, unless the launcher starts them; a file that is
/// not a program is no EXE to check.
#[test]
fn every_exe_of_the_package_is_checked_but_the_installers() {
    let shipping = "Game/Binaries/Win64/Game-Win64-Shipping.exe";
    let dir = folder(&[
        ("Game.exe", &["KERNEL32.dll"]),
        (shipping, &["KERNEL32.dll", "MSVCP140.dll"]),
        ("Redist/vc_redist.x64.exe", &["nowhere.dll"]),
        ("DirectX/DXSETUP.exe", &["nowhere.dll"]),
        ("Engine/CrashReportClient.exe", &["nowhere.dll"]),
        ("prepare/helper.exe", &["KERNEL32.dll"]),
    ]);
    fs::write(dir.path().join("notes.exe"), b"not a program").unwrap();
    let check =
        |started: &[&str]| check_package(dir.path(), started).map_err(|error| format!("{error:#}"));
    assert_eq!(
        check(&["Game.exe"]).unwrap_err(),
        "Игре нужен MSVCP140.dll (Microsoft Visual C++ 2015–2022) для Game/Binaries/Win64/Game-Win64-Shipping.exe, а в чистой Windows его нет. Положите этот файл рядом с этим EXE — Microsoft это разрешает."
    );
    let next = dir.path().join("Game/Binaries/Win64/msvcp140.dll");
    fs::write(next, fixture(&["KERNEL32.dll"])).unwrap();
    check(&["Game.exe"]).unwrap();
    // An EXE the launcher starts is checked whatever its name.
    fs::write(
        dir.path().join("prepare/helper.exe"),
        fixture(&["d3dx9_43.dll"]),
    )
    .unwrap();
    check(&["Game.exe"]).unwrap();
    assert_eq!(
        check(&["Game.exe", "prepare/helper.exe"]).unwrap_err(),
        "Игре нужен d3dx9_43.dll (DirectX (June 2010)) для prepare/helper.exe, а в чистой Windows его нет. Положите этот файл рядом с этим EXE — Microsoft это разрешает."
    );
    assert_eq!(
        check(&["notes.exe"]).unwrap_err(),
        "Файл игры notes.exe не читается: это не программа Windows (PE)"
    );
}

/// A DOS or Win16 EXE (`MZ` without `PE`) the launcher does not start is
/// no program of the rule: a game with its DOSBox build is published. One
/// the launcher starts is still refused.
#[test]
fn a_dos_exe_in_the_package_is_passed_by() {
    let dir = folder(&[("Game.exe", &["KERNEL32.dll"])]);
    let mut dos = vec![0u8; 0x400];
    dos[..2].copy_from_slice(b"MZ");
    fs::create_dir(dir.path().join("dos")).unwrap();
    fs::write(dir.path().join("dos/GAME.EXE"), &dos).unwrap();
    check_package(dir.path(), &["Game.exe"]).unwrap();
    let refused = check_package(dir.path(), &["Game.exe", "dos/GAME.EXE"]).unwrap_err();
    assert_eq!(
        format!("{refused:#}"),
        format!("Файл игры GAME.EXE не читается: {NOT_PE}")
    );
}

/// A word of a service program inside the game's own name does not pass
/// its EXE by: an EXE whose name starts with the name of an EXE the
/// launcher starts is checked always; the real crash reporter is not.
#[test]
fn the_game_s_own_exe_is_checked_whatever_words_its_name_holds() {
    let shipping = "CrashCourse/Binaries/Win64/CrashCourse-Win64-Shipping.exe";
    let dir = folder(&[
        ("CrashCourse.exe", &["KERNEL32.dll"]),
        (shipping, &["KERNEL32.dll", "MSVCP140.dll"]),
        ("Engine/CrashReportClient.exe", &["nowhere.dll"]),
    ]);
    let refused = check_package(dir.path(), &["CrashCourse.exe"]).unwrap_err();
    assert_eq!(
        refused.to_string(),
        package_text(shipping, &names(&["MSVCP140.dll"]))
    );
    let next = dir.path().join("CrashCourse/Binaries/Win64/msvcp140.dll");
    fs::write(next, fixture(&["KERNEL32.dll"])).unwrap();
    check_package(dir.path(), &["CrashCourse.exe"]).unwrap();
}

#[test]
fn the_wizard_names_what_to_put_next_to_which_exe() {
    assert_eq!(
        package_text("Game.exe", &names(&["MSVCP140.dll"])),
        "Игре нужен MSVCP140.dll (Microsoft Visual C++ 2015–2022) для Game.exe, а в чистой Windows его нет. Положите этот файл рядом с этим EXE — Microsoft это разрешает."
    );
    assert_eq!(
        package_text(
            "bin/Game.exe",
            &names(&["MSVCP140.dll", "XINPUT1_3.dll", "VCRUNTIME140.dll"])
        ),
        "Игре нужны MSVCP140.dll, VCRUNTIME140.dll (Microsoft Visual C++ 2015–2022), XINPUT1_3.dll (DirectX (June 2010)) для bin/Game.exe, а в чистой Windows их нет. Положите эти файлы рядом с этим EXE — Microsoft это разрешает."
    );
    assert_eq!(
        package_text("Game.exe", &names(&["fmod.dll"])),
        "Игре нужен fmod.dll для Game.exe, а в чистой Windows его нет. Положите этот файл рядом с этим EXE."
    );
    let eight = names(&[
        "a.dll", "b.dll", "c.dll", "d.dll", "e.dll", "f.dll", "g.dll", "h.dll",
    ]);
    assert!(package_text("Game.exe", &eight).contains("e.dll, f.dll и ещё 2 для Game.exe"));
}

#[test]
fn the_launch_names_the_file_its_package_and_what_to_install() {
    assert_eq!(
        launch_text(&names(&["MSVCP140.dll"])),
        "Игре не хватает файла MSVCP140.dll — он из Microsoft Visual C++ 2015–2022. Автор игры должен положить его рядом с EXE; пока можно установить Microsoft Visual C++ Redistributable с сайта Microsoft."
    );
    assert_eq!(
        launch_text(&names(&["MSVCP140.dll", "VCRUNTIME140_1.dll"])),
        "Игре не хватает файлов MSVCP140.dll, VCRUNTIME140_1.dll — они из Microsoft Visual C++ 2015–2022. Автор игры должен положить их рядом с EXE; пока можно установить Microsoft Visual C++ Redistributable с сайта Microsoft."
    );
    assert_eq!(
        launch_text(&names(&["MSVCP140.dll", "d3dx9_43.dll", "fmod.dll"])),
        "Игре не хватает файлов MSVCP140.dll (Microsoft Visual C++ 2015–2022), d3dx9_43.dll (DirectX (June 2010)), fmod.dll. Автор игры должен положить их рядом с EXE; пока можно установить Microsoft Visual C++ Redistributable и DirectX End-User Runtimes (June 2010) с сайта Microsoft."
    );
    assert_eq!(
        launch_text(&names(&["fmod.dll"])),
        "Игре не хватает файла fmod.dll. Автор игры должен положить его рядом с EXE."
    );
}

/// The two checks against this computer's Windows: the wizard refuses a
/// redistributable DLL even where Windows here has it, a launch only what
/// is nowhere; what a launch cannot read, Windows decides.
#[test]
fn the_checks_against_the_system_folder() {
    let dir = folder(&[
        (
            "Game.exe",
            &["KERNEL32.dll", "api-ms-win-crt-heap-l1-1-0.dll"],
        ),
        ("Redist/Game.exe", &["KERNEL32.dll", "MSVCP140.dll"]),
        (
            "Lost/Game.exe",
            &["KERNEL32.dll", "dodged-own-fixture-missing.dll"],
        ),
    ]);
    let exe = |path: &str| dir.path().join(path);
    check_launch(&exe("Game.exe")).unwrap();
    assert_eq!(
        check_package(dir.path(), &[]).unwrap_err().to_string(),
        package_text("Lost/Game.exe", &names(&["dodged-own-fixture-missing.dll"]))
    );
    fs::remove_dir_all(exe("Lost")).unwrap();
    assert_eq!(
        check_package(dir.path(), &[]).unwrap_err().to_string(),
        package_text("Redist/Game.exe", &names(&["MSVCP140.dll"]))
    );
    let lost = folder(&[(
        "Game.exe",
        &["KERNEL32.dll", "dodged-own-fixture-missing.dll"],
    )]);
    assert_eq!(
        check_launch(&lost.path().join("Game.exe")).unwrap_err().to_string(),
        "Игре не хватает файла dodged-own-fixture-missing.dll. Автор игры должен положить его рядом с EXE."
    );
    fs::write(exe("Broken.exe"), &fixture(&["KERNEL32.dll"])[..0x210]).unwrap();
    check_launch(&exe("Broken.exe")).unwrap();
    let refused = format!("{:#}", check_package(dir.path(), &[]).unwrap_err());
    assert_eq!(refused, "Файл игры Broken.exe не читается: файл обрезан");
}
