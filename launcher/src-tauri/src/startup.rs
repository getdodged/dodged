//! Startup can fail before a WebView exists, so release builds need a native error surface.

use windows_sys::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_ICONERROR, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_YESNO,
    MESSAGEBOX_RESULT, MESSAGEBOX_STYLE,
};

const MAX_DETAIL_CHARS: usize = 1600;

fn error_message(details: &str) -> String {
    let bounded: String = details
        .chars()
        .filter(|character| !character.is_control() || *character == '\n')
        .take(MAX_DETAIL_CHARS)
        .collect();
    let details = bounded.trim();
    if details.is_empty() {
        "Не удалось открыть DODGED. Перезапустите приложение.".to_owned()
    } else {
        format!("Не удалось открыть DODGED.\n\n{details}")
    }
}

/// The one native window of the start: `text` under the title DODGED.
fn message(text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let text: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let title: Vec<u16> = "DODGED".encode_utf16().chain(Some(0)).collect();
    // No WebView, wallet, elevation or filesystem operation is needed to show it.
    // SAFETY: NUL-terminated strings that live through the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            style | MB_SETFOREGROUND,
        )
    }
}

pub fn report_error(details: &str) {
    message(&error_message(details), MB_OK | MB_ICONERROR);
}

const MAX_LAUNCHER_LOG_BYTES: u64 = 1024 * 1024;

/// In release builds (`windows_subsystem = "windows"`), the main process has
/// no attached `STD_ERROR_HANDLE`, so all `eprintln!` diagnostics would be
/// silently dropped. When stderr is detached, redirects it to a bounded log
/// file (`state/launcher.log`) next to `net-role.log`. Leaves console/pipe
/// stderr untouched (dev runs and tests).
pub fn attach_stderr_log(path: &std::path::Path) {
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::Console::{GetStdHandle, SetStdHandle, STD_ERROR_HANDLE},
    };
    // SAFETY: standard Win32 handle query with no borrowed memory.
    let current = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    if !current.is_null() && current != INVALID_HANDLE_VALUE {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let truncate = std::fs::metadata(path).is_ok_and(|meta| meta.len() >= MAX_LAUNCHER_LOG_BYTES);
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).write(true);
    if truncate {
        opts.truncate(true);
    } else {
        opts.append(true);
    }
    if let Ok(file) = opts.open(path) {
        let raw = file.into_raw_handle();
        // SAFETY: `raw` is a valid OS file handle leaked for the process lifetime.
        unsafe {
            let _ = SetStdHandle(STD_ERROR_HANDLE, raw);
        }
    }
}

/// A sentence after which the launcher exits.
pub fn tell(text: &str) {
    message(text, MB_OK | MB_ICONERROR);
}

/// A question with «Да» and «Нет». True — «Да».
pub fn ask(text: &str) -> bool {
    message(text, MB_YESNO | MB_ICONWARNING) == IDYES
}

pub const OLD_WINDOWS: &str = "DODGED работает на Windows 10 и 11.";

/// Windows 10 and 11 both answer the major version 10 (11 is 10.0, build
/// 22000 and later); 7, 8 and 8.1 answer 6.
fn supported(major: u32) -> bool {
    major >= 10
}

/// Whether this Windows is 10 or newer. `RtlGetVersion` tells the true
/// version whatever the manifest of the process says; if it fails, the
/// start goes on.
pub fn windows_supported() -> bool {
    use windows_sys::{
        Wdk::System::SystemServices::RtlGetVersion,
        Win32::System::SystemInformation::OSVERSIONINFOW,
    };
    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: a structure of the size it names, alive through the call.
    let status = unsafe { RtlGetVersion(&mut info) };
    status != 0 || supported(info.dwMajorVersion)
}

const WEBVIEW_MISSING: &str = "Для DODGED нужен компонент Windows — Microsoft Edge WebView2 Runtime. Установить его сейчас?\n\nУстановщик Microsoft скачает его с серверов Microsoft.";

