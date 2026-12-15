//! Links `dodged://<network>/<GameKey>` (protocol §2, policy §9) and the
//! command line they arrive on.
//!
//! A link is untrusted input: any web page or program can start one. A link
//! of a record only opens its page in the window — a read. It never
//! installs, buys, launches, subscribes or changes a setting. The invitation
//! `…/invite/<account id>` of earlier versions is no link any more.
//!
//! - [`CommandLine::parse`] is the one reader of a process's arguments. An
//!   argument that begins with `dodged:` makes the process a link launch,
//!   and every other argument is ignored: a link that breaks out of the
//!   quotes of the registered command cannot add `--role=net` or an argument
//!   of the updater.
//! - [`Pending`] keeps the link until the window asks for it, once
//!   ([`link_take`]). It is never written to disk.
//! - [`register`] writes the scheme for this user of Windows.

use crate::registry;
use dodged_sdk_proto::ids::GameKey;
use serde::Serialize;
use std::ffi::OsStr;
use std::path::Path;
use std::sync::Mutex;
use tauri::Manager;

const SCHEME: &str = "dodged:";
/// This process is the network role.
const NET_ROLE_ARG: &str = "--role=net";
/// The new process waits for the old one: `--dodged-after-update=<pid>`.
pub const AFTER_UPDATE_ARG: &str = "--dodged-after-update=";
/// The previous version's EXE, started by hand from its version folder with
/// this argument, switches back to itself. Nothing produces the argument:
/// the interface has «Вернуть прежнюю версию», and a version that fails two
/// starts comes back by itself.
const ROLLBACK_ARG: &str = "--rollback";
/// The start with Windows (`autostart`): the window stays hidden in the tray.
const BACKGROUND_ARG: &str = "--background";
/// Asks to remove the installed launcher (`setup`).
const UNINSTALL_ARG: &str = "--uninstall";
/// This copy runs where it lies and does not install itself (`setup`).
const PORTABLE_ARG: &str = "--portable";
/// Sent by a newer copy that installs itself (`setup`) to the running
/// launcher: it exits unless a game runs, and the newer file takes its place.
pub const REPLACE_ARG: &str = "--replace";
/// One-shot elevated helper invoked via UAC by `setup` to create
/// `C:\Program Files\DODGED` (+ `library\`) and grant Modify access to the
/// installing user's SID, then exit immediately.
pub const PREPARE_PROGRAM_FILES_ARG: &str = "--prepare-program-files=";
/// One-shot elevated helper invoked via UAC by `nvidia_profile` to set the
/// NVIDIA driver large shader heap bit (`0x001A_BC0F |= 0x4000_0000`) for
/// validated game `.exe` basenames, then exit immediately.
pub const NVIDIA_SHADER_HEAP_ARG: &str = "--nvidia-shader-heap=";
/// Where the scheme is registered, under `HKEY_CURRENT_USER`.
pub const CLASS_KEY: &str = r"Software\Classes\dodged";

/// What a link asks the window for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Link {
    /// Open the page of this record.
    Record(GameKey),
}

/// What the arguments of a process ask for.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CommandLine {
    /// The link the process was started with.
    pub link: Option<Link>,
    pub net_role: bool,
    /// The process to wait for after «Перезапустить».
    pub after_update: Option<u32>,
    pub rollback: bool,
    /// Started with Windows: no window, only the tray icon.
    pub background: bool,
    pub uninstall: bool,
    pub portable: bool,
    /// A newer copy asks this one to make way (`REPLACE_ARG`).
    pub replace: bool,
    /// Elevated one-shot setup helper target SID (`PREPARE_PROGRAM_FILES_ARG`).
    pub prepare_program_files: Option<String>,
    /// Elevated one-shot NVIDIA shader heap helper target `.exe` basenames
    /// (`NVIDIA_SHADER_HEAP_ARG`).
    pub nvidia_shader_heap: Option<Vec<String>>,
}

