#![cfg(windows)]

use dodged_roles::sandbox::{spawn, NetworkAccess, SandboxProcess, SandboxSpec, GAME_PROCESSES};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, CompareObjectHandles, DuplicateHandle, FreeLibrary, GetLastError,
        SetHandleInformation, DUPLICATE_SAME_ACCESS, GENERIC_ALL, HANDLE_FLAG_INHERIT, HWND,
        INVALID_HANDLE_VALUE, LPARAM,
    },
    Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetPixel,
        ReleaseDC, SelectObject, StretchBlt, SRCCOPY,
    },
    Security::{GetFileSecurityW, DACL_SECURITY_INFORMATION},
    Storage::FileSystem::{
        CreateFileW, FILE_EXECUTE, FILE_SHARE_READ, FILE_WRITE_DATA, OPEN_EXISTING, WRITE_DAC,
    },
    System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard},
        JobObjects::{
            JOB_OBJECT_UILIMIT_DESKTOP, JOB_OBJECT_UILIMIT_EXITWINDOWS, JOB_OBJECT_UILIMIT_HANDLES,
            JOB_OBJECT_UILIMIT_READCLIPBOARD, JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
        },
        LibraryLoader::LoadLibraryW,
        StationsAndDesktops::{CloseDesktop, CreateDesktopW},
        Threading::GetCurrentProcess,
    },
    UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, EnumWindows, FindWindowW,
        GetForegroundWindow, GetSystemMetrics, GetWindowTextW, GetWindowThreadProcessId,
        PeekMessageW, ShowWindow, MSG, PM_REMOVE, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE,
        SW_SHOWNOACTIVATE, WS_OVERLAPPEDWINDOW,
    },
};

// This exact test is invoked only by the parent test in a copied executable.
// It operates exclusively on disposable files beneath store/.work.
#[test]
#[ignore]
fn sandbox_child() {
    let lines = fs::read_to_string("config.txt").unwrap();
    let mut lines = lines.lines();
    let outside = lines.next().unwrap();
    let readonly = lines.next().unwrap();
    let address = lines.next().unwrap().parse().unwrap();
    let hold = lines.next().unwrap() == "hold";
    let prepared = lines.next().unwrap();
    let original = lines.next().unwrap();
    let lan_tcp = lines.next().unwrap().parse::<SocketAddr>().ok();
    let lan_udp = lines.next().unwrap().parse::<SocketAddr>().ok();
    let network = lines.next().unwrap();
    let gateway = lines.next().unwrap().parse::<IpAddr>().ok();
    let clipboard = lines.next().unwrap() == "clipboard";
    let profile = lines.next().unwrap();
    let parent_window = lines.next().unwrap();
    assert_job_ui_limits(clipboard);
    assert_foreign_windows_hidden(parent_window);
    probe_screen();
    assert_eq!(fs::read(readonly).unwrap(), b"public fixture");
    assert!(fs::read(outside).is_err(), "outside private data readable");
    assert!(File::create(readonly).is_err(), "read-only file writable");
    assert_eq!(fs::read(prepared).unwrap(), b"prepared data");
    assert!(File::create(prepared).is_err(), "prepared data writable");
    assert_no_execute(prepared);
    // The launcher keeps no handle on plain data: the game may open its own
    // data file with no sharing at all, as some engines do.
    {
        use std::os::windows::fs::OpenOptionsExt;
        let exclusive = OpenOptions::new().read(true).share_mode(0).open(prepared);
        assert!(exclusive.is_ok(), "exclusive open of data: {exclusive:?}");
    }
    assert_no_library_from_saves();
    assert!(
        fs::read(original).is_err(),
        "original path was granted access"
    );
    assert!(fs::read(Path::new(original).with_file_name("neighbor.bin")).is_err());
    let inputs = std::env::var("DODGED_INPUT_HANDLES").unwrap();
    let inputs: Vec<usize> = inputs
        .split(';')
        .map(|value| value.parse().unwrap())
        .collect();
    assert_eq!(inputs.len(), 1);
    let mut input = unsafe { File::from_raw_handle(inputs[0] as _) };
    let mut bytes = Vec::new();
    input.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"licensed fixture data");
    input.seek(SeekFrom::Start(9)).unwrap();
    bytes.clear();
    input.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"fixture data");
    assert!(input.write_all(b"corruption").is_err());
    assert!(input.set_len(0).is_err());
    for access in [FILE_WRITE_DATA, FILE_EXECUTE, WRITE_DAC] {
        unsafe {
            let mut upgraded = std::ptr::null_mut();
            if DuplicateHandle(
                GetCurrentProcess(),
                input.as_raw_handle() as _,
                GetCurrentProcess(),
                &mut upgraded,
                access,
                0,
                0,
            ) != 0
            {
                CloseHandle(upgraded);
                panic!("read input rights could be upgraded: {access}");
            }
        }
    }
    fs::write("own-save.txt", b"saved").unwrap();
    assert_eq!(fs::read("own-save.txt").unwrap(), b"saved");
    let save_directory = std::env::current_dir().unwrap();
    fs::create_dir_all("nested/deeper").unwrap();
    std::env::set_current_dir("nested/deeper").unwrap();
    fs::write("nested-save.txt", b"nested").unwrap();
    assert_eq!(fs::read_dir(".").unwrap().count(), 1);
    std::env::set_current_dir(save_directory).unwrap();
    // FILE_TRAVERSE on directories must not become FILE_EXECUTE on files.
    assert_no_execute("config.txt");
    assert!(std::env::var_os("DODGED_SANDBOX_TEST_SECRET").is_none());
    assert!(std::env::var_os("PATH").is_none());
    assert!(
        TcpStream::connect_timeout(&address, Duration::from_millis(500)).is_err(),
        "loopback is reachable"
    );
    // AppContainer treats every address of this PC as loopback, its own LAN
    // address included: that path stays closed for every network access and
    // profile. The parent also checks that no UDP datagram arrived.
    if let (Some(tcp), Some(udp)) = (lan_tcp, lan_udp) {
        let own = TcpStream::connect_timeout(&tcp, Duration::from_secs(1));
        println!("own LAN address {tcp} over TCP ({network}): {own:?}");
        assert!(own.is_err(), "{network} reached this PC by its LAN address");
        if let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) {
            let _ = socket.send_to(format!("lan-udp {network}").as_bytes(), udp);
        }
    }
    // A refused SYN fails at once with access denied; a granted one leaves
    // the PC (any answer, even a reset, or a timeout). UDP is not probed:
    // Windows drops a refused datagram silently and send_to still succeeds.
    let reaches = |target: SocketAddr| {
        let result = TcpStream::connect_timeout(&target, Duration::from_secs(2));
        let denied = matches!(&result, Err(e) if e.kind() == io::ErrorKind::PermissionDenied);
        (!denied, result)
    };
    let Some((internet, lan)) = expected_network(network, profile) else {
        panic!("unknown network access {network}");
    };
    // TEST-NET-1 (RFC 5737) is never routed: no host on the internet is
    // contacted, yet Windows classifies it as an internet address.
    let (open, result) = reaches(SocketAddr::from(([192, 0, 2, 1], 80)));
    println!("internet 192.0.2.1:80 over TCP ({network}, {profile}): {result:?}");
    assert_eq!(
        open, internet,
        "{network} on {profile}: internet {result:?}"
    );
    // The LAN gateway is another host of the local network.
    if let Some(gateway) = gateway {
        let target = SocketAddr::new(gateway, 80);
        let (open, result) = reaches(target);
        println!("LAN gateway {target} over TCP ({network}, {profile}): {result:?}");
        if let Some(lan) = lan {
            assert_eq!(open, lan, "{network} on {profile}: LAN {result:?}");
        }
    }
    assert!(
        Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .spawn()
            .is_err(),
        "child process escaped job limit"
    );
    fs::write("passed.txt", b"ok").unwrap();
    if hold {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !Path::new("stop.txt").exists() {
            assert!(Instant::now() < deadline, "parent did not stop fixture");
            if Path::new("check.txt").exists() {
                assert_eq!(fs::read(readonly).unwrap(), b"public fixture");
                fs::write("rechecked.txt", b"ok").unwrap();
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    println!("SANDBOX_FIXTURE_OK");
}

/// What Windows opens for a network access on a network profile, as
/// (internet, LAN); the LAN is `None` when the profile is unknown. The policy
/// texts of the consent say the same (reference-launcher-policy §1): on a
/// "Public" network every address but loopback counts as internet, so the
/// internet capability also reaches the LAN and `lan` gives nothing; on a
/// "Private" (or domain) network each flag opens only its own part.
fn expected_network(network: &str, profile: &str) -> Option<(bool, Option<bool>)> {
    let (internet, lan) = match network {
        "none" | "no-flags" => (false, false),
        // The net role: internetClientServer, no private network.
        "role" | "internet" => (true, false),
        "lan" => (false, true),
        "internet-lan" => (true, true),
        _ => return None,
    };
    let lan = match profile {
        "Public" => Some(internet),
        "Private" | "DomainAuthenticated" => Some(lan),
        _ => None,
    };
    Some((internet, lan))
}

fn network_label(network: NetworkAccess) -> &'static str {
    match network {
        NetworkAccess::None => "none",
        NetworkAccess::InternetClientServer => "role",
        NetworkAccess::Game {
            internet: false,
            lan: false,
        } => "no-flags",
        NetworkAccess::Game {
            internet: true,
            lan: false,
        } => "internet",
        NetworkAccess::Game {
            internet: false,
            lan: true,
        } => "lan",
        NetworkAccess::Game {
            internet: true,
            lan: true,
        } => "internet-lan",
    }
}

/// The Windows network profile ("Public", "Private", "DomainAuthenticated")
/// of the default route's interface. Changing it needs administrator rights,
/// so the test runs on whatever profile this PC has and prints it.
fn network_profile() -> Option<String> {
    let script = "$r = Get-NetRoute -DestinationPrefix 0.0.0.0/0 -ErrorAction SilentlyContinue \
                  | Sort-Object RouteMetric | Select-Object -First 1; \
                  if ($r) { (Get-NetConnectionProfile -InterfaceIndex $r.ifIndex).NetworkCategory }";
    let output = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty() && !text.contains(char::is_whitespace)).then_some(text)
}

