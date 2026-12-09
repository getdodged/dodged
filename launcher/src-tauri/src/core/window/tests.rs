//! Tests of the native windows: how a text is laid out, and the window
//! itself, driven like a player. The windows of the tests stand off every
//! screen and never take the foreground; `snapshots` (`#[ignore]`) saves
//! their pictures for the eye.

use super::native::{self, Stage, CLASS, STAGE};
use super::*;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject,
};
use windows_sys::Win32::Graphics::GdiPlus as gp;
use windows_sys::Win32::Storage::Xps::PrintWindow;
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    IsWindowEnabled, SetActiveWindow, VK_ESCAPE, VK_RETURN, VK_SPACE, VK_TAB,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CONSENT: &str = "Разрешить «Fixture» запускаться на этом компьютере?

Игра просит права:
• Интернет. Игра получит интернет и будет видеть вашу локальную сеть (роутер, другие устройства).

Файл игры не подписан — для независимых игр это обычно; подпись ничего не говорит о безопасности игры.

Песочница не закрывает:
• игра может видеть содержимое экрана и названия открытых на нём окон; с правом на интернет — передать их;
• игра может читать файлы установленных программ (Program Files, включая папку Steam), идентификатор компьютера, имя вашей учётной записи Windows и список программ;
• может нагружать процессор и видеокарту, а с разрешённой сетью — пользоваться ею;
• эксплойт ядра или драйвера видеокарты песочница не останавливает.
Игра и её сервер видят адрес вашего кошелька.

Согласие нужно до первого запуска кода игры, в том числе её программы подготовки (она работает без сети и без буфера обмена). Релиз с новыми правами спросит снова.

Разрешить?";

const LICENSE: &str = "Оплатить 1,5 GRAM
Оплата в сети TON.
Игра на паузе, её окна скрыты, пока открыто это окно.

Игра №5
Издатель: 0QCpVq6YzjFFY6vHrjv8PWW3jWlL0EPqM2kNXsdb85JC9ZSK
Адрес выплат: 0QD_xSij3XI7LTyO8hcm7bNxhNXn3Mj0YCpOXPKdXFPxpwJv
Товар: лицензия игры
Сумма: 1,5 GRAM. Из неё:
  • разработчику — 1,275 GRAM
  • куратору «Ночные игры» (0QBa…odZg) — 0,05625 GRAM
  • куратору «Моды» (0QD_…pwJv) — 0,05625 GRAM
  • раздающим (получателей: 3) — 0,1125 GRAM
Раздающие, получившие долю, смогут связать ваш IP с вашим кошельком.
Кураторы увидят ваш кошелёк.

К отправке: 1,555472762 GRAM — сумма и запас сети 0,055472762 GRAM (лишнее вернётся). Комиссия кошелька — дополнительно.";

const INVOICE: &str = "Оплатить 12,25 GRAM
Оплата в сети TON.

Игра №2
Издатель: 0QCpVq6YzjFFY6vHrjv8PWW3jWlL0EPqM2kNXsdb85JC9ZSK
Адрес выплат: 0QD_xSij3XI7LTyO8hcm7bNxhNXn3Mj0YCpOXPKdXFPxpwJv
Товар: «Набор основателя: десять тысяч кристаллов и плащ первопроходца» (подписано разработчиком)
Сумма: 12,25 GRAM. Из неё:
  • разработчику — 10,4125 GRAM
  • раздающие этой игры неизвестны — их часть (1,8375 GRAM) получит разработчик

К отправке: 12,311312765 GRAM — сумма и запас сети 0,061312765 GRAM (лишнее вернётся). Комиссия кошелька — дополнительно.";

const INSTALL: &str = "Установить лаунчер №4, релиз №3?
manifestHash: c39f37d1ad9f83a30cd412d967c24e798308248655b80d853207de0f396b832d

Одобрили (3):
  • №3 · b6d678bd «Куратор с очень длинным именем, которое не помещается в одну строку окна»
  • №7 · 0a1b2c3d «Второй»
  • №9 · 99887766 «Третий»
Возразили (0):
  нет
