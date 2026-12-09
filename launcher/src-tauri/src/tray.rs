//! Explicit desktop lifetime: closing the window hides it, Quit ends the launcher.
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    App, AppHandle, Manager, WebviewWindow,
};

/// Fixed local scripts, no secret or caller-controlled JS: whether the window
/// is in sight. A hidden WebView keeps `document.hidden` false, so the page's
/// repeating reads (`src/visibility.ts`) learn it from these: on show, on
/// hide, and on every load of the page (`told`), a reload included.
const SHOWN: &str =
    "window.dodgedShown = true; window.dispatchEvent(new Event('dodged-visibility'));";
const HIDDEN: &str =
    "window.dodgedShown = false; window.dispatchEvent(new Event('dodged-visibility'));";

/// A page loaded in the window: it learns whether the window is in sight
/// (a start in the background, or a reload while shown).
pub fn told(window: &WebviewWindow) {
    let shown = window.is_visible().unwrap_or(true);
    let _ = window.eval(if shown { SHOWN } else { HIDDEN });
}

pub fn show(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        let _ = window.eval(SHOWN);
    }
}

pub fn hide(window: &WebviewWindow) -> tauri::Result<()> {
    // Conceal the wallet even on a platform where hiding a WebView does not
    // deliver a DOM blur.
    let _ = window.eval("window.dispatchEvent(new Event('blur'));");
    let _ = window.eval(HIDDEN);
    crate::webview_memory::update(window, false);
    window.hide()
}

pub fn install(app: &App) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Открыть DODGED", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "Завершить DODGED", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &separator, &quit])?;
    let icon = app
        .default_window_icon()
        .ok_or_else(|| tauri::Error::AssetNotFound("tray icon".into()))?
        .clone();
    TrayIconBuilder::with_id("dodged")
        .icon(icon)
        .tooltip("DODGED")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| match event.id.as_ref() {
            "open" => show(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                show(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}