impl CommandLine {
    /// `args` without the name of the program. `network` is the network id
    /// of this launcher; it is asked only when there is a link.
    pub fn parse<A: AsRef<OsStr>>(
        args: impl IntoIterator<Item = A>,
        network: impl FnOnce() -> i32,
    ) -> Self {
        // Lossy: an argument that is not Unicode stays an argument, so it
        // cannot hide the scheme; its replacement characters fit no rule.
        let args: Vec<String> = args
            .into_iter()
            .map(|arg| arg.as_ref().to_string_lossy().into_owned())
            .collect();
        let scheme = |arg: &&String| {
            arg.get(..SCHEME.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(SCHEME))
        };
        if let Some(link) = args.iter().find(scheme) {
            return Self {
                link: accepted(&link[SCHEME.len()..], network()),
                ..Self::default()
            };
        }
        Self {
            link: None,
            net_role: args.iter().any(|arg| arg == NET_ROLE_ARG),
            after_update: args
                .iter()
                .find_map(|arg| arg.strip_prefix(AFTER_UPDATE_ARG)?.parse().ok()),
            rollback: args.iter().any(|arg| arg == ROLLBACK_ARG),
            background: args.iter().any(|arg| arg == BACKGROUND_ARG),
            uninstall: args.iter().any(|arg| arg == UNINSTALL_ARG),
            portable: args.iter().any(|arg| arg == PORTABLE_ARG),
            replace: args.iter().any(|arg| arg == REPLACE_ARG),
            prepare_program_files: args.iter().find_map(|arg| {
                let sid = arg.strip_prefix(PREPARE_PROGRAM_FILES_ARG)?;
                is_user_sid(sid).then(|| sid.to_owned())
            }),
            nvidia_shader_heap: args.iter().find_map(|arg| {
                let list = arg.strip_prefix(NVIDIA_SHADER_HEAP_ARG)?;
                parse_nvidia_shader_heap_list(list)
            }),
        }
    }
}

/// Validates a Windows user SID (`S-1-5-21-...`) passed to the elevated helper.
fn is_user_sid(sid: &str) -> bool {
    sid.starts_with("S-1-5-21-")
        && sid.len() <= 128
        && sid
            .bytes()
            .skip("S-1-5-21-".len())
            .all(|b| b.is_ascii_digit() || b == b'-')
}

/// Parses a comma-separated list of 1..=[`dodged_package::MAX_NVIDIA_SHADER_HEAP`]
/// safe `.exe` basenames passed to `--nvidia-shader-heap=`.
fn parse_nvidia_shader_heap_list(list: &str) -> Option<Vec<String>> {
    if list.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for item in list.split(',') {
        if !dodged_package::is_safe_exe_basename(item) {
            return None;
        }
        if seen.insert(item.to_ascii_lowercase()) {
            out.push(item.to_owned());
        }
    }
    (!out.is_empty() && out.len() <= dodged_package::MAX_NVIDIA_SHADER_HEAP).then_some(out)
}

/// A link without its scheme: exactly `//<network>/<64 hex digits>` (a
/// record). Another network, the reserved `friend` form, the invitation of
/// earlier versions, a longer path, a query or any other character — nothing.
fn accepted(link: &str, network: i32) -> Option<Link> {
    let path = link.strip_prefix(&format!("//{network}/"))?;
    GameKey::from_hex(path).map(Link::Record)
}

/// The link the window has not asked for yet.
#[derive(Default)]
pub struct Pending(Mutex<Option<Link>>);

impl Pending {
    /// A newer link replaces one that still waits.
    pub fn put(&self, link: Link) {
        if let Ok(mut pending) = self.0.lock() {
            *pending = Some(link);
        }
    }

    pub fn take(&self) -> Option<Link> {
        self.0.lock().ok()?.take()
    }