Собрано вами: нет — свою сборку этой версии вы не сверяли

Новая версия ставится рядом с работающей; переключение — кнопкой «Перезапустить», прежняя версия сохранится.

Установить?";

const VOTE: &str = "Поставить игре «Нравится»?

Голос один на купленную игру, изменить его нельзя. Он стоит только комиссию сети, лишнее вернётся.

Отправка: 0,05 GRAM → kQD_xSij3XI7LTyO8hcm7bNxhNXn3Mj0YCpOXPKdXFPxp1-q";

const NOTICE: &str = "Недостаточно GRAM: нужно 1 и комиссия кошелька, на счёте 0.";

#[test]
fn a_text_is_laid_out_by_the_shape_of_its_lines() {
    let consent = read(CONSENT, Kind::Question);
    assert_eq!(
        consent.title,
        "Разрешить «Fixture» запускаться на этом компьютере?"
    );
    // The closing question names the button and is not a paragraph.
    assert_eq!(
        (consent.confirm.as_deref(), consent.refuse),
        (Some("Разрешить"), "Отмена")
    );
    let warnings: Vec<bool> = consent.blocks.iter().map(|block| block.warning).collect();
    assert_eq!(warnings, [true, false, true, false]);
    assert_eq!(consent.blocks[2].lines.len(), 6);
    assert!(consent.blocks[2].lines[1].item && !consent.blocks[2].lines[0].item);

    let pay = read(LICENSE, Kind::Payment);
    assert_eq!(
        (pay.title.as_str(), pay.confirm.as_deref()),
        ("Оплатить 1,5 GRAM", Some("Оплатить"))
    );
    let rows = &pay.blocks[1].lines;
    assert_eq!(
        (rows[0].label.as_deref(), rows[0].text.as_str()),
        (None, "Игра №5")
    );
    assert_eq!(rows[1].label.as_deref(), Some("Издатель"));
    assert_eq!(rows[5].label.as_deref(), Some("разработчику"));
    assert!(rows[5].part && rows[5].text == "1,275 GRAM");
    // A sentence with a colon is not a row.
    let vote = read(VOTE, Kind::Question);
    assert_eq!((vote.confirm.as_deref(), vote.refuse), (Some("Да"), "Нет"));
    assert_eq!(vote.blocks[0].lines[0].label, None);
    assert_eq!(vote.blocks[1].lines[0].label.as_deref(), Some("Отправка"));
    // What the point of signature writes after the closing question stays.
    let sent = read(
        "Публикация.\n\nОтправить?\n\nОтправка: 1 GRAM → адрес",
        Kind::Question,
    );
    assert_eq!(sent.confirm.as_deref(), Some("Отправить"));
    assert_eq!(sent.blocks.len(), 1);
    // A notice asks nothing; a payment is never named by its text.
    assert_eq!(read(NOTICE, Kind::Notice).confirm, None);
    assert_eq!(
        read("Сумма\n\nУкрасть?", Kind::Payment).confirm.as_deref(),
        Some("Оплатить")
    );
    // Hidden characters of a publisher's name do not reach the window.
    let hidden = read("Разрешить «A\u{202e}B\u{200b}\tC\r»?", Kind::Question);
    assert_eq!(hidden.title, "Разрешить «ABC»?");
    // An address stands alone, in groups of four.
    assert_eq!(
        pieces("0,05 GRAM → kQD_xSij3XI7LTyO8hcm7bNxhNXn3Mj0YCpOXPKdXFPxp1-q — навсегда"),
        [
            (false, "0,05 GRAM →".to_owned()),
            (
                true,
                "kQD_ xSij 3XI7 LTyO 8hcm 7bNx hNXn 3Mj0 YCpO XPKd XFPx p1-q".to_owned()
            ),
            (false, "— навсегда".to_owned()),
        ]
    );
}

