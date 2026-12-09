//! The Windows side of the native windows: one window class of the main
//! process, without an owner window, above every other window. The content is
//! painted (`paint`); the buttons are real child controls, so the keyboard
//! and a screen reader reach them, and the painted text is the name of a
//! control too. Nothing but the buttons can be pressed.

use super::paint::{self, color, colorref, wide, Face, Fonts, Ink, Look, Palette, Shapes};
use super::{pieces, Content, CONFIRM_DELAY};
use std::time::Instant;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED};
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForWindow, SetThreadDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, IsWindowEnabled, SetFocus, VK_NEXT, VK_PRIOR, VK_RETURN,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// The class of every native window of the launcher.
pub(super) const CLASS: &str = "DodgedWindow";
/// The child controls: the two buttons answer as `IDOK` and `IDCANCEL`.
const READER: i32 = 100;
const COUNTDOWN: usize = 1;
/// `SS_OWNERDRAW`: a static control its parent paints.
const SS_OWNERDRAW: u32 = 0x0d;

/// A test shows the window where nobody sees it, at a scale of its choice,
/// without activating it, and never takes the foreground from the person at
/// the computer.
#[cfg(test)]
#[derive(Clone, Copy)]
pub(super) struct Stage {
    pub dpi: u32,
    pub high_contrast: bool,
}

#[cfg(test)]
thread_local! {
    pub(super) static STAGE: std::cell::Cell<Option<Stage>> = const { std::cell::Cell::new(None) };
}

/// The sizes of the window at 100 %, in pixels (design-system §3: step 4).
mod size {
    /// The widths a window tries, narrow first: a text too long for the
    /// screen at one width gets the next.
    pub const WIDTHS: [i32; 4] = [480, 560, 680, 800];
    pub const PAD: i32 = 24;
    pub const BLOCK_GAP: i32 = 16;
    pub const LINE_GAP: i32 = 8;
    pub const CARD_PAD: i32 = 16;
    pub const CARD_RADIUS: i32 = 14;
    pub const LABEL: i32 = 124;
    pub const INDENT: i32 = 14;
    /// A button: the pill and the margin around it for the focus ring.
    pub const BUTTON: i32 = 36;
    pub const BUTTON_MIN: i32 = 108;
    pub const BUTTON_PAD: i32 = 24;
    pub const RING: i32 = 4;
    /// The light at the top of the panel.
    pub const SHEEN: i32 = 120;
}

/// A run of painted text.
struct Run {
    rect: RECT,
    text: Vec<u16>,
    face: Face,
    ink: Ink,
    flags: u32,
}

struct Card {
    rect: RECT,
    warning: bool,
}

/// Where everything stands at one scale and one width.
#[derive(Default)]
struct Layout {
    /// The client area.
    width: i32,
    height: i32,
    /// The text: its whole height and the part of the window it has.
    content: i32,
    view: i32,
    cards: Vec<Card>,
    runs: Vec<Run>,
    confirm: RECT,
    refuse: RECT,
}

struct State<'a> {
    content: &'a Content,
    palette: Palette,
    dpi: u32,
    fonts: Fonts,
    layout: Layout,
    scroll: i32,
    /// When the window appeared or last became active; the action counts
    /// from here.
    shown: Instant,
    answer: Option<bool>,
    reader: HWND,
    confirm: HWND,
    refuse: HWND,
    /// The control that had the focus when the window lost it.
    focus: HWND,
}

const WRAP: u32 = DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX;