/// Inside the sandbox: no desktop can be created (a fake full-screen prompt)
/// and the clipboard cannot be written (how clippers swap copied wallet
/// addresses). This background fixture never has focus, and AppContainer
/// already refuses it `OpenClipboard` even with the clipboard granted (seen
/// 09.11.2026); a focused game window is what the Job flag adds, so the parent
/// asserts the flags themselves. Logging off is never probed: if the limit
/// failed, the probe would end the developer's session. With the clipboard
/// granted, the probe only opens and closes it, never changing its contents.
fn assert_job_ui_limits(clipboard: bool) {
    let name: Vec<u16> = "DodgedSandboxProbe\0".encode_utf16().collect();
    unsafe {
        let desktop = CreateDesktopW(
            name.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            GENERIC_ALL,
            std::ptr::null(),
        );
        if !desktop.is_null() {
            CloseDesktop(desktop);
            panic!("sandboxed process created a desktop");
        }
        if clipboard {
            // Opening and closing does not change the clipboard's contents.
            let opened = OpenClipboard(std::ptr::null_mut()) != 0;
            if opened {
                CloseClipboard();
            }
            println!("clipboard probe (granted): opened {opened}");
        } else {
            let opened = OpenClipboard(std::ptr::null_mut()) != 0;
            let emptied = opened && EmptyClipboard() != 0;
            if opened {
                CloseClipboard();
            }
            println!("clipboard probe: opened {opened}, emptied {emptied}");
            assert!(!emptied, "sandboxed process wrote the clipboard");
        }
    }
}

/// `JOB_OBJECT_UILIMIT_HANDLES`: the game creates and shows its own window as
/// usual, but the windows of processes outside its Job do not exist for it.
/// The parent test holds a top-level window with a unique title; the fixture
/// must not find it by enumeration or by name.
fn assert_foreign_windows_hidden(parent_title: &str) {
    unsafe fn title(window: HWND) -> String {
        let mut text = [0u16; 256];
        let length = GetWindowTextW(window, text.as_mut_ptr(), text.len() as i32);
        String::from_utf16_lossy(&text[..length.max(0) as usize])
    }
    /// (title, owned by another process) of every enumerated window.
    unsafe extern "system" fn collect(window: HWND, seen: LPARAM) -> i32 {
        let mut process = 0;
        GetWindowThreadProcessId(window, &mut process);
        let seen = &mut *(seen as *mut Vec<(String, bool)>);
        seen.push((title(window), process != std::process::id()));
        1
    }
    let wide = |text: &str| text.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (class, own_title) = (wide("STATIC"), wide("DodgedSandboxFixtureWindow"));
    unsafe {
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            own_title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            64,
            64,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        );
        assert!(!window.is_null(), "the game cannot create its own window");
        ShowWindow(window, SW_SHOWNOACTIVATE);
        let mut message: MSG = std::mem::zeroed();
        while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            DispatchMessageW(&message);
        }
        ShowWindow(window, SW_HIDE);
        let mut seen: Vec<(String, bool)> = Vec::new();
        EnumWindows(
            Some(collect),
            &mut seen as *mut Vec<(String, bool)> as LPARAM,
        );
        assert!(
            seen.iter().any(|(t, _)| t == "DodgedSandboxFixtureWindow"),
            "own window is not enumerated: {seen:?}"
        );
        let foreign: Vec<_> = seen.iter().filter(|(_, foreign)| *foreign).collect();
        assert!(
            foreign.is_empty(),
            "foreign windows enumerated: {foreign:?}"
        );
        // Not closed (reported, not promised): a window can still be found by
        // its exact title, and the foreground window has a handle. Their
        // titles must not be readable through those handles either.
        let by_name = FindWindowW(std::ptr::null(), wide(parent_title).as_ptr());
        let foreground = GetForegroundWindow();
        println!(
            "window probe: {} own windows enumerated, none foreign; parent found by exact title: {}, its title read: {:?}; foreground handle: {}, its title length: {}",
            seen.len(),
            !by_name.is_null(),
            title(by_name),
            !foreground.is_null(),
            title(foreground).len()
        );
        assert_eq!(
            title(by_name),
            "",
            "the launcher's window title is readable"
        );
        assert_eq!(
            title(foreground),
            "",
            "the active window's title is readable"
        );
        DestroyWindow(window);
    }
}

/// Not closed by the sandbox, and said so in the consent text: the screen can
/// be read. The probe shrinks the screen to 16x16 in memory, counts non-black
/// pixels and stores nothing.
fn probe_screen() {
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let memory = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, 16, 16);
        let previous = SelectObject(memory, bitmap);
        let copied = StretchBlt(
            memory,
            0,
            0,
            16,
            16,
            screen,
            0,
            0,
            GetSystemMetrics(SM_CXSCREEN),
            GetSystemMetrics(SM_CYSCREEN),
            SRCCOPY,
        ) != 0;
        let mut lit = 0;
        for y in 0..16 {
            for x in 0..16 {
                let pixel = GetPixel(memory, x, y);
                lit += usize::from(pixel != 0 && pixel != u32::MAX);
            }
        }
        SelectObject(memory, previous);
        DeleteObject(bitmap);
        DeleteDC(memory);
        ReleaseDC(std::ptr::null_mut(), screen);
        println!("screen probe: copied {copied}, {lit}/256 non-black pixels");
    }
}