    /// The arguments of a second process, as the running one gets them (with
    /// the name of the program): only a link is taken from them. True — a
    /// link waits for the window.
    pub fn second_instance(&self, args: &[String], network: i32) -> bool {
        let link = CommandLine::parse(args.iter().skip(1), || network).link;
        link.map(|link| self.put(link)).is_some()
    }
}

/// The window asks for the link, once: the `GameKey` of its record.
#[tauri::command]
pub fn link_take(pending: tauri::State<'_, Pending>) -> Option<Link> {
    pending.take()
}

/// Tells the window of a running launcher that a link waits: a fixed local
/// event without data, the window then calls [`link_take`].
pub fn announce(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.eval("window.dispatchEvent(new Event('dodged-link'));");
    }
}

/// Registers the scheme for this user: `installed` — the EXE of a launcher
/// that runs from the per-user install folder; any other copy registers
/// nothing. `class` is the key of the scheme under `HKEY_CURRENT_USER`
/// ([`CLASS_KEY`]). A value is written only when it differs; returns how
/// many were written.
pub fn register(class: &str, installed: Option<&Path>) -> std::io::Result<usize> {
    let Some(exe) = installed else {
        return Ok(0);
    };
    let values = [
        (class.to_owned(), "", "URL:DODGED".to_owned()),
        (class.to_owned(), "URL Protocol", String::new()),
        (
            format!(r"{class}\shell\open\command"),
            "",
            format!("\"{}\" \"%1\"", exe.display()),
        ),
    ];
    let mut written = 0;
    for (key, name, value) in values {
        if registry::read(&key, name).as_deref() != Some(value.as_str()) {
            registry::write(&key, name, &value)?;
            written += 1;
        }
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NETWORK: i32 = -3;

    fn key() -> GameKey {
        GameKey([0xa5; 32])
    }

    fn link() -> String {
        dodged_sdk_proto::ids::link(NETWORK, &key())
    }

    fn parse(args: &[&str]) -> CommandLine {
        CommandLine::parse(args, || NETWORK)
    }

    fn opens(key: GameKey) -> CommandLine {
        CommandLine {
            link: Some(Link::Record(key)),
            ..CommandLine::default()
        }
    }

    /// The invitation of earlier versions opens nothing, in any form; as
    /// JSON the window reads one shape.
    #[test]
    fn an_invitation_of_earlier_versions_is_no_link() {
        let hex = hex::encode([0xab; 32]);
        for old in [
            format!("dodged://{NETWORK}/invite/{hex}"),
            format!("DODGED://{NETWORK}/INVITE/{hex}"),
            format!("dodged://{NETWORK}/invite/{hex}/"),
        ] {
            assert_eq!(parse(&["--role=net", &old, "--rollback"]), CommandLine::default(), "{old}");
        }
        let json = serde_json::to_value(Link::Record(key())).unwrap();
        assert_eq!(json, serde_json::json!({ "record": key().to_hex() }));
    }

    #[test]
    fn a_link_is_the_whole_command_line() {
        let link = link();
        assert_eq!(parse(&[&link]), opens(key()));
        // The scheme in any case, the digits in any case.
        let mixed = link.replace("dodged", "DODGED").replace('a', "A");
        assert_eq!(parse(&[&mixed]), opens(key()));
        // Every other argument is ignored, before the link and after it.
        let smuggled = [
            "--role=net",
            "--rollback",
            "--background",
            "--uninstall",
            "--portable",
            "--dodged-after-update=4",
            &link,
            "--role=net",
            "--rollback",
            "--background",
            "--uninstall",
            "--portable",
            "--dodged-after-update=4",
        ];
        assert_eq!(parse(&smuggled), opens(key()));
        // So are the arguments next to a link that is not accepted, and the
        // links after the first one.
        let other = link.replace("//-3/", "//-239/");
        assert_eq!(
            parse(&["--role=net", &other, "--rollback", &link]),
            CommandLine::default()
        );
    }

    #[test]
    fn a_link_that_is_not_exactly_a_record_of_this_network_is_dropped() {
        let (link, hex) = (link(), key().to_hex());
        let dropped = [
            // Another network, and other spellings of this one.
            format!("dodged://-239/{hex}"),
            format!("dodged://3/{hex}"),
            format!("dodged://-03/{hex}"),
            format!("dodged:// -3/{hex}"),
            // 63 and 65 digits, not a digit.
            format!("dodged://-3/{}", &hex[1..]),
            format!("dodged://-3/{hex}a"),
            format!("dodged://-3/{}g", &hex[1..]),
            // A longer path, a query, a fragment.
            format!("{link}/"),
            format!("{link}/install"),
            format!("{link}?buy=1"),
            format!("{link}#buy"),
            // The reserved form of a friend code.
            "dodged://-3/friend/ABCD-EFGH".to_owned(),
            format!("dodged://-3/friend/{hex}"),
            // Quotes and spaces of a command line that was broken out of.
            format!("{link}\" --role=net \""),
            format!("{link} --rollback"),
            format!("{link}\""),
            format!("{link}\u{fffd}"),
            // Not the form of the protocol at all.
            format!("dodged:{hex}"),
            format!("dodged:/-3/{hex}"),
            "dodged:".to_owned(),
            "DODGED://".to_owned(),
        ];
        for bad in dropped {
            // A link launch all the same: the launcher simply opens.
            assert_eq!(
                parse(&["--role=net", &bad, "--rollback"]),
                CommandLine::default(),
                "{bad}"
            );
        }
    }

    #[test]
    fn without_a_link_the_arguments_work_as_before() {
        assert_eq!(parse(&[]), CommandLine::default());
        let net = parse(&["--role=net"]);
        assert!(net.net_role && !net.rollback && net.after_update.is_none());
        assert_eq!(
            parse(&["--dodged-after-update=4242"]).after_update,
            Some(4242)
        );
        assert_eq!(parse(&["--dodged-after-update=x"]).after_update, None);
        assert!(parse(&["--rollback"]).rollback);
        // The start with Windows asks for the tray alone.
        assert!(parse(&["--background"]).background);
        assert!(!parse(&["--rollback"]).background);
        // The removal and the copy that does not install itself.
        assert!(parse(&["--uninstall"]).uninstall && parse(&["--portable"]).portable);
        assert!(parse(&["--replace"]).replace && !parse(&["--portable"]).replace);
        assert!(!parse(&["--background"]).uninstall && !parse(&["--background"]).portable);
        // A link is an argument that begins with the scheme, not one that
        // has it inside. (The registered command puts the link first in its
        // argument, whatever the link breaks afterwards.)
        for inside in [format!("--open={}", link()), format!("\"{}\"", link())] {
            assert_eq!(
                parse(&[&inside, "--rollback"]),
                CommandLine {
                    rollback: true,
                    ..CommandLine::default()
                }
            );
        }
        // The network is not asked for without a link.
        CommandLine::parse(["--role=net"], || panic!("no link"));
    }

    #[test]
    fn a_pending_link_is_given_once() {
        let pending = Pending::default();
        assert_eq!(pending.take(), None);
        pending.put(Link::Record(key()));
        assert_eq!(pending.take(), Some(Link::Record(key())));
        assert_eq!(pending.take(), None);
        // A newer link replaces one that still waits.
        pending.put(Link::Record(GameKey([1; 32])));
        pending.put(Link::Record(key()));
        assert_eq!(pending.take(), Some(Link::Record(key())));
        assert_eq!(pending.take(), None);
    }

    #[test]
    fn a_second_process_hands_over_only_its_link() {
        let pending = Pending::default();
        let args = |args: &[&str]| args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        let exe = r"C:\Users\u\AppData\Local\Programs\DODGED\dodged.exe";
        // No link: the window is only shown.
        assert!(!pending.second_instance(&args(&[exe, "--rollback"]), NETWORK));
        assert!(!pending.second_instance(&args(&[]), NETWORK));
        let other = link().replace("//-3/", "//-239/");
        assert!(!pending.second_instance(&args(&[exe, &other]), NETWORK));
        assert_eq!(pending.take(), None);
        // A link: the other arguments mean nothing.
        let with_link = args(&[exe, "--role=net", &link(), "--rollback"]);
        assert!(pending.second_instance(&with_link, NETWORK));
        assert_eq!(pending.take(), Some(Link::Record(key())));
        assert_eq!(pending.take(), None);
    }

    /// A key of this test under `HKCU\Software\Classes`, removed at the end.
    struct TestClass(String);

    impl Drop for TestClass {
        fn drop(&mut self) {
            registry::remove_tree(&self.0);
        }
    }

    #[test]
    fn the_scheme_is_registered_once_and_repaired() -> std::io::Result<()> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let class = TestClass(format!(
            r"Software\Classes\dodged-test-{}-{nanos}",
            std::process::id()
        ));
        let class_key = class.0.as_str();
        let command_key = format!(r"{class_key}\shell\open\command");
        let exe = Path::new(r"C:\Users\u\AppData\Local\Programs\DODGED\dodged.exe");
        let command = r#""C:\Users\u\AppData\Local\Programs\DODGED\dodged.exe" "%1""#;

        // A copy outside the install folder registers nothing.
        assert_eq!(register(class_key, None)?, 0);
        assert_eq!(registry::read(class_key, ""), None);

        assert_eq!(register(class_key, Some(exe))?, 3);
        assert_eq!(registry::read(class_key, "").as_deref(), Some("URL:DODGED"));
        assert_eq!(
            registry::read(class_key, "URL Protocol").as_deref(),
            Some("")
        );
        assert_eq!(registry::read(&command_key, "").as_deref(), Some(command));
        // Nothing differs: nothing is written.
        assert_eq!(register(class_key, Some(exe))?, 0);

        // A command another program wrote is put back, and it alone.
        registry::write(&command_key, "", r#""C:\other.exe" "%1" --role=net"#)?;
        assert_eq!(register(class_key, Some(exe))?, 1);
        assert_eq!(registry::read(&command_key, "").as_deref(), Some(command));
        assert_eq!(register(class_key, Some(exe))?, 0);

        // The test leaves nothing behind.
        let name = class.0.clone();
        drop(class);
        assert_eq!(registry::read(&name, ""), None);
        assert_eq!(registry::read(&command_key, ""), None);
        Ok(())
    }

    #[test]
    fn nvidia_shader_heap_arg_is_strictly_validated_and_ignored_on_links() {
        let parsed = CommandLine::parse(["--nvidia-shader-heap=larp.exe,Game-1.exe"], || NETWORK);
        assert_eq!(
            parsed.nvidia_shader_heap,
            Some(vec!["larp.exe".to_owned(), "Game-1.exe".to_owned()])
        );
        for bad in [
            "--nvidia-shader-heap=",
            "--nvidia-shader-heap=bin/larp.exe",
            "--nvidia-shader-heap=..\\larp.exe",
            "--nvidia-shader-heap=larp.dll",
            "--nvidia-shader-heap=a b.exe",
            "--nvidia-shader-heap=a.exe,b.exe,c.exe,d.exe,e.exe",
        ] {
            assert_eq!(
                CommandLine::parse([bad], || NETWORK).nvidia_shader_heap,
                None,
                "accepted {bad}"
            );
        }
        let with_link = CommandLine::parse([&link(), "--nvidia-shader-heap=larp.exe"], || NETWORK);
        assert_eq!(with_link.link, Some(Link::Record(key())));
        assert_eq!(with_link.nvidia_shader_heap, None);
    }
}