/// Runs `steps` on a player thread against the window the calling thread
/// shows next. A failed step refuses the window, and so does a window still
/// open 10 s after the steps, so the test fails instead of hanging.
fn drive(steps: impl FnOnce(HWND) + Send + 'static) -> std::thread::JoinHandle<()> {
    // SAFETY: plain call.
    let thread = unsafe { GetCurrentThreadId() };
    std::thread::spawn(move || {
        let class: Vec<u16> = CLASS.encode_utf16().chain([0]).collect();
        let started = Instant::now();
        let window = 'found: loop {
            let mut window: HWND = std::ptr::null_mut();
            loop {
                // SAFETY: plain lookups by a NUL-terminated class name.
                window = unsafe {
                    FindWindowExW(
                        std::ptr::null_mut(),
                        window,
                        class.as_ptr(),
                        std::ptr::null(),
                    )
                };
                if window.is_null() {
                    break;
                }
                // SAFETY: plain calls; a stale handle answers zero.
                let owner = unsafe { GetWindowThreadProcessId(window, std::ptr::null_mut()) };
                if owner == thread && unsafe { IsWindowVisible(window) } != 0 {
                    break 'found window as isize;
                }
            }
            assert!(started.elapsed() < Duration::from_secs(10), "no window");
            std::thread::sleep(Duration::from_millis(10));
        };
        let window = window as HWND;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            steps(window);
            let done = Instant::now();
            while open(window) {
                assert!(
                    done.elapsed() < Duration::from_secs(10),
                    "окно не закрылось после шагов теста"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }));
        if let Err(panic) = result {
            // SAFETY: plain call; a closed window ignores it.
            unsafe { PostMessageW(window, WM_COMMAND, IDCANCEL as usize, 0) };
            std::panic::resume_unwind(panic);
        }
    })
}

/// Shows the window of `text` off the screen at scale `dpi`, with `steps` as
/// the player.
fn staged(
    text: &str,
    kind: Kind,
    stage: Stage,
    steps: impl FnOnce(HWND) + Send + 'static,
) -> bool {
    let _screen = super::SCREEN.lock().unwrap_or_else(|e| e.into_inner());
    STAGE.set(Some(stage));
    let player = drive(steps);
    let answer = native::show(&read(text, kind));
    STAGE.set(None);
    if let Err(panic) = player.join() {
        std::panic::resume_unwind(panic);
    }
    answer
}

const PLAIN: Stage = Stage {
    dpi: 96,
    high_contrast: false,
};

fn click(window: HWND, id: i32) {
    // SAFETY: plain call; the window is alive or ignores it.
    unsafe { SendMessageW(window, WM_COMMAND, id as usize, 0) };
}

fn open(window: HWND) -> bool {
    // SAFETY: plain calls.
    unsafe { IsWindow(window) != 0 && IsWindowVisible(window) != 0 }
}

fn child(window: HWND, id: i32) -> HWND {
    // SAFETY: plain call.
    unsafe { GetDlgItem(window, id) }
}