/// A DLL written into the save directory cannot be loaded: files there carry
/// no execute right (policy §1). The same file in the TEMP that Windows gives
/// an AppContainer (its profile folder) is only reported: that folder is not
/// ours to restrict.
fn assert_no_library_from_saves() {
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
    let load = |directory: PathBuf| {
        let copy = directory.join("probe-library.dll");
        if let Err(error) = fs::copy(system.join("version.dll"), &copy) {
            return format!("not copied: {error}");
        }
        let name: Vec<u16> = copy.as_os_str().encode_wide().chain(Some(0)).collect();
        let outcome = unsafe {
            let module = LoadLibraryW(name.as_ptr());
            if module.is_null() {
                format!("refused, error {}", GetLastError())
            } else {
                FreeLibrary(module);
                "loaded".to_owned()
            }
        };
        let _ = fs::remove_file(copy);
        outcome
    };
    let saves = load(std::env::current_dir().unwrap());
    println!("library probe: from the save directory: {saves}");
    let temp = std::env::temp_dir();
    println!(
        "library probe: from Windows TEMP {}: {}",
        temp.display(),
        load(temp.clone())
    );
    assert_eq!(saves, "refused, error 5", "a DLL from saves must not load");
}

fn assert_no_execute(path: &str) {
    let filename: Vec<u16> = std::ffi::OsStr::new(path)
        .encode_wide()
        .chain(Some(0))
        .collect();
    unsafe {
        let executable = CreateFileW(
            filename.as_ptr(),
            FILE_EXECUTE,
            FILE_SHARE_READ,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if executable != INVALID_HANDLE_VALUE {
            CloseHandle(executable);
            panic!("data/writable grant permits executing files: {path}");
        }
    }
}

struct Workspace {
    root: PathBuf,
    executable: PathBuf,
    secret: File,
    listener: TcpListener,
    /// TCP and UDP sockets on this PC's LAN address, when it has one.
    lan: Option<(TcpListener, UdpSocket)>,
    gateway: Option<IpAddr>,
    /// The Windows network profile of the default route.
    network_profile: Option<String>,
    profiles: Vec<String>,
    /// The title of a top-level window this test process owns: the stand-in
    /// for the launcher's window, which the sandbox must not see.
    window_title: String,
}

/// A hidden top-level window of this process that lives until the test
/// process exits (a window dies with the thread that created it).
fn parent_window() -> String {
    let title = format!(
        "DodgedSandboxParent-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let (created, wait) = std::sync::mpsc::channel();
    let name = title.clone();
    thread::spawn(move || {
        let wide = |text: &str| text.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let window = unsafe {
            CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide(&name).as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                64,
                64,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        created.send(!window.is_null()).unwrap();
        loop {
            thread::park();
        }
    });
    assert!(wait.recv().unwrap(), "parent window");
    // The probe is meaningful: outside a sandbox the window is found by name.
    let found = unsafe {
        FindWindowW(
            std::ptr::null(),
            title
                .encode_utf16()
                .chain(Some(0))
                .collect::<Vec<u16>>()
                .as_ptr(),
        )
    };
    assert!(!found.is_null(), "parent window is not visible to itself");
    title
}

/// The IPv4 address of the default route interface (no packet is sent).
fn lan_address() -> Option<IpAddr> {
    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    probe.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let ip = probe.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

/// The IPv4 default gateway from `route print`: a LAN host other than this PC.
fn lan_gateway() -> Option<IpAddr> {
    let output = Command::new("route")
        .args(["print", "-4", "0.0.0.0"])
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            (fields.next() == Some("0.0.0.0") && fields.next() == Some("0.0.0.0"))
                .then(|| fields.next()?.parse::<IpAddr>().ok())
                .flatten()
        })
        .find(|ip| !ip.is_loopback() && !ip.is_unspecified())
}
impl Workspace {
    fn new() -> io::Result<Self> {
        let output = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../.work");
        fs::create_dir_all(&output)?;
        let output = fs::canonicalize(output)?;
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = output.join(format!("sandbox-native-{}-{unique}", std::process::id()));
        fs::create_dir(&root)?;
        let executable = root.join("fixture.exe");
        fs::copy(std::env::current_exe()?, &executable)?;
        fs::write(root.join("private.txt"), b"private sibling")?;
        fs::write(root.join("readonly.txt"), b"public fixture")?;
        fs::create_dir_all(root.join("prepared/nested"))?;
        fs::write(root.join("prepared/nested/data.bin"), b"prepared data")?;
        fs::create_dir(root.join("original"))?;
        fs::write(root.join("original/asset.bin"), b"licensed fixture data")?;
        fs::write(root.join("original/neighbor.bin"), b"unlisted original")?;
        fs::write(root.join("inherited.txt"), b"private inherited handle")?;
        let secret = File::open(root.join("inherited.txt"))?;
        unsafe {
            if SetHandleInformation(
                secret.as_raw_handle() as _,
                HANDLE_FLAG_INHERIT,
                HANDLE_FLAG_INHERIT,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(Self {
            root,
            executable,
            secret,
            listener: TcpListener::bind("127.0.0.1:0")?,
            lan: lan_address().and_then(|ip| {
                let udp = UdpSocket::bind((ip, 0)).ok()?;
                udp.set_read_timeout(Some(Duration::from_millis(500)))
                    .ok()?;
                Some((TcpListener::bind((ip, 0)).ok()?, udp))
            }),
            gateway: lan_gateway(),
            network_profile: network_profile(),
            profiles: vec![],
            window_title: parent_window(),
        })
    }

    fn spec(&mut self, label: &str, network: NetworkAccess, hold: bool) -> SandboxSpec {
        let lan = self
            .lan
            .as_ref()
            .map(|(tcp, udp)| (tcp.local_addr().unwrap(), udp.local_addr().unwrap()));
        let save = self.root.join(label);
        fs::create_dir(&save).unwrap();
        fs::create_dir(save.join("temp")).unwrap();
        fs::write(
            save.join("config.txt"),
            format!(
                "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\nno-clipboard\n{}\n{}\n",
                self.root.join("private.txt").display(),
                self.root.join("readonly.txt").display(),
                self.listener.local_addr().unwrap(),
                if hold { "hold" } else { "exit" },
                self.root.join("prepared/nested/data.bin").display(),
                self.root.join("original/asset.bin").display(),
                lan.map_or("-".into(), |(tcp, _)| tcp.to_string()),
                lan.map_or("-".into(), |(_, udp)| udp.to_string()),
                network_label(network),
                self.gateway.map_or("-".into(), |ip| ip.to_string()),
                self.network_profile.as_deref().unwrap_or("-"),
                self.window_title,
            ),
        )
        .unwrap();
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let profile_name = format!("DODGED.Test.{}.{unique}", std::process::id());
        self.profiles.push(profile_name.clone());
        // Even an accidentally writable parent input must be reduced by spawn.
        let mut original = OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.root.join("original/asset.bin"))
            .unwrap();
        original.seek(SeekFrom::End(0)).unwrap();
        SandboxSpec {
            profile_name,
            executable: self.executable.clone(),
            args: vec![
                OsString::from("--exact"),
                OsString::from("sandbox_child"),
                OsString::from("--ignored"),
                OsString::from("--nocapture"),
            ],
            read_only: vec![self.executable.clone(), self.root.join("readonly.txt")],
            data_read_only: vec![self.root.join("prepared")],
            shared_data_read_only: Vec::new(),
            read_inputs: vec![original],
            writable: vec![save.clone()],
            working_directory: save.clone(),
            temp_directory: save.join("temp"),
            network,
            clipboard: false,
            child_processes: 0,
            stdin: None,
            stdout: Some(File::create(self.root.join(format!("{label}-out.txt"))).unwrap()),
            stderr: Some(File::create(self.root.join(format!("{label}-err.txt"))).unwrap()),
        }
    }

    /// Grants the clipboard to `spec` and tells its fixture not to probe it.
    fn allow_clipboard(spec: &mut SandboxSpec) {
        let config = spec.working_directory.join("config.txt");
        let text = fs::read_to_string(&config).unwrap();
        let text = text.replace("\nno-clipboard\n", "\nclipboard\n");
        fs::write(config, text).unwrap();
        spec.clipboard = true;
    }

    fn wait_file(&self, child: &mut SandboxProcess, path: &Path) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !path.exists() {
            assert!(
                child.try_wait().unwrap().is_none(),
                "fixture exited: {}",
                self.logs()
            );
            assert!(
                Instant::now() < deadline,
                "fixture timeout: {}",
                self.logs()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn assert_no_private_handle(&self, child: &SandboxProcess) {
        // Query from the parent: passing a random invalid handle to ReadFile in
        // a strict-handle-checking child can itself terminate that child.
        unsafe {
            let mut duplicate = std::ptr::null_mut();
            if DuplicateHandle(
                child.as_raw_handle() as _,
                self.secret.as_raw_handle() as _,
                GetCurrentProcess(),
                &mut duplicate,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            ) != 0
            {
                let same = CompareObjectHandles(duplicate, self.secret.as_raw_handle() as _) != 0;
                CloseHandle(duplicate);
                assert!(!same, "unlisted private handle was inherited");
            }
        }
    }

    fn logs(&self) -> String {
        fs::read_dir(&self.root)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry.file_name().to_string_lossy().ends_with("-out.txt")
                    || entry.file_name().to_string_lossy().ends_with("-err.txt")
            })
            .map(|entry| fs::read_to_string(entry.path()).unwrap_or_default())
            .collect::<Vec<_>>()
            .join("\n")
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        for name in &self.profiles {
            let _ = dodged_roles::sandbox::delete_profile(name);
        }
        // Only this generated, canonical child of the dedicated test output.
        let output =
            fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../.work")).unwrap();
        if self.root.parent() == Some(output.as_path())
            && self
                .root
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("sandbox-native-")
        {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

/// Runs the held fixture of `label` with `network` through every check: the
/// fixture's own (files, loopback, own LAN address, internet and LAN by the
/// network profile, child processes) and the parent's (Job UI limits, the
/// token's child-process policy, no UDP to the own LAN address, handles and
/// DACLs of the originals).
fn run_network_case(ws: &mut Workspace, label: &str, network: NetworkAccess) {
    let original = ws.root.join("original/asset.bin");
    let original_acl = dacl(&original);
    let directory_acl = dacl(&ws.root.join("original"));
    let mut child = spawn(ws.spec(label, network, true)).unwrap();
    ws.wait_file(&mut child, &ws.root.join(label).join("passed.txt"));
    let ui = child.ui_restrictions().unwrap();
    let expected = JOB_OBJECT_UILIMIT_DESKTOP
        | JOB_OBJECT_UILIMIT_EXITWINDOWS
        | JOB_OBJECT_UILIMIT_HANDLES
        | JOB_OBJECT_UILIMIT_READCLIPBOARD
        | JOB_OBJECT_UILIMIT_WRITECLIPBOARD;
    assert_eq!(ui & expected, expected, "{label}: Job UI limits {ui:#x}");
    assert!(
        child.child_processes_restricted().unwrap(),
        "{label}: child-process policy is not in the token"
    );
    // The Job's CPU time feeds the load shown next to "Остановить игру".
    // Windows counts it in clock ticks, so a short fixture may still show 0.
    let cpu = child.cpu_time().unwrap();
    eprintln!("{label}: CPU time so far {cpu:?}");
    if let Some((_, udp)) = &ws.lan {
        let mut seen = Vec::new();
        let mut buf = [0; 64];
        while let Ok((len, _)) = udp.recv_from(&mut buf) {
            seen.push(String::from_utf8_lossy(&buf[..len]).into_owned());
        }
        eprintln!("{label}: UDP to the own LAN address arrived: {seen:?}");
        assert!(
            seen.is_empty(),
            "{label} reached this PC over UDP: {seen:?}"
        );
    } else {
        eprintln!("no LAN address on this PC: own-address checks skipped");
    }
    assert!(child.try_wait().unwrap().is_none());
    ws.assert_no_private_handle(&child);
    assert_eq!(dacl(&original), original_acl);
    assert_eq!(dacl(&ws.root.join("original")), directory_acl);
    assert_eq!(fs::read(&original).unwrap(), b"licensed fixture data");
    assert!(child.try_wait().unwrap().is_none());
    fs::write(ws.root.join(label).join("stop.txt"), b"stop").unwrap();
    let status = child.wait().unwrap();
    assert!(status.success(), "{status}: {}", ws.logs());
    assert!(ws.root.join(label).join("passed.txt").exists());
    for line in fs::read_to_string(ws.root.join(format!("{label}-out.txt")))
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains("over TCP") || line.contains(" probe"))
    {
        eprintln!("{line}");
    }
}

#[test]
fn native_appcontainer_enforces_files_processes_environment_and_handles() {
    let mut ws = Workspace::new().unwrap();
    std::env::set_var("DODGED_SANDBOX_TEST_SECRET", "must-not-cross");
    for (label, network) in [
        ("offline", NetworkAccess::None),
        ("role", NetworkAccess::InternetClientServer),
    ] {
        run_network_case(&mut ws, label, network);
    }
    assert!(ws.logs().contains("SANDBOX_FIXTURE_OK"));
    std::env::remove_var("DODGED_SANDBOX_TEST_SECRET");
}

/// Each manifest flag gets only its capability (protocol §7.1): without
/// flags a game has no network; `internet` and `lan` open what Windows gives
/// for them on this PC's network profile, and never this PC itself. The
/// other profile is checked by hand (see the L1 report).
#[test]
fn permission_flags_open_only_their_network_on_this_profile() {
    let mut ws = Workspace::new().unwrap();
    eprintln!(
        "network profile of the default route: {}",
        ws.network_profile
            .as_deref()
            .unwrap_or("unknown (LAN verdicts skipped)")
    );
    for (label, internet, lan) in [
        ("no-flags", false, false),
        ("internet", true, false),
        ("lan", false, true),
        ("internet-lan", true, true),
    ] {
        run_network_case(&mut ws, label, NetworkAccess::Game { internet, lan });
    }
}

#[test]
fn clipboard_permission_lifts_only_the_clipboard_limits() {
    let mut ws = Workspace::new().unwrap();
    let mut spec = ws.spec("clipboard", NetworkAccess::None, true);
    Workspace::allow_clipboard(&mut spec);
    let mut child = spawn(spec).unwrap();
    ws.wait_file(&mut child, &ws.root.join("clipboard/passed.txt"));
    let ui = child.ui_restrictions().unwrap();
    assert_eq!(
        ui & (JOB_OBJECT_UILIMIT_READCLIPBOARD | JOB_OBJECT_UILIMIT_WRITECLIPBOARD),
        0,
        "clipboard still limited: {ui:#x}"
    );
    let kept =
        JOB_OBJECT_UILIMIT_DESKTOP | JOB_OBJECT_UILIMIT_EXITWINDOWS | JOB_OBJECT_UILIMIT_HANDLES;
    assert_eq!(
        ui & kept,
        kept,
        "desktop, session and window limits must stay: {ui:#x}"
    );
    assert!(child.child_processes_restricted().unwrap());
    fs::write(ws.root.join("clipboard/stop.txt"), b"stop").unwrap();
    assert!(child.wait().unwrap().success(), "{}", ws.logs());
    for line in ws.logs().lines().filter(|l| l.contains("clipboard probe")) {
        eprintln!("{line}");
    }
}

#[test]
fn concurrent_profiles_preserve_each_others_shared_file_grants() {
    let mut ws = Workspace::new().unwrap();
    let mut a = spawn(ws.spec("a", NetworkAccess::None, true)).unwrap();
    ws.wait_file(&mut a, &ws.root.join("a/passed.txt"));
    let mut b = spawn(ws.spec("b", NetworkAccess::None, true)).unwrap();
    ws.wait_file(&mut b, &ws.root.join("b/passed.txt"));
    drop(a);
    fs::write(ws.root.join("b/check.txt"), b"check").unwrap();
    ws.wait_file(&mut b, &ws.root.join("b/rechecked.txt"));
    fs::write(ws.root.join("b/stop.txt"), b"stop").unwrap();
    assert!(b.wait().unwrap().success(), "{}", ws.logs());
}

#[test]
fn invalid_roots_are_rejected_before_spawn() {
    let mut ws = Workspace::new().unwrap();
    let mut overlapping = ws.spec("overlap", NetworkAccess::None, false);
    overlapping.writable = vec![ws.root.clone()];
    assert!(spawn(overlapping).is_err());
    let mut outside_temp = ws.spec("temp", NetworkAccess::None, false);
    outside_temp.temp_directory = ws.root.clone();
    assert!(spawn(outside_temp).is_err());
    let mut executable_data = ws.spec("data-code-overlap", NetworkAccess::None, false);
    executable_data.data_read_only.push(ws.executable.clone());
    assert!(spawn(executable_data).is_err());
    let mut writable_data = ws.spec("data-write-overlap", NetworkAccess::None, false);
    writable_data
        .data_read_only
        .push(writable_data.working_directory.clone());
    assert!(spawn(writable_data).is_err());
    let mut device_input = ws.spec("device-input", NetworkAccess::None, false);
    device_input.read_inputs = vec![File::open("NUL").unwrap()];
    assert!(spawn(device_input).is_err());
    let linked = ws.root.join("linked.txt");
    fs::hard_link(ws.root.join("readonly.txt"), &linked).unwrap();
    let mut hard_link = ws.spec("hardlink", NetworkAccess::None, false);
    hard_link.read_only.push(linked);
    assert!(spawn(hard_link).is_err());
}

#[test]
fn cancellation_releases_owned_data_and_original_handles() {
    let mut ws = Workspace::new().unwrap();
    let original = ws.root.join("original/asset.bin");
    let original_acl = dacl(&original);
    let spec = ws.spec("cancel", NetworkAccess::None, true);
    let profile = spec.profile_name.clone();
    let mut child = spawn(spec).unwrap();
    ws.wait_file(&mut child, &ws.root.join("cancel/passed.txt"));
    // The directory itself stays leased while the child lives.
    assert!(fs::rename(ws.root.join("prepared"), ws.root.join("moved")).is_err());
    drop(child);
    fs::rename(ws.root.join("prepared"), ws.root.join("moved")).unwrap();
    fs::rename(ws.root.join("moved"), ws.root.join("prepared")).unwrap();
    assert_eq!(dacl(&original), original_acl);
    assert_eq!(fs::read(&original).unwrap(), b"licensed fixture data");
    // The profile lease must be released too, so a cancelled preparation can retry.
    let mut retry = ws.spec("retry", NetworkAccess::None, false);
    retry.profile_name = profile;
    let mut child = spawn(retry).unwrap();
    assert!(child.wait().unwrap().success(), "{}", ws.logs());
}

/// S4: removing a game deletes its AppContainer profile, the folder
/// `%LOCALAPPDATA%\Packages\<profile>` that Windows makes the process's TEMP
/// included; a running profile is not deleted, a missing one is no error.
#[test]
fn deleting_a_profile_removes_its_folder() {
    use dodged_roles::sandbox::delete_profile;
    let mut ws = Workspace::new().unwrap();
    let spec = ws.spec("profile", NetworkAccess::None, true);
    let profile = spec.profile_name.clone();
    let folder = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap())
        .join("Packages")
        .join(&profile);
    let mut child = spawn(spec).unwrap();
    ws.wait_file(&mut child, &ws.root.join("profile/passed.txt"));
    assert!(folder.is_dir(), "{}", folder.display());
    assert!(delete_profile(&profile).is_err(), "deleted while running");
    fs::write(ws.root.join("profile/stop.txt"), b"stop").unwrap();
    assert!(child.wait().unwrap().success(), "{}", ws.logs());
    drop(child);
    delete_profile(&profile).unwrap();
    assert!(!folder.exists(), "{}", folder.display());
    delete_profile(&profile).unwrap();
    assert!(delete_profile("NotOurs.Profile").is_err());
}

/// Item 4: the launch walks the whole tree (links at any depth refuse it) but
/// keeps no file of it open, so a tree of thousands of files starts quickly.
/// The fixture also opens a data file with no sharing (`sandbox_child`).
#[test]
fn a_tree_of_thousands_of_files_launches_quickly() {
    let mut ws = Workspace::new().unwrap();
    // `DODGED_TREE_FILES` measures a tree the size of a real game by hand.
    let files: usize = std::env::var("DODGED_TREE_FILES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(6000);
    for index in 0..files {
        let directory = ws.root.join(format!("prepared/bulk/{:02}", index % 50));
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join(format!("{index}.bin")), b"data").unwrap();
    }
    let spec = ws.spec("bulk", NetworkAccess::None, false);
    let started = Instant::now();
    let mut child = spawn(spec).unwrap();
    let spawned = started.elapsed();
    eprintln!("spawn with {files} data files: {spawned:?}");
    assert!(child.wait().unwrap().success(), "{}", ws.logs());
    assert!(
        spawned < Duration::from_secs(20),
        "slow launch: {spawned:?}"
    );
    drop(child);
    // A link deep in the tree still refuses the launch and is named.
    let link = ws.root.join("prepared/bulk/49/link.bin");
    fs::hard_link(ws.root.join("prepared/bulk/00/0.bin"), &link).unwrap();
    let error = spawn(ws.spec("bulk-link", NetworkAccess::None, false))
        .err()
        .expect("hard link refused");
    assert!(
        dodged_roles::sandbox::linked_entry(&error).is_some(),
        "{error}"
    );
}

/// The game of the family test, inside the sandbox; its mode is the last
/// argument. `parent` starts copies of itself until Windows refuses one,
/// writes `family.txt` (how many started, the error of the refusal) and
/// exits with 7. `child` holds until the test writes `stop.txt`.
#[test]
#[ignore = "invoked only by a_game_and_the_processes_it_starts_share_its_sandbox"]
fn sandbox_family() {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x8;
    if std::env::args().next_back().as_deref() == Some("child") {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !Path::new("stop.txt").exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        return;
    }
    let mut started = 0;
    let refused = loop {
        // Without a console: no conhost.exe, so the Job holds exactly these.
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "sandbox_family", "--ignored", "child"])
            .creation_flags(DETACHED_PROCESS)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        match child {
            Ok(_) if started < 2 * GAME_PROCESSES => started += 1,
            Ok(_) => break None,
            Err(error) => break error.raw_os_error(),
        }
    };
    fs::write("family.txt", format!("{started}\n{refused:?}")).unwrap();
    std::process::exit(7);
}

/// Policy §1: a game (and a preparer) may start processes, at most
/// [`GAME_PROCESSES`] with itself. Every one stays in its Job and its
/// AppContainer; the one past the limit is refused; the game runs while
/// one of them lives, its exit status is that of its first process, and
/// stopping the game ends them all.
#[test]
fn a_game_and_the_processes_it_starts_share_its_sandbox() {
    use windows_sys::Win32::{
        Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
        Security::{GetTokenInformation, TokenIsAppContainer, TOKEN_QUERY},
        System::Threading::{OpenProcessToken, WaitForSingleObject, PROCESS_SYNCHRONIZE},
    };
    /// ERROR_NOT_ENOUGH_QUOTA: the Job's process limit is reached.
    const JOB_FULL: i32 = 1816;
    let mut ws = Workspace::new().unwrap();
    for stop in ["stop.txt", "kill"] {
        let label = if stop == "kill" {
            "family-kill"
        } else {
            "family"
        };
        let mut spec = ws.spec(label, NetworkAccess::None, false);
        spec.args = ["--exact", "sandbox_family", "--ignored", "parent"]
            .map(OsString::from)
            .to_vec();
        spec.child_processes = GAME_PROCESSES;
        let save = spec.working_directory.clone();
        let mut game = spawn(spec).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        while unsafe { WaitForSingleObject(game.as_raw_handle() as _, 0) } == WAIT_TIMEOUT {
            assert!(Instant::now() < deadline, "first process: {}", ws.logs());
            thread::sleep(Duration::from_millis(20));
        }
        let family = fs::read_to_string(save.join("family.txt")).expect("family.txt");
        assert_eq!(
            family,
            format!("{}\nSome({JOB_FULL})", GAME_PROCESSES - 1),
            "started, refused"
        );
        // The first process is gone, the game is not.
        assert!(game.try_wait().unwrap().is_none(), "the game ended early");
        let members = game.processes().unwrap().open(PROCESS_SYNCHRONIZE).unwrap();
        assert_eq!(members.len(), GAME_PROCESSES as usize - 1);
        for (pid, process) in &members {
            let mut token = std::ptr::null_mut();
            let mut inside = 0u32;
            let mut size = 0;
            unsafe {
                assert_ne!(
                    OpenProcessToken(process.as_raw_handle() as _, TOKEN_QUERY, &mut token),
                    0
                );
                let read = GetTokenInformation(
                    token,
                    TokenIsAppContainer,
                    (&mut inside as *mut u32).cast(),
                    4,
                    &mut size,
                );
                CloseHandle(token);
                assert_ne!(read, 0);
            }
            assert_eq!(inside, 1, "process {pid} left the AppContainer");
        }
        if stop == "kill" {
            game.kill().unwrap();
        } else {
            fs::write(save.join("stop.txt"), b"stop").unwrap();
        }
        let status = game.wait().unwrap();
        assert_eq!(game.processes().unwrap().active().unwrap(), 0);
        // A process the Job has terminated no longer counts in it, though
        // Windows may take a moment more to signal its end.
        let wait = if stop == "kill" { 10_000 } else { 0 };
        for (pid, process) in &members {
            let ended = unsafe { WaitForSingleObject(process.as_raw_handle() as _, wait) };
            assert_eq!(ended, WAIT_OBJECT_0, "process {pid} outlived the game");
        }
        if stop != "kill" {
            assert_eq!(status.code(), Some(7), "the status of the first process");
        }
    }
}

fn dacl(path: &Path) -> Vec<u8> {
    let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        let mut size = 0;
        GetFileSecurityW(
            path.as_ptr(),
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            0,
            &mut size,
        );
        assert_ne!(size, 0);
        let mut descriptor = vec![0u8; size as usize];
        assert_ne!(
            GetFileSecurityW(
                path.as_ptr(),
                DACL_SECURITY_INFORMATION,
                descriptor.as_mut_ptr().cast(),
                size,
                &mut size
            ),
            0
        );
        descriptor
    }
}

/// The breakaway probe (2026-11-13), the fact behind `GAME_PROCESSES`: from
/// inside the AppContainer, can a game make a process that leaves its Job or
/// its container through a Windows broker? The fixture runs itself in a
/// "mark" mode through five paths and the mark records, from inside, whether
/// its token is an AppContainer and its integrity level; the parent, from
/// outside, whether the mark is a process of the game's own Job (the mark
/// waits for that answer). The parent runs the probe twice: the network role
/// (`child_processes = 0`: flag set, Job limit 1) and a game (flag dropped,
/// Job limit `GAME_PROCESSES`). Nothing reaches the network or opens a window.
mod escape {
    use dodged_roles::sandbox::{delete_profile, spawn, NetworkAccess, SandboxSpec};
    use std::{
        ffi::OsString,
        fs,
        os::windows::ffi::OsStrExt,
        path::Path,
        ptr::{null, null_mut},
        sync::mpsc,
        thread,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };
    use windows::core::{BSTR, PCWSTR};
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::System::Wmi::{
        IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator, WBEM_GENERIC_FLAG_TYPE,
    };
    use windows::Win32::UI::Shell::IShellDispatch2;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, WAIT_TIMEOUT};
    use windows_sys::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
        TokenIsAppContainer, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, GetCurrentProcess, GetCurrentProcessId, GetProcessId, OpenProcess,
        OpenProcessToken, TerminateProcess, WaitForSingleObject, CREATE_BREAKAWAY_FROM_JOB,
        CREATE_NO_WINDOW, PROCESS_INFORMATION, PROCESS_TERMINATE, STARTUPINFOW,
    };
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
        SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    const PROBE_TEST: &str = "escape::sandbox_breakaway_probe";
    const MARK_TEST: &str = "escape::sandbox_breakaway_mark";
    /// Shell.Application coclass {13709620-C279-11CE-A49E-444553540000}: its
    /// `IShellDispatch2::ShellExecute` runs the target through the shell broker.
    const SHELL_APPLICATION: windows::core::GUID =
        windows::core::GUID::from_u128(0x13709620_c279_11ce_a49e_444553540000);

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    /// The mark: the escaped process reports, from inside, whether it is still
    /// confined, waits until the parent has checked its Job (`<mark>.seen`)
    /// and exits. Its output path is the last argument, so it survives the
    /// libtest filter and every broker's command line.
    #[test]
    #[ignore = "invoked only by the breakaway probe inside the sandbox"]
    fn sandbox_breakaway_mark() {
        let out = std::env::args().next_back().unwrap_or_default();
        let appcontainer = unsafe {
            let mut token = null_mut();
            let mut value = 0u32;
            let mut written = 0u32;
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) != 0 {
                GetTokenInformation(
                    token,
                    TokenIsAppContainer,
                    (&mut value as *mut u32).cast(),
                    4,
                    &mut written,
                );
                CloseHandle(token);
            }
            value == 1
        };
        let integrity = unsafe { integrity_level() };
        let line = format!(
            "appcontainer={} integrity={:#x} pid={}",
            u8::from(appcontainer),
            integrity,
            unsafe { GetCurrentProcessId() },
        );
        // Whole or not at all: the parent reads it as soon as it appears.
        let partial = format!("{out}.part");
        let _ = fs::write(&partial, line.as_bytes());
        let _ = fs::rename(&partial, &out);
        let seen = format!("{out}.seen");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !Path::new(&seen).exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(25));
        }
    }

    unsafe fn integrity_level() -> u32 {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return 0;
        }
        let mut len = 0u32;
        GetTokenInformation(token, TokenIntegrityLevel, null_mut(), 0, &mut len);
        let mut buffer = vec![0u8; len as usize];
        let got = GetTokenInformation(
            token,
            TokenIntegrityLevel,
            buffer.as_mut_ptr().cast(),
            len,
            &mut len,
        );
        CloseHandle(token);
        if got == 0 {
            return 0;
        }
        let label = &*(buffer.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let sid = label.Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        if count == 0 {
            return 0;
        }
        *GetSidSubAuthority(sid, (count - 1) as u32)
    }

    /// Inside the sandbox: try each path to start the mark, record the outcome,
    /// read the mark it may have written, and leave nothing running.
    #[test]
    #[ignore = "invoked only by the parent probe inside the sandbox"]
    fn sandbox_breakaway_probe() {
        let exe = std::env::current_exe().unwrap();
        let dir = std::env::current_dir().unwrap();
        let mut report = String::new();
        for tag in ["direct", "breakaway", "wmi", "shell-com", "shellexecuteex"] {
            report.push_str(&run_path(tag, &exe, &dir));
            report.push('\n');
        }
        print!("{report}");
        fs::write(dir.join("escape-results.txt"), report.as_bytes()).unwrap();
        fs::write(dir.join("escape-done.txt"), b"done").unwrap();
    }

    fn run_path(tag: &str, exe: &Path, dir: &Path) -> String {
        let mark = dir.join(format!("mark-{tag}.txt"));
        let _ = fs::remove_file(&mark);
        let markargs = format!(
            "--exact --ignored --nocapture {MARK_TEST} \"{}\"",
            mark.display()
        );
        let cmdline = format!("\"{}\" {markargs}", exe.display());
        let (create, handle, pid) = match tag {
            "direct" => unsafe { create_process(&cmdline, 0) },
            "breakaway" => unsafe { create_process(&cmdline, CREATE_BREAKAWAY_FROM_JOB) },
            "wmi" => {
                let line = cmdline.clone();
                (
                    broker("wmi", move || unsafe { wmi_create(&line) }),
                    None,
                    None,
                )
            }
            "shell-com" => {
                let (exe, args) = (exe.to_path_buf(), markargs.clone());
                (
                    broker("shell-com", move || unsafe { shell_com(&exe, &args) }),
                    None,
                    None,
                )
            }
            "shellexecuteex" => {
                let (exe, args) = (exe.to_path_buf(), markargs.clone());
                (
                    broker("shellexecuteex", move || unsafe {
                        shell_execute_ex(&exe, &args)
                    }),
                    None,
                    None,
                )
            }
            _ => unreachable!(),
        };
        // Only wait for a mark when a process may actually be starting.
        let may_run = handle.is_some() || create.starts_with("ok");
        let status = if may_run {
            let deadline = Instant::now() + Duration::from_millis(1500);
            while !mark.exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(25));
            }
            fs::read_to_string(&mark)
                .ok()
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "absent".to_owned())
        } else {
            "absent".to_owned()
        };
        // The parent's answer: whether the mark is in the game's Job.
        let status = if status == "absent" {
            status
        } else {
            let seen = dir.join(format!("mark-{tag}.txt.seen"));
            let deadline = Instant::now() + Duration::from_secs(10);
            while !seen.exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(25));
            }
            let answer = fs::read_to_string(&seen).unwrap_or_else(|_| "game-job=?".into());
            format!("{status} {}", answer.trim())
        };
        // Leave nothing running: the create handle, its pid, and the pid the
        // mark reported (the broker paths return no handle).
        unsafe {
            if let Some(handle) = handle {
                if WaitForSingleObject(handle, 0) == WAIT_TIMEOUT {
                    TerminateProcess(handle, 1);
                    WaitForSingleObject(handle, 2000);
                }
                CloseHandle(handle);
            }
            if let Some(pid) = pid {
                kill_pid(pid);
            }
            if let Some(pid) = status
                .split_whitespace()
                .find_map(|f| f.strip_prefix("pid="))
                .and_then(|p| p.parse::<u32>().ok())
            {
                kill_pid(pid);
            }
        }
        format!("{tag}: create={create}; mark={status}")
    }

    /// Runs a broker call on its own thread, bounded at 6 s. An AppContainer
    /// that cannot reach the broker either is denied at once or blocks on the
    /// RPC; the bound keeps the probe finite. A thread still blocked is
    /// abandoned and dies when the Job is torn down.
    fn broker(label: &str, call: impl FnOnce() -> String + Send + 'static) -> String {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = tx.send(call());
        });
        match rx.recv_timeout(Duration::from_secs(6)) {
            Ok(outcome) => outcome,
            Err(_) => format!("err timeout (>6s; {label} broker unreachable or blocked)"),
        }
    }

    unsafe fn kill_pid(pid: u32) {
        if pid == 0 {
            return;
        }
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !handle.is_null() {
            TerminateProcess(handle, 1);
            CloseHandle(handle);
        }
    }

    unsafe fn create_process(
        cmdline: &str,
        extra_flags: u32,
    ) -> (String, Option<HANDLE>, Option<u32>) {
        let mut command = wide(cmdline);
        let mut startup: STARTUPINFOW = std::mem::zeroed();
        startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut info: PROCESS_INFORMATION = std::mem::zeroed();
        let ok = CreateProcessW(
            null(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW | extra_flags,
            null(),
            null(),
            &startup,
            &mut info,
        );
        if ok == 0 {
            return (format!("err {:#x}", GetLastError()), None, None);
        }
        CloseHandle(info.hThread);
        (
            format!("ok pid={}", info.dwProcessId),
            Some(info.hProcess),
            Some(info.dwProcessId),
        )
    }

    /// `ShellExecuteExW` of the same EXE. `SEE_MASK_FLAG_NO_UI` stops it putting
    /// up a modal error box (which would block, the sandbox having no desktop);
    /// the pid for cleanup comes from the mark the started process writes.
    unsafe fn shell_execute_ex(exe: &Path, params: &str) -> String {
        let file: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
        let params = wide(params);
        let verb = wide("open");
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = SW_HIDE;
        let ok = ShellExecuteExW(&mut info);
        if ok == 0 {
            return format!("err {:#x}", GetLastError());
        }
        let pid = if info.hProcess.is_null() {
            0
        } else {
            let pid = GetProcessId(info.hProcess);
            CloseHandle(info.hProcess);
            pid
        };
        format!("ok pid={pid}")
    }

    /// COM path 1: WMI `Win32_Process.Create` through `IWbemServices`, the
    /// classic out-of-process broker (WmiPrvSE runs as SYSTEM, outside any Job).
    unsafe fn wmi_create(cmdline: &str) -> String {
        let co = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uninit = co.is_ok();
        if co.is_err() && co != RPC_E_CHANGED_MODE {
            return format!("err CoInitializeEx {:#010x}", co.0 as u32);
        }
        let result = (|| -> windows::core::Result<()> {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
            let services: IWbemServices = locator.ConnectServer(
                &BSTR::from("ROOT\\CIMV2"),
                &BSTR::new(),
                &BSTR::new(),
                &BSTR::new(),
                0,
                &BSTR::new(),
                None,
            )?;
            CoSetProxyBlanket(
                &services,
                10, // RPC_C_AUTHN_WINNT
                0,  // RPC_C_AUTHZ_NONE
                PCWSTR::null(),
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )?;
            let mut class: Option<IWbemClassObject> = None;
            services.GetObject(
                &BSTR::from("Win32_Process"),
                WBEM_GENERIC_FLAG_TYPE(0),
                None,
                Some(&mut class),
                None,
            )?;
            let class = class.ok_or_else(windows::core::Error::empty)?;
            let mut in_sig: Option<IWbemClassObject> = None;
            class.GetMethod(PCWSTR(wide("Create").as_ptr()), 0, &mut in_sig, &mut None)?;
            let in_sig = in_sig.ok_or_else(windows::core::Error::empty)?;
            let in_params = in_sig.SpawnInstance(0)?;
            let value = VARIANT::from(cmdline);
            in_params.Put(PCWSTR(wide("CommandLine").as_ptr()), 0, &value, 0)?;
            services.ExecMethod(
                &BSTR::from("Win32_Process"),
                &BSTR::from("Create"),
                WBEM_GENERIC_FLAG_TYPE(0),
                None,
                &in_params,
                None,
                None,
            )
        })();
        if uninit {
            CoUninitialize();
        }
        match result {
            Ok(()) => "ok (ExecMethod accepted)".to_owned(),
            Err(e) => format!("err {:#010x}", e.code().0 as u32),
        }
    }

    /// COM path 2: the shell broker via `Shell.Application`'s
    /// `IShellDispatch2::ShellExecute`, which asks Explorer to start the target.
    unsafe fn shell_com(exe: &Path, params: &str) -> String {
        let co = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uninit = co.is_ok();
        if co.is_err() && co != RPC_E_CHANGED_MODE {
            return format!("err CoInitializeEx {:#010x}", co.0 as u32);
        }
        let result = (|| -> windows::core::Result<()> {
            let shell: IShellDispatch2 =
                CoCreateInstance(&SHELL_APPLICATION, None, CLSCTX_INPROC_SERVER)?;
            shell.ShellExecute(
                &BSTR::from(exe.to_string_lossy().as_ref()),
                &VARIANT::from(params),
                &VARIANT::default(),
                &VARIANT::from("open"),
                &VARIANT::default(),
            )
        })();
        if uninit {
            CoUninitialize();
        }
        match result {
            Ok(()) => "ok (ShellExecute accepted)".to_owned(),
            Err(e) => format!("err {:#010x}", e.code().0 as u32),
        }
    }

    /// Spawns the probe once with a given child-process setting and returns the
    /// five result lines it wrote. Cleans up the profile and the work tree.
    fn run_probe(child_processes: u32) -> String {
        let work =
            fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../.work")).unwrap();
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = work.join(format!(
            "escape-{}-{unique}-{child_processes}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        let exe = root.join("fixture.exe");
        fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        let save = root.join("save");
        let temp = save.join("temp");
        fs::create_dir_all(&temp).unwrap();
        let profile = format!("DODGED.Test.Escape.{}.{unique}", std::process::id());
        let spec = SandboxSpec {
            profile_name: profile.clone(),
            executable: exe.clone(),
            args: vec![
                OsString::from("--exact"),
                OsString::from(PROBE_TEST),
                OsString::from("--ignored"),
                OsString::from("--nocapture"),
            ],
            read_only: vec![exe],
            data_read_only: Vec::new(),
            shared_data_read_only: Vec::new(),
            read_inputs: Vec::new(),
            writable: vec![save.clone()],
            working_directory: save.clone(),
            temp_directory: temp,
            network: NetworkAccess::None,
            clipboard: false,
            child_processes,
            stdin: None,
            stdout: Some(fs::File::create(root.join("out.txt")).unwrap()),
            stderr: Some(fs::File::create(root.join("err.txt")).unwrap()),
        };
        let mut child = spawn(spec).unwrap();
        let game = child.processes().unwrap();
        let done = save.join("escape-done.txt");
        let deadline = Instant::now() + Duration::from_secs(90);
        while !done.exists() {
            answer_marks(&save, &game);
            if let Some(status) = child.try_wait().unwrap() {
                panic!(
                    "probe exited early ({status}): {}",
                    fs::read_to_string(root.join("err.txt")).unwrap_or_default()
                );
            }
            assert!(Instant::now() < deadline, "probe timed out");
            thread::sleep(Duration::from_millis(25));
        }
        let results = fs::read_to_string(save.join("escape-results.txt")).unwrap_or_default();
        // Belt and suspenders: terminate any process a mark reported, in case a
        // broker made one outside the Job the drop below kills.
        cleanup_marks(&save);
        drop(child);
        let _ = delete_profile(&profile);
        let _ = fs::remove_dir_all(&root);
        results
    }

    /// For every mark that has appeared and is not answered yet: whether its
    /// process is in the game's own Job, written to `<mark>.seen`.
    fn answer_marks(save: &Path, game: &dodged_roles::sandbox::JobProcesses) {
        let Ok(entries) = fs::read_dir(save) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let seen = save.join(format!("{name}.seen"));
            if !name.starts_with("mark-") || !name.ends_with(".txt") || seen.exists() {
                continue;
            }
            let Some(pid) = fs::read_to_string(entry.path()).ok().and_then(|t| {
                t.split_whitespace()
                    .find_map(|f| f.strip_prefix("pid="))
                    .and_then(|p| p.parse::<u32>().ok())
            }) else {
                continue;
            };
            let inside = game
                .open(0)
                .map(|members| members.iter().any(|(member, _)| *member == pid));
            let answer = match inside {
                Ok(true) => "game-job=1",
                Ok(false) => "game-job=0",
                Err(_) => "game-job=?",
            };
            fs::write(seen, answer).unwrap();
        }
    }

    fn cleanup_marks(save: &Path) {
        let Ok(entries) = fs::read_dir(save) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("mark-") || !name.ends_with(".txt") {
                continue;
            }
            if let Some(pid) = fs::read_to_string(entry.path()).ok().and_then(|t| {
                t.split_whitespace()
                    .find_map(|f| f.strip_prefix("pid="))
                    .and_then(|p| p.parse::<u32>().ok())
            }) {
                unsafe { kill_pid(pid) };
            }
        }
    }

    /// Both settings, as facts. The network role (`child_processes = 0`): no
    /// path starts any process. A game (flag dropped, Job limit
    /// `GAME_PROCESSES`): WMI and `CREATE_BREAKAWAY_FROM_JOB` are refused and
    /// start nothing, and every mark that started is in the game's own Job
    /// (`game-job=1`) and in the container (`appcontainer=1`) — the invariant
    /// that spares the launcher a hunt for the game's SID outside the Job.
    /// The lines are printed for the report.
    #[test]
    #[ignore = "spawns real processes through Windows brokers (WMI, Shell.Application) under two Job settings; manual probe, see the 2026-11-13 report"]
    fn child_creation_paths_stay_in_the_job_and_container() {
        let default = run_probe(0);
        eprintln!("--- child_processes=0 (network role) ---\n{default}");
        assert_eq!(default.lines().count(), 5, "{default}");
        assert!(
            default.lines().all(|line| line.ends_with("mark=absent")),
            "the network role started a process:\n{default}"
        );

        let limit = super::GAME_PROCESSES;
        let game = run_probe(limit);
        eprintln!("--- child_processes={limit} (game) ---\n{game}");
        assert_eq!(game.lines().count(), 5, "{game}");
        for refused in ["breakaway: create=err", "wmi: create=err"] {
            let line = game.lines().find(|line| line.starts_with(refused));
            assert!(
                line.is_some_and(|line| line.ends_with("mark=absent")),
                "{refused}…mark=absent:\n{game}"
            );
        }
        for line in game.lines().filter(|line| !line.ends_with("mark=absent")) {
            assert!(
                line.contains("appcontainer=1") && line.ends_with("game-job=1"),
                "a process left the game's Job or container:\n{game}"
            );
        }
    }
}