impl State<'_> {
    fn px(&self, at_100: i32) -> i32 {
        (at_100 * self.dpi as i32 + 48) / 96
    }

    /// `text` in at most `lines` lines of `width`: the end that does not fit
    /// is cut and marked with «…».
    fn fit(&self, dc: HDC, face: Face, text: &str, width: i32, lines: i32) -> (Vec<u16>, i32) {
        let font = self.fonts.get(face);
        let limit = lines * paint::line_height(dc, font);
        let whole = wide(text);
        let height = paint::text_height(dc, font, &whole, width, WRAP);
        if height <= limit {
            return (whole, height);
        }
        let letters: Vec<char> = text.chars().collect();
        let cut = |n: usize| {
            wide(&format!(
                "{}…",
                letters[..n].iter().collect::<String>().trim_end()
            ))
        };
        let (mut fits, mut over) = (0, letters.len());
        while fits + 1 < over {
            let middle = (fits + over) / 2;
            if paint::text_height(dc, font, &cut(middle), width, WRAP) <= limit {
                fits = middle;
            } else {
                over = middle;
            }
        }
        let text = cut(fits);
        let height = paint::text_height(dc, font, &text, width, WRAP);
        (text, height)
    }

    /// Lays the window out `width` wide (at 100 %).
    fn lay_out(&self, dc: HDC, width: i32) -> Layout {
        let px = |v: i32| self.px(v);
        let mut l = Layout {
            width: px(width),
            ..Layout::default()
        };
        let (left, right) = (px(size::PAD), l.width - px(size::PAD));
        let mut y = px(size::PAD);
        let run = |runs: &mut Vec<Run>,
                   x: i32,
                   y: i32,
                   w: i32,
                   text: &str,
                   face: Face,
                   ink: Ink,
                   lines: i32| {
            let (text, height) = self.fit(dc, face, text, w, lines);
            runs.push(Run {
                rect: RECT {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + height,
                },
                text,
                face,
                ink,
                flags: WRAP,
            });
            height
        };
        // The headline: a short one (the sum of a payment) is large.
        let content = self.content;
        let face = if content.title.chars().count() <= 24 {
            Face::Big
        } else {
            Face::Title
        };
        y += run(
            &mut l.runs,
            left,
            y,
            right - left,
            &content.title,
            face,
            Ink::Main,
            3,
        );
        for (number, block) in content.blocks.iter().enumerate() {
            let rows = block.lines.iter().any(|line| line.label.is_some());
            let card = block.warning || rows;
            // The lines under the headline belong to it.
            let lead = number == 0 && !card;
            y += if lead {
                px(size::LINE_GAP)
            } else {
                px(size::BLOCK_GAP)
            };
            let top = y;
            let (mut x, mut w) = (left, right - left);
            if card {
                x += px(size::CARD_PAD);
                w -= 2 * px(size::CARD_PAD);
                y += px(size::CARD_PAD) - px(2);
            }
            if block.warning {
                // The sign of the warning stands left of its text.
                x += px(28);
                w -= px(28);
            }
            let mut heading = block.warning;
            for (at, line) in block.lines.iter().enumerate() {
                if at > 0 {
                    y += px(size::LINE_GAP);
                }
                let (mut x, mut w) = (x, w);
                if line.part || (line.item && !block.warning) {
                    x += px(size::INDENT);
                    w -= px(size::INDENT);
                }
                let Some(label) = &line.label else {
                    let ink = if lead { Ink::Second } else { Ink::Main };
                    let face = if std::mem::take(&mut heading) && !line.item {
                        Face::Strong
                    } else {
                        Face::Text
                    };
                    if line.item {
                        run(&mut l.runs, x, y, px(size::INDENT), "•", Face::Text, ink, 1);
                        x += px(size::INDENT);
                        w -= px(size::INDENT);
                    }
                    y += run(&mut l.runs, x, y, w, &line.text, face, ink, 12);
                    continue;
                };
                heading = false;
                if line.part {
                    // A part of the row above: its value stands at the right
                    // edge when it is short, else the line is a paragraph.
                    let value = wide(&line.text);
                    let value_w = paint::text_width(dc, self.fonts.get(Face::Text), &value);
                    if value_w <= w * 2 / 5 {
                        let label_w = w - value_w - px(12);
                        let height = run(
                            &mut l.runs,
                            x,
                            y,
                            label_w,
                            label,
                            Face::Text,
                            Ink::Second,
                            4,
                        );
                        l.runs.push(Run {
                            rect: RECT {
                                left: x + w - value_w,
                                top: y,
                                right: x + w,
                                bottom: y + height,
                            },
                            text: value,
                            face: Face::Text,
                            ink: Ink::Main,
                            flags: DT_SINGLELINE | DT_NOPREFIX | DT_RIGHT,
                        });
                        y += height;
                    } else {
                        let text = format!("{label} — {}", line.text);
                        y += run(&mut l.runs, x, y, w, &text, Face::Text, Ink::Second, 6);
                    }
                    continue;
                }
                let column = px(size::LABEL);
                let label_h = run(
                    &mut l.runs,
                    x,
                    y + px(1),
                    column - px(12),
                    label,
                    Face::Label,
                    Ink::Label,
                    2,
                );
                let mut value_y = y;
                for (code, text) in pieces(&line.text) {
                    if value_y > y {
                        value_y += px(2);
                    }
                    let face = if code { Face::Mono } else { Face::Text };
                    value_y += run(
                        &mut l.runs,
                        x + column,
                        value_y,
                        w - column,
                        &text,
                        face,
                        Ink::Main,
                        6,
                    );
                }
                y = value_y.max(y + px(1) + label_h);
            }
            if card {
                y += px(size::CARD_PAD);
                l.cards.push(Card {
                    rect: RECT {
                        left,
                        top,
                        right,
                        bottom: y,
                    },
                    warning: block.warning,
                });
            }
        }
        l.content = y + px(size::PAD) - px(4);

        // Under the text: the buttons. `y` counts from the top of this part
        // until the height of the text above is known.
        let y = px(16);
        let ring = px(size::RING);
        let button = |label: &str| {
            let text = paint::text_width(dc, self.fonts.get(Face::Strong), &wide(label));
            (text + 2 * px(size::BUTTON_PAD)).max(px(size::BUTTON_MIN)) + 2 * ring
        };
        let height = px(size::BUTTON) + 2 * ring;
        let mut x = right + ring;
        let mut place = |label: &str| {
            let w = button(label);
            x -= w;
            let rect = RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + height,
            };
            x -= px(8) - 2 * ring;
            rect
        };
        l.refuse = place(content.refuse);
        if let Some(confirm) = &content.confirm {
            l.confirm = place(confirm);
        }
        let footer = y + height + px(20) - ring;
        l.view = l.content;
        l.height = footer;
        l
    }

    /// Lays the window out for its screen: the narrowest width whose text
    /// fits the height `room`; a text that fits none scrolls.
    fn lay_out_for(&self, room: i32) -> Layout {
        // SAFETY: the screen DC is released before the return.
        let dc = unsafe { GetDC(std::ptr::null_mut()) };
        let mut layout = Layout::default();
        for width in size::WIDTHS {
            layout = self.lay_out(dc, width);
            if layout.content + layout.height <= room {
                break;
            }
        }
        // SAFETY: the DC taken above.
        unsafe { ReleaseDC(std::ptr::null_mut(), dc) };
        let footer = layout.height;
        layout.view = layout.content.min((room - footer).max(self.px(120)));
        layout.height = layout.view + footer;
        let down = |rect: &mut RECT| {
            rect.top += layout.view;
            rect.bottom += layout.view;
        };
        for rect in [&mut layout.confirm, &mut layout.refuse] {
            down(rect);
        }
        layout
    }

    fn max_scroll(&self) -> i32 {
        (self.layout.content - self.layout.view).max(0)
    }

    /// The text of the window: the background, the cards and the runs,
    /// scrolled, on a DC whose origin is the corner of the window.
    fn paint_content(&self, dc: HDC) {
        let l = &self.layout;
        let view = RECT {
            left: 0,
            top: 0,
            right: l.width,
            bottom: l.view,
        };
        paint::fill(dc, view, self.palette.background());
        let px = |v: i32| self.px(v) as f32;
        let frame = |rect: &RECT| RECT {
            top: rect.top - self.scroll,
            bottom: rect.bottom - self.scroll,
            ..*rect
        };
        if self.palette.high_contrast {
            for card in &l.cards {
                paint::frame(dc, frame(&card.rect), self.palette.text(Ink::Main));
            }
        } else {
            let shapes = Shapes::on(dc);
            let sheen = px(size::SHEEN);
            shapes.sheen([0.0, -(self.scroll as f32), l.width as f32, sheen], 0.9);
            for card in &l.cards {
                let r = frame(&card.rect);
                let rect = [
                    r.left as f32,
                    r.top as f32,
                    (r.right - r.left) as f32,
                    (r.bottom - r.top) as f32,
                ];
                if card.warning {
                    // A warning stands on a dense panel (design-system §9).
                    shapes.card(rect, px(size::CARD_RADIUS), color::WARN_SOFT, None);
                    let d = px(18);
                    let sign = [
                        rect[0] + px(size::CARD_PAD),
                        rect[1] + px(size::CARD_PAD),
                        d,
                        d,
                    ];
                    shapes.card(sign, d / 2.0, color::WARN, None);
                } else {
                    shapes.card(rect, px(size::CARD_RADIUS), color::WHITE, Some(color::RIM));
                }
            }
            if self.max_scroll() > 0 {
                // Where the text is: a thumb at the right edge.
                let track = l.view as f32 - px(16);
                let thumb = track * l.view as f32 / l.content as f32;
                let top = px(8) + (track - thumb) * self.scroll as f32 / self.max_scroll() as f32;
                shapes.wash(
                    [l.width as f32 - px(10), top, px(4), thumb],
                    px(2),
                    color::INK_3,
                    0.5,
                    None,
                );
            }
        }
        if !self.palette.high_contrast {
            // «!» of the warning sign.
            for card in l.cards.iter().filter(|card| card.warning) {
                let r = frame(&card.rect);
                let (pad, d) = (self.px(size::CARD_PAD), self.px(18));
                let sign = RECT {
                    left: r.left + pad,
                    top: r.top + pad,
                    right: r.left + pad + d,
                    bottom: r.top + pad + d,
                };
                let center = DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX;
                let font = self.fonts.get(Face::Strong);
                paint::draw_text(dc, font, colorref(color::WHITE), &wide("!"), sign, center);
            }
        }
        for run in &l.runs {
            let rect = frame(&run.rect);
            if rect.bottom < 0 || rect.top > l.view {
                continue;
            }
            let font = self.fonts.get(run.face);
            paint::draw_text(
                dc,
                font,
                self.palette.text(run.ink),
                &run.text,
                rect,
                run.flags,
            );
        }
    }

    /// What stands under the text, on a DC whose origin is the corner of the
    /// window: the background and the divider when scrolled.
    fn paint_footer(&self, dc: HDC) {
        let l = &self.layout;
        let below = RECT {
            left: 0,
            top: l.view,
            right: l.width,
            bottom: l.height,
        };
        paint::fill(dc, below, self.palette.background());
        if self.max_scroll() > 0 {
            let line = RECT {
                bottom: l.view + 1,
                ..below
            };
            paint::fill(dc, line, self.palette.text(Ink::Label));
        }
    }

    /// The part of the wait that has passed, 0 to 1.
    fn waited(&self) -> f32 {
        (self.shown.elapsed().as_secs_f32() / CONFIRM_DELAY.as_secs_f32()).min(1.0)
    }

    fn draw_button(&self, item: &DRAWITEMSTRUCT) {
        let confirm = item.hwndItem == self.confirm;
        let label = match (&self.content.confirm, confirm) {
            (Some(label), true) => label.as_str(),
            _ => self.content.refuse,
        };
        let look = match confirm {
            true if self.waited() < 1.0 => Look::Waiting(self.waited()),
            true => Look::Gloss,
            false => Look::Pearl,
        };
        let size = (
            item.rcItem.right - item.rcItem.left,
            item.rcItem.bottom - item.rcItem.top,
        );
        let focused = item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0;
        let pressed = item.itemState & ODS_SELECTED != 0;
        paint::buffered(item.hDC, item.rcItem, |dc| {
            let font = self.fonts.get(Face::Strong);
            paint::button(
                dc,
                size,
                self.px(size::RING),
                look,
                pressed,
                focused,
                &wide(label),
                font,
            );
        });
    }

    /// The whole text, as a screen reader says it.
    fn spoken(&self) -> String {
        let mut text = vec![self.content.title.clone()];
        for line in self.content.blocks.iter().flat_map(|block| &block.lines) {
            text.push(match &line.label {
                Some(label) => format!("{label}: {}", line.text),
                None => line.text.clone(),
            });
        }
        text.join("\n")
    }

    /// Makes the fonts and the layout of scale `dpi`, puts the controls in
    /// their places and gives the window its size; `center` puts it in the
    /// middle of its screen.
    fn arrange(&mut self, window: HWND, dpi: u32, center: bool) {
        self.dpi = dpi;
        self.fonts = Fonts::new(dpi);
        let mut work = RECT {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 720,
        };
        let mut frame = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: the structures live for the calls and have their sizes set.
        unsafe {
            let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTOPRIMARY);
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut info) != 0 {
                work = info.rcWork;
            }
            // The frame is the system's: at the scale of the screen itself.
            let screen = GetDpiForWindow(window).max(96);
            AdjustWindowRectExForDpi(&mut frame, STYLE, 0, EX_STYLE, screen);
        }
        let caption = frame.bottom - frame.top;
        let room = (work.bottom - work.top) * 9 / 10 - caption;
        self.layout = self.lay_out_for(room);
        self.scroll = self.scroll.min(self.max_scroll());
        let l = &self.layout;
        let (width, height) = (l.width + frame.right - frame.left, l.height + caption);
        let place = |control: HWND, r: RECT| {
            if !control.is_null() {
                // SAFETY: a child of this window.
                unsafe {
                    MoveWindow(
                        control,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        1,
                    )
                };
            }
        };
        let view = RECT {
            left: 0,
            top: 0,
            right: l.width,
            bottom: l.view,
        };
        place(self.reader, view);
        place(self.confirm, l.confirm);
        place(self.refuse, l.refuse);
        let font = self.fonts.get(Face::Text) as WPARAM;
        for control in [self.confirm, self.refuse] {
            if !control.is_null() {
                // SAFETY: the font lives as long as `self.fonts`, which is
                // replaced only here, before this message.
                unsafe { SendMessageW(control, WM_SETFONT, font, 1) };
            }
        }
        let (mut x, mut y, mut flags) = (0, 0, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        if center {
            x = work.left + (work.right - work.left - width) / 2;
            y = work.top + (work.bottom - work.top - height) / 2;
            flags = SWP_NOZORDER | SWP_NOACTIVATE;
        }
        #[cfg(test)]
        if STAGE.get().is_some() {
            // Off every screen.
            (x, y, flags) = (-30000, -30000, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        // SAFETY: plain calls on this window.
        unsafe {
            SetWindowPos(window, std::ptr::null_mut(), x, y, width, height, flags);
            InvalidateRect(window, std::ptr::null(), 1);
        }
    }

    /// Starts the wait: the action is gray again, and the focus that comes
    /// back is never on it.
    fn restart(&mut self, window: HWND) {
        self.shown = Instant::now();
        if self.confirm.is_null() {
            return;
        }
        if self.focus == self.confirm {
            self.focus = self.refuse;
        }
        // SAFETY: plain calls on this window and its button.
        unsafe {
            EnableWindow(self.confirm, 0);
            SetTimer(window, COUNTDOWN, 30, None);
            InvalidateRect(self.confirm, std::ptr::null(), 0);
        }
    }

    /// The button of the action was pressed: taken only after the wait.
    fn take_action(&mut self) {
        if self.content.confirm.is_none() || self.shown.elapsed() < CONFIRM_DELAY {
            return;
        }
        self.answer = Some(true);
    }
}

const STYLE: u32 = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
/// Above every window, and never a child of one: the WebView cannot own it.
const EX_STYLE: u32 = WS_EX_TOPMOST | WS_EX_CONTROLPARENT;

fn high_contrast() -> bool {
    #[cfg(test)]
    if let Some(stage) = STAGE.get() {
        return stage.high_contrast;
    }
    // SAFETY: the structure lives for the call and has its size set.
    unsafe {
        let mut state: HIGHCONTRASTW = std::mem::zeroed();
        state.cbSize = std::mem::size_of::<HIGHCONTRASTW>() as u32;
        let size = state.cbSize;
        let got = SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            size,
            std::ptr::addr_of_mut!(state).cast(),
            0,
        );
        got != 0 && state.dwFlags & HCF_HIGHCONTRASTON != 0
    }
}