/// Before the window: Windows has a WebView2 Runtime (`found`) or gets one
/// after «Да» to `ask` — `install` runs the setup of Microsoft from the EXE
/// and gives its exit code. One start at a time asks and installs (`turn`,
/// held to the end): none — another start had the turn and this one waited
/// for it, asking nothing. False — the launcher exits: the answer was «Нет»,
/// or the Runtime is still missing after the setup (said by `tell`).
pub fn webview_ready<Turn>(
    found: impl Fn() -> bool,
    turn: impl FnOnce() -> Option<Turn>,
    ask: impl FnOnce(&str) -> bool,
    install: impl FnOnce() -> anyhow::Result<i32>,
    tell: impl FnOnce(&str),
) -> bool {
    if found() {
        return true;
    }
    let Some(_turn) = turn() else {
        return found();
    };
    // Another start may have installed it before this one took the turn.
    if found() {
        return true;
    }
    if !ask(WEBVIEW_MISSING) {
        return false;
    }
    let ran = install();
    if found() {
        return true;
    }
    // The exit code of the setup, or the error of Windows that kept it from
    // being laid or started; the codes of the setup are HRESULTs, hence hex.
    let code = match &ran {
        Ok(code) => *code,
        Err(error) => error
            .chain()
            .find_map(|cause| cause.downcast_ref::<std::io::Error>()?.raw_os_error())
            .unwrap_or(-1),
    };
    tell(&format!(
        "Не удалось установить WebView2 Runtime (код 0x{:08X}). Нужен интернет. Запустите DODGED снова.",
        code as u32
    ));
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[test]
    fn startup_message_preserves_actionable_guidance_without_opening_a_dialog() {
        let guidance = "Откройте DODGED обычным запуском, без прав администратора.";
        assert_eq!(
            error_message(guidance),
            format!("Не удалось открыть DODGED.\n\n{guidance}")
        );
    }

    #[test]
    fn startup_message_is_bounded_and_cannot_be_truncated_by_a_nul() {
        let details = format!("\0\u{1b}Путь недоступен\n{}", "я".repeat(2000));
        let message = error_message(&details);
        assert!(message.contains("Путь недоступен\n"));
        assert!(!message.contains(['\0', '\u{1b}']));
        assert_eq!(
            message.chars().count(),
            "Не удалось открыть DODGED.\n\n".chars().count() + MAX_DETAIL_CHARS
        );
        assert_eq!(
            error_message("\0\r\t"),
            "Не удалось открыть DODGED. Перезапустите приложение."
        );
    }

    #[test]
    fn windows_older_than_10_is_refused() {
        // 7 (6.1), 8 (6.2), 8.1 (6.3) — refused; 10 and 11 (10.0) — run.
        assert!(!supported(6));
        assert!(supported(10));
        // The machine of the tests runs Windows 10 or 11.
        assert!(windows_supported());
    }

    /// One run of [`webview_ready`]: whether the Runtime is there before and
    /// after the setup, the answer, the result of the setup. Returns the
    /// result, the question asked, whether the setup ran, the sentence told.
    fn run(
        before: bool,
        after: bool,
        yes: bool,
        ran: anyhow::Result<i32>,
    ) -> (bool, Option<String>, bool, Option<String>) {
        run_after(before, None, after, yes, ran)
    }

    /// [`run`] with another start that had the turn: the Runtime is there
    /// (`waited`) or not after it; none — the turn is this start's.
    fn run_after(
        before: bool,
        waited: Option<bool>,
        after: bool,
        yes: bool,
        ran: anyhow::Result<i32>,
    ) -> (bool, Option<String>, bool, Option<String>) {
        let present = Cell::new(before);
        let (asked, installed, told) = (RefCell::new(None), Cell::new(false), RefCell::new(None));
        let ready = webview_ready(
            || present.get(),
            || match waited {
                Some(there) => {
                    present.set(there);
                    None
                }
                None => Some(()),
            },
            |text| {
                *asked.borrow_mut() = Some(text.to_owned());
                yes
            },
            || {
                installed.set(true);
                present.set(after);
                ran
            },
            |text| *told.borrow_mut() = Some(text.to_owned()),
        );
        (
            ready,
            asked.into_inner(),
            installed.get(),
            told.into_inner(),
        )
    }

    #[test]
    fn a_present_runtime_asks_nothing() {
        assert_eq!(run(true, true, false, Ok(0)), (true, None, false, None));
    }

    /// A second start while the first one asks and installs waits for it
    /// and asks nothing: it goes on if the Runtime is there after the
    /// first, and exits without a word if not (the first said it).
    #[test]
    fn a_second_start_during_the_setup_asks_nothing() {
        let installed = run_after(false, Some(true), false, true, Ok(0));
        assert_eq!(installed, (true, None, false, None));
        let refused = run_after(false, Some(false), false, true, Ok(0));
        assert_eq!(refused, (false, None, false, None));
    }

    #[test]
    fn no_installs_nothing_and_exits() {
        let (ready, asked, installed, told) = run(false, true, false, Ok(0));
        assert!(!ready && !installed && told.is_none());
        let asked = asked.unwrap();
        assert!(
            asked.contains("Microsoft Edge WebView2 Runtime")
                && asked.contains("серверов Microsoft")
        );
        assert!(!asked.contains("http"), "{asked}");
    }

    #[test]
    fn yes_installs_and_the_start_goes_on_once_the_runtime_is_found() {
        let (ready, asked, installed, told) = run(false, true, true, Ok(0));
        assert!(ready && asked.is_some() && installed && told.is_none());
        // Found after the setup, whatever its code: another setup may have done it.
        assert!(run(false, true, true, Ok(1)).0);
    }

    #[test]
    fn a_setup_that_did_not_help_is_told_with_its_code() {
        let failed = |ran| run(false, false, true, ran).3.unwrap();
        // An HRESULT of the setup (no connection).
        assert_eq!(
            failed(Ok(0x8007_2EE7_u32 as i32)),
            "Не удалось установить WebView2 Runtime (код 0x80072EE7). Нужен интернет. Запустите DODGED снова."
        );
        assert!(failed(Ok(0)).contains("(код 0x00000000)"));
        // The error of Windows that kept the setup from starting.
        let denied = anyhow::Error::from(std::io::Error::from_raw_os_error(5)).context("файл");
        assert!(failed(Err(denied)).contains("(код 0x00000005)"));
        assert!(failed(Err(anyhow::anyhow!("не обычная папка"))).contains("(код 0xFFFFFFFF)"));
        assert!(!run(false, false, true, Ok(0)).0);
    }
}