/// Waits up to two seconds for `done`: the window's own messages (the timer
/// of the wait, a Tab) come when the thread gets to them, not on a clock.
fn until(done: impl Fn() -> bool) -> bool {
    let started = Instant::now();
    while !done() {
        if started.elapsed() > Duration::from_secs(2) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

/// The control with the keyboard focus on the thread of `window`, once the
/// window has given it.
fn focus(window: HWND) -> HWND {
    // SAFETY: plain call.
    until(|| unsafe { IsChild(window, focus_now(window)) } != 0);
    focus_now(window)
}

/// Whether the focus comes to `control`.
fn focus_is(window: HWND, control: HWND) -> bool {
    until(|| focus_now(window) == control)
}

fn focus_now(window: HWND) -> HWND {
    thread_of(window).hwndFocus
}

/// The active window and the focus on the thread of `window`.
fn thread_of(window: HWND) -> GUITHREADINFO {
    // SAFETY: the structure lives for the call and has its size set.
    unsafe {
        let mut info: GUITHREADINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
        GetGUIThreadInfo(
            GetWindowThreadProcessId(window, std::ptr::null_mut()),
            &mut info,
        );
        info
    }
}

fn active(window: HWND) -> bool {
    thread_of(window).hwndActive == window
}

/// Activates `window` as the player's click would, from the player thread
/// joined to the input of the window's thread. False when Windows refuses:
/// it may not let a process in the background activate its windows.
fn activate(window: HWND) -> bool {
    // SAFETY: plain calls; the input is joined only for the activation.
    unsafe {
        let (player, its) = (
            GetCurrentThreadId(),
            GetWindowThreadProcessId(window, std::ptr::null_mut()),
        );
        AttachThreadInput(player, its, 1);
        SetActiveWindow(window);
        AttachThreadInput(player, its, 0);
    }
    until(|| active(window))
}

/// Brings `window` to the front as the player sees it: active, with the
/// caption and the focus ring of the front window. False when Windows
/// keeps another program in front.
fn front(window: HWND) -> bool {
    // SAFETY: plain calls.
    activate(window)
        && unsafe { SetForegroundWindow(window) } != 0
        && until(|| unsafe { GetForegroundWindow() } == window)
}

/// Presses `key` on the control with the focus; a window without the focus
/// would lose the key and wait for ever.
fn press(window: HWND, key: u16) {
    let focus = focus(window);
    assert!(
        inside(window, focus),
        "у окна нет клавиатурного фокуса: оно не на переднем плане"
    );
    // SAFETY: plain calls.
    unsafe {
        PostMessageW(focus, WM_KEYDOWN, key as usize, 0);
        PostMessageW(focus, WM_KEYUP, key as usize, 0);
    }
}

fn inside(window: HWND, focus: HWND) -> bool {
    // SAFETY: plain call.
    focus == window || unsafe { IsChild(window, focus) } != 0
}

/// Activates the window for steps by the keyboard. Windows may refuse to
/// activate a window of a background process while someone works at this
/// computer: then the window is refused and the steps are not run.
fn keyboard(window: HWND) -> bool {
    if activate(window) && inside(window, focus(window)) {
        return true;
    }
    skip(window, "клавиатура не проверена");
    false
}

/// Refuses a window whose steps cannot run here, and says so. The line goes
/// straight to stderr: the test harness captures `eprintln!` of a passed
/// test, and the skip would be silent again. With `DODGED_REQUIRE_FOREGROUND=1`
/// (the run for readiness) a skip fails the test.
fn skip(window: HWND, what: &str) {
    use std::io::Write as _;
    // SAFETY: plain call.
    unsafe { PostMessageW(window, WM_COMMAND, IDCANCEL as usize, 0) };
    assert!(
        std::env::var_os("DODGED_REQUIRE_FOREGROUND").is_none_or(|v| v != "1"),
        "Windows не дала сделать окно активным — {what}"
    );
    let _ = writeln!(
        std::io::stderr(),
        "пропуск: Windows не дала сделать окно активным (процесс тестов не на переднем плане) — {what}"
    );
}

/// `staged` for steps by the keyboard: `None` when the window has no
/// keyboard focus and the steps were skipped.
fn keyed(
    text: &str,
    kind: Kind,
    steps: impl FnOnce(HWND) + Send + 'static,
) -> Option<bool> {
    use std::sync::atomic::{AtomicBool, Ordering};
    let skipped = std::sync::Arc::new(AtomicBool::new(false));
    let flag = skipped.clone();
    let answer = staged(text, kind, PLAIN, move |window| {
        if keyboard(window) {
            steps(window);
        } else {
            flag.store(true, Ordering::SeqCst);
        }
    });
    (!skipped.load(Ordering::SeqCst)).then_some(answer)
}

fn text_of(control: HWND) -> String {
    let mut text = vec![0u16; 4096];
    // SAFETY: the buffer is as long as the call is told.
    let len = unsafe { GetWindowTextW(control, text.as_mut_ptr(), text.len() as i32) };
    String::from_utf16_lossy(&text[..len.max(0) as usize])
}

/// The classes of the child controls of `window`, in the order of Tab.
fn children(window: HWND) -> Vec<String> {
    unsafe extern "system" fn each(control: HWND, l: LPARAM) -> windows_sys::core::BOOL {
        let mut name = [0u16; 32];
        let len = GetClassNameW(control, name.as_mut_ptr(), name.len() as i32);
        let found = &mut *(l as *mut Vec<String>);
        found.push(String::from_utf16_lossy(&name[..len.max(0) as usize]).to_uppercase());
        1
    }
    let mut found: Vec<String> = Vec::new();
    // SAFETY: `found` outlives the synchronous enumeration.
    unsafe { EnumChildWindows(window, Some(each), &mut found as *mut Vec<String> as LPARAM) };
    found
}

/// S2: the action is not taken for the first moments after the window
/// appears, so a click a game led the player to does not confirm; after the
/// wait one click confirms, and the refusal refuses.
#[test]
fn the_action_needs_time_before_it_is_taken() {
    let confirmed = staged(INVOICE, Kind::Payment, PLAIN, move |window| {
        // The button is gray and takes no click; a message sent past it is
        // not taken either.
        // SAFETY: plain call.
        assert!(
            unsafe { IsWindowEnabled(child(window, IDOK)) } == 0,
            "gray at first"
        );
        click(window, IDOK);
        assert!(open(window), "an early click does not confirm");
        // The time of the window starts before the test finds it: a second
        // early click comes well before the end of the wait.
        std::thread::sleep(CONFIRM_DELAY / 3);
        click(window, IDOK);
        assert!(open(window), "still early");
        // SAFETY: plain call.
        assert!(
            until(|| unsafe { IsWindowEnabled(child(window, IDOK)) } != 0),
            "ready after the wait"
        );
        // SAFETY: plain call.
        unsafe { PostMessageW(window, WM_COMMAND, IDOK as usize, 0) };
    });
    assert!(confirmed);
    let refused = staged(INVOICE, Kind::Payment, PLAIN, |window| {
        // SAFETY: plain call.
        unsafe { PostMessageW(window, WM_COMMAND, IDCANCEL as usize, 0) };
    });
    assert!(!refused, "«Отмена» refuses");
}

/// M-08: the wait counts from the activation too. A window shown behind the
/// game waits out its time unseen; then the click that brings it up, and one
/// right after it, are not taken.
#[test]
fn the_wait_starts_again_when_the_window_becomes_active() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let skipped = std::sync::Arc::new(AtomicBool::new(false));
    let flag = skipped.clone();
    let confirmed = staged(CONSENT, Kind::Question, PLAIN, move |window| {
        let action = child(window, IDOK);
        // SAFETY: plain call.
        let ready = || unsafe { IsWindowEnabled(action) } != 0;
        assert!(!active(window), "shown without activation");
        std::thread::sleep(CONFIRM_DELAY);
        assert!(
            until(ready),
            "the wait is over while nobody sees the window"
        );
        if !activate(window) {
            flag.store(true, Ordering::SeqCst);
            return skip(window, "отсчёт от активации не проверен");
        }
        assert!(!ready(), "gray again once active");
        click(window, IDOK);
        assert!(
            open(window),
            "the click right after the activation is not taken"
        );
        let active_at = Instant::now();
        assert!(until(ready), "ready after the wait");
        assert!(active_at.elapsed() + Duration::from_millis(100) >= CONFIRM_DELAY);
        assert!(
            focus_is(window, child(window, IDCANCEL)),
            "the refusal has the focus"
        );
        click(window, IDOK);
    });
    if !skipped.load(Ordering::SeqCst) {
        assert!(
            confirmed,
            "the action is taken after the wait from the activation"
        );
    }
}

/// A run of clicks a game taught the player does not reach the action: each
/// press while the action is gray starts the wait again.
#[test]
fn a_press_while_the_action_is_gray_starts_the_wait_again() {
    let confirmed = staged(INVOICE, Kind::Payment, PLAIN, |window| {
        let action = child(window, IDOK);
        // SAFETY: plain call.
        let ready = || unsafe { IsWindowEnabled(action) } != 0;
        let started = Instant::now();
        let mut last = started;
        while started.elapsed() < CONFIRM_DELAY * 2 {
            last = Instant::now();
            // SAFETY: plain call; the press goes through the loop of the window.
            unsafe { PostMessageW(window, WM_LBUTTONDOWN, 0, 0) };
            std::thread::sleep(Duration::from_millis(100));
            assert!(!ready(), "a press keeps the action gray");
        }
        assert!(until(ready), "ready after the wait from the last press");
        assert!(last.elapsed() + Duration::from_millis(100) >= CONFIRM_DELAY);
        click(window, IDOK);
    });
    assert!(
        confirmed,
        "the action is taken after the wait from the last press"
    );
}

/// The window is the main process's own top-level window, above the others;
/// the close button and a notice's only button refuse. Only the buttons are
/// controls, and each has its name for a screen reader.
#[test]
fn the_window_has_no_owner_and_the_refusal_is_its_default() {
    let looks = |window: HWND| {
        // SAFETY: plain calls.
        unsafe {
            assert!(GetWindow(window, GW_OWNER).is_null() && GetParent(window).is_null());
            assert!(GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0);
            assert!(GetWindowLongPtrW(window, GWL_STYLE) as u32 & WS_CHILD == 0);
        }
    };
    let refused = staged(INVOICE, Kind::Payment, PLAIN, move |window| {
        looks(window);
        assert_eq!(children(window), ["STATIC", "BUTTON", "BUTTON"]);
        assert_eq!(text_of(child(window, IDOK)), "Оплатить");
        assert_eq!(text_of(child(window, IDCANCEL)), "Отмена");
        let spoken = text_of(child(window, 100));
        assert!(
            spoken.starts_with("Оплатить 12,25 GRAM\n") && spoken.contains("Издатель: 0QCpVq6Y")
        );
        click(window, IDCANCEL);
    });
    assert!(!refused);
    let refused = staged(CONSENT, Kind::Question, PLAIN, move |window| {
        looks(window);
        assert_eq!(children(window), ["STATIC", "BUTTON", "BUTTON"]);
        assert_eq!(text_of(child(window, IDOK)), "Разрешить");
        std::thread::sleep(CONFIRM_DELAY + Duration::from_millis(200));
        // SAFETY: plain call.
        unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
    });
    assert!(!refused, "the close button refuses");
    // A notice has one button, and it is the refusal.
    let answer = staged(NOTICE, Kind::Notice, PLAIN, move |window| {
        assert_eq!(children(window), ["STATIC", "BUTTON"]);
        assert_eq!(text_of(child(window, IDCANCEL)), "ОК");
        click(window, IDOK);
        assert!(open(window), "a notice confirms nothing");
        click(window, IDCANCEL);
    });
    assert!(!answer);
}

/// By the keyboard, while the window has the keyboard focus: the refusal has
/// the focus, Enter and Esc refuse — also after the wait; Tab and the space
/// bar reach the action.
#[test]
fn the_keyboard_reaches_the_window() {
    let wait = || std::thread::sleep(CONFIRM_DELAY + Duration::from_millis(200));
    let refusal_has_focus = |window: HWND| {
        assert_eq!(
            focus(window),
            child(window, IDCANCEL),
            "the refusal has the focus"
        );
    };
    // Enter at once and Enter after the wait: a refusal both times.
    for patient in [false, true] {
        let Some(refused) = keyed(INVOICE, Kind::Payment, move |window| {
            refusal_has_focus(window);
            if patient {
                wait();
            }
            press(window, VK_RETURN);
        }) else {
            return;
        };
        assert!(!refused, "Enter refuses");
    }
    let Some(refused) = keyed(CONSENT, Kind::Question, move |window| {
        refusal_has_focus(window);
        wait();
        press(window, VK_ESCAPE);
    }) else {
        return;
    };
    assert!(!refused, "Esc refuses");
    // The keyboard reaches the action: Shift is not held, so a Tab from the
    // refusal comes round to it once the wait has enabled it, and the space
    // bar presses it.
    let Some(confirmed) = keyed(CONSENT, Kind::Question, move |window| {
        wait();
        let action = child(window, IDOK);
        // SAFETY: plain call.
        assert!(
            until(|| unsafe { IsWindowEnabled(action) } != 0),
            "the wait enables the action"
        );
        press(window, VK_TAB);
        assert!(focus_is(window, action), "Tab goes to the action");
        press(window, VK_SPACE);
    }) else {
        return;
    };
    assert!(confirmed, "the space bar on the action confirms");
    // Enter on a notice refuses.
    let Some(answer) = keyed(NOTICE, Kind::Notice, |window| {
        press(window, VK_RETURN)
    }) else {
        return;
    };
    assert!(!answer, "Enter on a notice refuses");
}

/// Saves the picture of `window` as a PNG.
fn capture(window: HWND, path: &std::path::Path) {
    let file: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0]).collect();
    // The PNG encoder of GDI+.
    let png = windows_sys::core::GUID::from_u128(0x557cf406_1a04_11d3_9a73_0000f81ef32e);
    // SAFETY: the DCs, the bitmap and the GDI+ image are made here and
    // released here; the strings and structures live for their calls.
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mut rect: RECT = std::mem::zeroed();
        GetWindowRect(window, &mut rect);
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let before = SelectObject(dc, bitmap);
        assert!(PrintWindow(window, dc, 2) != 0, "PrintWindow");
        SelectObject(dc, before);
        super::paint::gdiplus();
        let mut image = std::ptr::null_mut();
        gp::GdipCreateBitmapFromHBITMAP(bitmap, std::ptr::null_mut(), &mut image);
        let saved = gp::GdipSaveImageToFile(image.cast(), file.as_ptr(), &png, std::ptr::null());
        gp::GdipDisposeImage(image.cast());
        DeleteObject(bitmap);
        DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
        assert_eq!(saved, 0, "the PNG was not saved: {}", path.display());
    }
}