/// The scale of `window`: of its screen, or of the test's stage.
fn dpi_of(window: HWND) -> u32 {
    #[cfg(test)]
    if let Some(stage) = STAGE.get() {
        return stage.dpi;
    }
    // SAFETY: plain call.
    match unsafe { GetDpiForWindow(window) } {
        0 => 96,
        dpi => dpi,
    }
}

/// The state of a window from its handle.
///
/// # Safety
/// `window` is a window of [`CLASS`] inside [`show`], on its thread: the
/// pointer set by `WM_NCCREATE` is the `State` on the stack of `show`, which
/// outlives the window, and only that thread reads it.
unsafe fn state<'a, 'b>(window: HWND) -> Option<&'a mut State<'b>> {
    (GetWindowLongPtrW(window, GWLP_USERDATA) as *mut State<'b>).as_mut()
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_NCCREATE {
        // SAFETY: `l` of WM_NCCREATE is the CREATESTRUCTW of this window,
        // and its parameter is the `State` `show` passed.
        let create = &*(l as *const CREATESTRUCTW);
        SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
        return DefWindowProcW(window, message, w, l);
    }
    // SAFETY: see `state`.
    let Some(state) = state(window) else {
        return DefWindowProcW(window, message, w, l);
    };
    match message {
        WM_COMMAND => {
            let id = (w & 0xffff) as i32;
            match id {
                IDCANCEL => state.answer = Some(false),
                IDOK => state.take_action(),
                _ => {}
            }
            wake(window, state);
            0
        }
        // The close button of the caption refuses, like Esc.
        WM_CLOSE => {
            state.answer = Some(false);
            wake(window, state);
            0
        }
        WM_TIMER if w == COUNTDOWN => {
            if state.waited() >= 1.0 {
                // SAFETY: plain calls on this window and its button.
                KillTimer(window, COUNTDOWN);
                EnableWindow(state.confirm, 1);
            }
            InvalidateRect(state.confirm, std::ptr::null(), 0);
            0
        }
        WM_DRAWITEM => {
            // SAFETY: `l` of WM_DRAWITEM is the DRAWITEMSTRUCT of the call.
            let item = &*(l as *const DRAWITEMSTRUCT);
            if item.CtlID as i32 == READER {
                let origin = RECT {
                    left: 0,
                    top: 0,
                    right: state.layout.width,
                    bottom: state.layout.view,
                };
                paint::buffered(item.hDC, origin, |dc| state.paint_content(dc));
            } else {
                state.draw_button(item);
            }
            1
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            // SAFETY: the paint structure lives between the two calls.
            let mut paint: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(window, &mut paint);
            let whole = RECT {
                left: 0,
                top: 0,
                right: state.layout.width,
                bottom: state.layout.height,
            };
            paint::buffered(dc, whole, |dc| state.paint_footer(dc));
            EndPaint(window, &paint);
            0
        }
        WM_MOUSEWHEEL => {
            let turn = ((w >> 16) as u16 as i16) as i32;
            scroll(state, -turn * state.px(48) / 120);
            0
        }
        WM_DPICHANGED => {
            state.arrange(window, dpi_of(window), false);
            0
        }
        // The focus comes back to the control that had it: the refusal at
        // first.
        WM_ACTIVATE if w & 0xffff == WA_INACTIVE as usize => {
            let focus = GetFocus();
            if IsChild(window, focus) != 0 {
                state.focus = focus;
            }
            0
        }
        // Each activation starts the wait again: the click that brings the
        // window up, or one soon after, is not taken.
        WM_ACTIVATE => {
            state.restart(window);
            DefWindowProcW(window, message, w, l)
        }
        WM_SETFOCUS => {
            SetFocus(state.focus);
            0
        }
        _ => DefWindowProcW(window, message, w, l),
    }
}

/// An answer given from inside a message (a click, a key) ends the loop of
/// `show`, which may be waiting for the next message.
fn wake(window: HWND, state: &State<'_>) {
    if state.answer.is_some() {
        // SAFETY: plain call on this window.
        unsafe { PostMessageW(window, WM_NULL, 0, 0) };
    }
}

/// Moves a text taller than its window.
fn scroll(state: &mut State<'_>, by: i32) {
    let to = (state.scroll + by).clamp(0, state.max_scroll());
    if to != state.scroll {
        state.scroll = to;
        // SAFETY: plain call on a child of this window.
        unsafe { InvalidateRect(state.reader, std::ptr::null(), 0) };
    }
}

/// The class of the windows, registered once.
fn class() -> *const u16 {
    static CLASS_NAME: std::sync::OnceLock<Vec<u16>> = std::sync::OnceLock::new();
    CLASS_NAME
        .get_or_init(|| {
            let name = wide(CLASS);
            // SAFETY: the class structure lives for the call; the name lives
            // for the process.
            unsafe {
                let mut class: WNDCLASSEXW = std::mem::zeroed();
                class.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
                class.lpfnWndProc = Some(procedure);
                class.hInstance = GetModuleHandleW(std::ptr::null());
                class.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
                class.lpszClassName = name.as_ptr();
                RegisterClassExW(&class);
            }
            name
        })
        .as_ptr()
}

/// The launcher's mark, `px` wide: the icon of the window.
fn icon(px: i32) -> HICON {
    const MARK: &[u8] = include_bytes!("../../../icons/128x128.png");
    // SAFETY: the bytes are a PNG the system reads as an icon image; the
    // length is theirs.
    unsafe { CreateIconFromResourceEx(MARK.as_ptr(), MARK.len() as u32, 1, 0x0003_0000, px, px, 0) }
}

/// A child control of `window`.
fn control(window: HWND, class: &str, text: &str, style: u32, id: i32) -> HWND {
    let (class, text) = (wide(class), wide(text));
    // SAFETY: the strings are NUL-terminated and live for the call; a child's
    // menu handle is its id.
    unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            text.as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            0,
            0,
            0,
            0,
            window,
            id as usize as HMENU,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        )
    }
}

/// Shows the window of `content` and waits for the player: true is the
/// button of the action.
pub(super) fn show(content: &Content) -> bool {
    // The window sizes itself for the scale of its screen, whatever the
    // manifest of the process says.
    // SAFETY: plain call; the context of the thread is put back below.
    let awareness =
        unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let palette = Palette {
        high_contrast: high_contrast(),
    };
    let mut state = State {
        content,
        palette,
        dpi: 96,
        fonts: Fonts::new(96),
        layout: Layout::default(),
        scroll: 0,
        shown: Instant::now(),
        answer: None,
        reader: std::ptr::null_mut(),
        confirm: std::ptr::null_mut(),
        refuse: std::ptr::null_mut(),
        focus: std::ptr::null_mut(),
    };
    let title = wide("DODGED");
    // SAFETY: the class and the title are NUL-terminated; there is no owner
    // window; `state` outlives the window, which is destroyed below.
    let window = unsafe {
        CreateWindowExW(
            EX_STYLE,
            class(),
            title.as_ptr(),
            STYLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::addr_of_mut!(state).cast(),
        )
    };
    if window.is_null() {
        eprintln!("native window: {}", std::io::Error::last_os_error());
        // SAFETY: the context taken above.
        unsafe { SetThreadDpiAwarenessContext(awareness) };
        return false;
    }
    // The controls in the order of Tab: the action, the refusal.
    // In the high contrast mode they are the system's own buttons.
    let (plain, default) = if palette.high_contrast {
        (BS_PUSHBUTTON as u32, BS_DEFPUSHBUTTON as u32)
    } else {
        (BS_OWNERDRAW as u32, BS_OWNERDRAW as u32)
    };
    // The painted text is a control with the whole text as its name.
    state.reader = control(window, "STATIC", &state.spoken(), SS_OWNERDRAW, READER);
    if let Some(confirm) = &content.confirm {
        // Not taken yet: gray until the wait is over.
        state.confirm = control(
            window,
            "BUTTON",
            confirm,
            WS_TABSTOP | WS_DISABLED | plain,
            IDOK,
        );
    }
    state.refuse = control(
        window,
        "BUTTON",
        content.refuse,
        WS_TABSTOP | default,
        IDCANCEL,
    );
    state.focus = state.refuse;
    state.arrange(window, dpi_of(window), true);
    let quiet = {
        #[cfg(test)]
        {
            STAGE.get().is_some()
        }
        #[cfg(not(test))]
        false
    };
    // SAFETY: plain calls on this window; the attribute values live for
    // their calls; the icons are destroyed after the window.
    let icons = unsafe {
        let icons = [
            icon(GetSystemMetrics(SM_CXSMICON)),
            icon(GetSystemMetrics(SM_CXICON)),
        ];
        SendMessageW(window, WM_SETICON, ICON_SMALL as WPARAM, icons[0] as LPARAM);
        SendMessageW(window, WM_SETICON, ICON_BIG as WPARAM, icons[1] as LPARAM);
        if !palette.high_contrast {
            // Windows 11: the caption in the tone of the panel, round
            // corners. Windows 10 ignores these and draws its own frame.
            const CORNERS: u32 = 33;
            const BORDER: u32 = 34;
            const CAPTION: u32 = 35;
            const CAPTION_TEXT: u32 = 36;
            for (attribute, value) in [
                (CORNERS, 2u32),
                (BORDER, colorref(color::PEARL_RIM)),
                (CAPTION, colorref(color::WHITE)),
                (CAPTION_TEXT, colorref(color::INK)),
            ] {
                DwmSetWindowAttribute(window, attribute, std::ptr::addr_of!(value).cast(), 4);
            }
        }
        state.restart(window);
        if quiet {
            // A test activates the window itself, when its step needs it.
            ShowWindow(window, SW_SHOWNA);
        } else {
            ShowWindow(window, SW_SHOW);
            SetForegroundWindow(window);
            // The refusal has the focus: a key pressed for the game refuses.
            SetFocus(state.refuse);
        }
        icons
    };
    let mut quit = None;
    while state.answer.is_none() {
        // SAFETY: the message structure lives for the calls of one round.
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            match GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) {
                0 => {
                    // The thread is asked to quit: a refusal, and the request
                    // goes on to the loop of the caller.
                    quit = Some(message.wParam as i32);
                    break;
                }
                -1 => break,
                _ => {}
            }
            // A press while the action is gray starts the wait again: a run
            // of clicks a game taught the player never reaches the action. A
            // click on the gray button comes to the window itself.
            if matches!(
                message.message,
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_NCLBUTTONDOWN | WM_KEYDOWN
            ) && (message.hwnd == window || IsChild(window, message.hwnd) != 0)
                && !state.confirm.is_null()
                && IsWindowEnabled(state.confirm) == 0
            {
                state.restart(window);
            }
            if message.message == WM_KEYDOWN && IsChild(window, message.hwnd) != 0 {
                match message.wParam as u16 {
                    // Enter presses the button under the focus, and anywhere
                    // else it refuses: it never confirms from the field.
                    VK_RETURN => {
                        let focus = GetFocus();
                        let action = focus == state.confirm && IsWindowEnabled(focus) != 0;
                        let id = if action { IDOK } else { IDCANCEL };
                        SendMessageW(window, WM_COMMAND, id as WPARAM, 0);
                        continue;
                    }
                    VK_NEXT | VK_PRIOR => {
                        let page = state.layout.view * 3 / 4;
                        let down = message.wParam as u16 == VK_NEXT;
                        scroll(&mut state, if down { page } else { -page });
                    }
                    _ => {}
                }
            }
            // Tab, the arrows, the space bar and Esc work as in a dialog.
            if IsDialogMessageW(window, &message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    // SAFETY: the window and the icons made above, destroyed once; `state`
    // is still alive while the window goes.
    unsafe {
        DestroyWindow(window);
        for icon in icons {
            DestroyIcon(icon);
        }
        if let Some(code) = quit {
            PostQuitMessage(code);
        }
        SetThreadDpiAwarenessContext(awareness);
    }
    state.answer == Some(true)
}