/// The pictures of the windows, for the eye: every kind of window with its
/// usual text, at 100 %, 150 % and 200 %, and in the high contrast mode.
/// `DODGED_WINDOW_SHOTS` names the folder. Each window closes itself.
#[test]
#[ignore]
fn snapshots() {
    let folder = std::path::PathBuf::from(
        std::env::var("DODGED_WINDOW_SHOTS").expect("DODGED_WINDOW_SHOTS"),
    );
    std::fs::create_dir_all(&folder).unwrap();
    let shot = |name: &str, text: &str, kind: Kind, stage: Stage, after: Duration| {
        let path = folder.join(format!("{name}.png"));
        staged(text, kind, stage, move |window| {
            // The player sees the window in front, the focus on the refusal.
            if !front(window) {
                skip(window, "снимок не снят");
                return;
            }
            std::thread::sleep(after);
            capture(window, &path);
            click(window, IDCANCEL);
        });
    };
    let ready = CONFIRM_DELAY + Duration::from_millis(300);
    let early = Duration::from_millis(500);
    let at = |dpi| Stage {
        dpi,
        high_contrast: false,
    };
    shot("consent-100", CONSENT, Kind::Question, at(96), ready);
    shot("consent-150", CONSENT, Kind::Question, at(144), ready);
    shot("consent-200", CONSENT, Kind::Question, at(192), ready);
    shot("notice-100", NOTICE, Kind::Notice, at(96), early);
    shot("license-100-waiting", LICENSE, Kind::Payment, at(96), early);
    shot("license-100", LICENSE, Kind::Payment, at(96), ready);
    shot("license-150", LICENSE, Kind::Payment, at(144), ready);
    shot("license-200", LICENSE, Kind::Payment, at(192), ready);
    shot("invoice-100", INVOICE, Kind::Payment, at(96), ready);
    shot("invoice-150", INVOICE, Kind::Payment, at(144), ready);
    shot("install-100", INSTALL, Kind::Question, at(96), ready);
    shot("vote-100", VOTE, Kind::Question, at(96), ready);
    let contrast = Stage {
        dpi: 96,
        high_contrast: true,
    };
    shot("invoice-100-contrast", INVOICE, Kind::Payment, contrast, ready);
    shot("consent-100-contrast", CONSENT, Kind::Question, contrast, ready);
}
