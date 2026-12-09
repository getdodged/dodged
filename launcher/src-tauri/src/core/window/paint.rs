//! The look of the native windows: the palette, the fonts and the shapes
//! (GDI for text, GDI+ for the rounded, smooth-edged shapes).

use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{COLORREF, RECT};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus as gp;

/// The colors of the launcher, `0xRRGGBB`. They are the values of
/// `launcher/src/styles/tokens.css` (docs/design-system.md §3) and change
/// together with it: the native windows cannot read CSS.
pub(super) mod color {
    /// `--ink`, `--ink-2`, `--ink-3`.
    pub const INK: u32 = 0x17212d;
    pub const INK_2: u32 = 0x465466;
    pub const INK_3: u32 = 0x556375;
    /// `--accent`, `--accent-deep`.
    pub const ACCENT: u32 = 0x1583f5;
    pub const ACCENT_DEEP: u32 = 0x0b5fc4;
    /// `--warn`, `--warn-soft`.
    pub const WARN: u32 = 0xb86a00;
    pub const WARN_SOFT: u32 = 0xfff1d6;
    /// `--base`, `--white`.
    pub const BASE: u32 = 0xf0f5fa;
    pub const WHITE: u32 = 0xffffff;
    /// `--gloss` and `--pearl`: top and bottom of the upper half, top and
    /// bottom of the lower half.
    pub const GLOSS: [u32; 4] = [0x5fb1ff, 0x2392fb, 0x137df0, 0x0b5fc4];
    pub const PEARL: [u32; 4] = [0xffffff, 0xf7f9fb, 0xdbebf7, 0xcfe5f4];
    /// `--pearl-ink`.
    pub const PEARL_INK: u32 = 0x14304a;
    /// `--gloss-ink`: the shadow of the letters on the gloss.
    pub const GLOSS_INK: u32 = 0x063476;
    /// `--shade` at the strength of `--glass-rim` and `--plastic-edge` over
    /// `--base` and over white: the rim of a card and of a pearl button.
    pub const RIM: u32 = 0xd0dcea;
    pub const PEARL_RIM: u32 = 0xb9cbdd;
    /// The action button while it waits: a flat, dim pearl.
    pub const WAIT: [u32; 2] = [0xeef2f7, 0xdfe7f0];
    pub const WAIT_INK: u32 = 0x8c99a8;
}

/// A color of the text.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Ink {
    Main,
    Second,
    Label,
}

/// The font of a run of text.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Face {
    /// A short headline: the sum of a payment.
    Big,
    Title,
    Text,
    Strong,
    Label,
    Mono,
}

pub(super) fn colorref(rgb: u32) -> COLORREF {
    (rgb & 0xff) << 16 | (rgb & 0xff00) | (rgb >> 16) & 0xff
}

fn argb(rgb: u32, alpha: f32) -> u32 {
    ((alpha.clamp(0.0, 1.0) * 255.0) as u32) << 24 | rgb
}

/// The colors of this window: the launcher's, or the system's when Windows
/// runs in the high contrast mode.
#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub high_contrast: bool,
}

impl Palette {
    pub(super) fn text(self, ink: Ink) -> COLORREF {
        if self.high_contrast {
            // SAFETY: plain call.
            return unsafe { GetSysColor(COLOR_WINDOWTEXT) };
        }
        colorref(match ink {
            Ink::Main => color::INK,
            Ink::Second => color::INK_2,
            Ink::Label => color::INK_3,
        })
    }

    pub(super) fn background(self) -> COLORREF {
        if self.high_contrast {
            // SAFETY: plain call.
            return unsafe { GetSysColor(COLOR_WINDOW) };
        }
        colorref(color::BASE)
    }
}

/// The fonts of a window at its scale; deleted with it.
pub(super) struct Fonts([HFONT; 6]);

impl Fonts {
    /// `dpi` is the scale of the window: 96 is 100 %.
    pub(super) fn new(dpi: u32) -> Self {
        // Segoe UI Variable is the launcher's font (design-system §6); a
        // system without it has Segoe UI. Sizes are those of the launcher.
        const DISPLAY: [&str; 2] = ["Segoe UI Variable Display", "Segoe UI"];
        const BODY: [&str; 2] = ["Segoe UI Variable Text", "Segoe UI"];
        const MONO: [&str; 2] = ["Cascadia Mono", "Consolas"];
        Self([
            font(&DISPLAY, 28, 700, dpi),
            font(&DISPLAY, 20, 600, dpi),
            font(&BODY, 14, 400, dpi),
            font(&BODY, 14, 600, dpi),
            font(&BODY, 13, 400, dpi),
            font(&MONO, 13, 400, dpi),
        ])
    }

    pub(super) fn get(&self, face: Face) -> HFONT {
        self.0[face as usize]
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for font in self.0 {
            // SAFETY: a font this value created, selected into no live DC.
            unsafe { DeleteObject(font) };
        }
    }
}

pub(super) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The first of `names` the system has, `px` high at 100 %.
fn font(names: &[&str], px: i32, weight: i32, dpi: u32) -> HFONT {
    let height = -(px * dpi as i32 + 48) / 96;
    let mut last: HFONT = std::ptr::null_mut();
    for name in names {
        let face = wide(name);
        // SAFETY: the face name is NUL-terminated; the screen DC is released;
        // the name buffer is as long as the call is told.
        unsafe {
            let font = CreateFontW(
                height,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET.into(),
                OUT_DEFAULT_PRECIS.into(),
                CLIP_DEFAULT_PRECIS.into(),
                CLEARTYPE_QUALITY.into(),
                0,
                face.as_ptr(),
            );
            let dc = GetDC(std::ptr::null_mut());
            let before = SelectObject(dc, font);
            let mut got = [0u16; 64];
            let len = GetTextFaceW(dc, got.len() as i32, got.as_mut_ptr());
            SelectObject(dc, before);
            ReleaseDC(std::ptr::null_mut(), dc);
            if !last.is_null() {
                DeleteObject(last);
            }
            last = font;
            // The mapper gives another face for a name it does not know.
            let got = String::from_utf16_lossy(&got[..(len.max(1) - 1) as usize]);
            if got.eq_ignore_ascii_case(name) {
                break;
            }
        }
    }
    last
}

/// The height `text` takes in `width` with `font`, drawn by [`draw_text`].
pub(super) fn text_height(dc: HDC, font: HFONT, text: &[u16], width: i32, flags: u32) -> i32 {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: width.max(1),
        bottom: 0,
    };
    // SAFETY: `text` is NUL-terminated and `rect` lives for the call; the
    // font selected before is put back.
    unsafe {
        let before = SelectObject(dc, font);
        DrawTextW(dc, text.as_ptr(), -1, &mut rect, flags | DT_CALCRECT);
        SelectObject(dc, before);
    }
    rect.bottom
}

/// The width of `text` in one line.
pub(super) fn text_width(dc: HDC, font: HFONT, text: &[u16]) -> i32 {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: as in `text_height`.
    unsafe {
        let before = SelectObject(dc, font);
        let flags = DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX;
        DrawTextW(dc, text.as_ptr(), -1, &mut rect, flags);
        SelectObject(dc, before);
    }
    rect.right
}

/// The height of one line of `font`.
pub(super) fn line_height(dc: HDC, font: HFONT) -> i32 {
    text_height(dc, font, &wide("Жg"), 1000, DT_SINGLELINE | DT_NOPREFIX)
}

pub(super) fn draw_text(
    dc: HDC,
    font: HFONT,
    color: COLORREF,
    text: &[u16],
    rect: RECT,
    flags: u32,
) {
    let mut rect = rect;
    // SAFETY: `text` is NUL-terminated and `rect` lives for the call; the
    // font selected before is put back.
    unsafe {
        let before = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, color);
        DrawTextW(dc, text.as_ptr(), -1, &mut rect, flags);
        SelectObject(dc, before);
    }
}

pub(super) fn fill(dc: HDC, rect: RECT, color: COLORREF) {
    // SAFETY: the brush lives for the call and is deleted after it.
    unsafe {
        let brush = CreateSolidBrush(color);
        FillRect(dc, &rect, brush);
        DeleteObject(brush);
    }
}

pub(super) fn frame(dc: HDC, rect: RECT, color: COLORREF) {
    // SAFETY: as in `fill`.
    unsafe {
        let brush = CreateSolidBrush(color);
        FrameRect(dc, &rect, brush);
        DeleteObject(brush);
    }
}

/// Paints `rect` of `target` through `paint` on a bitmap in memory, so the
/// window never shows a half-drawn picture. `paint` gets a DC whose origin is
/// the corner of `rect`.
pub(super) fn buffered(target: HDC, rect: RECT, paint: impl FnOnce(HDC)) {
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    if width <= 0 || height <= 0 {
        return;
    }
    // SAFETY: the memory DC and its bitmap live for this call; the bitmap
    // selected before is put back before both are deleted.
    unsafe {
        let dc = CreateCompatibleDC(target);
        let bitmap = CreateCompatibleBitmap(target, width, height);
        let before = SelectObject(dc, bitmap);
        paint(dc);
        BitBlt(
            target, rect.left, rect.top, width, height, dc, 0, 0, SRCCOPY,
        );
        SelectObject(dc, before);
        DeleteObject(bitmap);
        DeleteDC(dc);
    }
}

/// GDI+ of this process, started once and never shut down.
pub(super) fn gdiplus() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let input = gp::GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        let mut token = 0usize;
        // SAFETY: `input` and `token` live for the call.
        unsafe { gp::GdiplusStartup(&mut token, &input, std::ptr::null_mut()) };
    });
}

/// A GDI+ drawing on a DC, smooth-edged. Shapes are given in pixels of the DC.
pub(super) struct Shapes(*mut gp::GpGraphics);

impl Shapes {
    pub(super) fn on(dc: HDC) -> Self {
        gdiplus();
        let mut graphics = std::ptr::null_mut();
        // SAFETY: `dc` is a live DC for as long as this value lives (it is
        // dropped before the DC in every caller); a failure leaves null,
        // which every call below refuses without drawing.
        unsafe {
            gp::GdipCreateFromHDC(dc, &mut graphics);
            gp::GdipSetSmoothingMode(graphics, gp::SmoothingModeAntiAlias);
            gp::GdipSetPixelOffsetMode(graphics, gp::PixelOffsetModeHalf);
        }
        Self(graphics)
    }

    /// The outline of a rectangle with corners of radius `r`.
    fn path(rect: [f32; 4], r: f32) -> *mut gp::GpPath {
        let [x, y, w, h] = rect;
        let d = (2.0 * r).min(w).min(h).max(0.1);
        let mut path = std::ptr::null_mut();
        // SAFETY: the path is created here and deleted by its one user.
        unsafe {
            gp::GdipCreatePath(gp::FillModeAlternate, &mut path);
            gp::GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
            gp::GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
            gp::GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
            gp::GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
            gp::GdipClosePathFigure(path);
        }
        path
    }

    /// A rounded rectangle of one color, with a rim of 1 px when `rim` is
    /// given.
    pub(super) fn card(&self, rect: [f32; 4], r: f32, rgb: u32, rim: Option<u32>) {
        self.tones(rect, r, [rgb; 4], rim, 1.0);
    }

    /// A rounded rectangle of two glossy halves with a sharp line between
    /// them (`tones`: top and bottom of the upper half, then of the lower).
    pub(super) fn tones(
        &self,
        rect: [f32; 4],
        r: f32,
        tones: [u32; 4],
        rim: Option<u32>,
        rim_px: f32,
    ) {
        let [x, y, w, h] = rect;
        let path = Self::path(rect, r);
        let half = (h / 2.0).round();
        // SAFETY: the brushes, the pen and the path are created here and
        // deleted here; the clip is reset before the return.
        unsafe {
            gp::GdipSetClipPath(self.0, path, gp::CombineModeReplace);
            for (top, height, from, to) in [
                (y, half, tones[0], tones[1]),
                (y + half, h - half, tones[2], tones[3]),
            ] {
                let band = gp::RectF {
                    X: x - 1.0,
                    Y: top,
                    Width: w + 2.0,
                    Height: height,
                };
                let mut brush = std::ptr::null_mut();
                gp::GdipCreateLineBrushFromRect(
                    &band,
                    argb(from, 1.0),
                    argb(to, 1.0),
                    gp::LinearGradientModeVertical,
                    gp::WrapModeTileFlipXY,
                    &mut brush,
                );
                gp::GdipFillRectangle(
                    self.0,
                    brush.cast(),
                    band.X,
                    band.Y,
                    band.Width,
                    band.Height,
                );
                gp::GdipDeleteBrush(brush.cast());
            }
            gp::GdipResetClip(self.0);
            gp::GdipDeletePath(path);
        }
        if let Some(rim) = rim {
            let inset = rim_px / 2.0;
            self.ring(
                [x + inset, y + inset, w - rim_px, h - rim_px],
                r - inset,
                rim,
                1.0,
                rim_px,
            );
        }
    }

    /// The outline of a rounded rectangle, `px` thick.
    pub(super) fn ring(&self, rect: [f32; 4], r: f32, rgb: u32, alpha: f32, px: f32) {
        let path = Self::path(rect, r);
        let mut pen = std::ptr::null_mut();
        // SAFETY: the pen and the path are created here and deleted here.
        unsafe {
            gp::GdipCreatePen1(argb(rgb, alpha), px, gp::UnitPixel, &mut pen);
            gp::GdipDrawPath(self.0, pen, path);
            gp::GdipDeletePen(pen);
            gp::GdipDeletePath(path);
        }
    }

    /// A rounded rectangle of one translucent color, inside `clip` (a
    /// rounded rectangle too).
    pub(super) fn wash(
        &self,
        rect: [f32; 4],
        r: f32,
        rgb: u32,
        alpha: f32,
        clip: Option<([f32; 4], f32)>,
    ) {
        let path = Self::path(rect, r);
        let mut brush = std::ptr::null_mut();
        // SAFETY: the brush and the paths are created here and deleted here;
        // the clip is reset before the return.
        unsafe {
            if let Some((clip, r)) = clip {
                let clip = Self::path(clip, r);
                gp::GdipSetClipPath(self.0, clip, gp::CombineModeReplace);
                gp::GdipDeletePath(clip);
            }
            gp::GdipCreateSolidFill(argb(rgb, alpha), &mut brush);
            gp::GdipFillPath(self.0, brush.cast(), path);
            gp::GdipDeleteBrush(brush.cast());
            gp::GdipResetClip(self.0);
            gp::GdipDeletePath(path);
        }
    }

    /// A vertical fade of white from `alpha` to nothing over `rect`.
    pub(super) fn sheen(&self, rect: [f32; 4], alpha: f32) {
        let [x, y, w, h] = rect;
        let band = gp::RectF {
            X: x,
            Y: y - 1.0,
            Width: w,
            Height: h + 2.0,
        };
        let mut brush = std::ptr::null_mut();
        // SAFETY: the brush is created here and deleted here.
        unsafe {
            gp::GdipCreateLineBrushFromRect(
                &band,
                argb(color::WHITE, alpha),
                argb(color::WHITE, 0.0),
                gp::LinearGradientModeVertical,
                gp::WrapModeTileFlipXY,
                &mut brush,
            );
            gp::GdipFillRectangle(self.0, brush.cast(), x, y, w, h);
            gp::GdipDeleteBrush(brush.cast());
        }
    }
}

impl Drop for Shapes {
    fn drop(&mut self) {
        // SAFETY: created by `on`, deleted once; GDI+ ignores null.
        unsafe { gp::GdipDeleteGraphics(self.0) };
    }
}

/// How a button looks now.
pub(super) enum Look {
    /// The button of the action: the azure gloss, the only one in a window.
    Gloss,
    /// The button of the action while it is not taken yet; the part of the
    /// wait that has passed, 0 to 1.
    Waiting(f32),
    /// Every other button.
    Pearl,
}

/// Draws a button of `size` on `dc` (its origin is the corner of the button):
/// a pill `margin` inside the control, the focus ring in the margin.
#[allow(clippy::too_many_arguments)]
pub(super) fn button(
    dc: HDC,
    size: (i32, i32),
    margin: i32,
    look: Look,
    pressed: bool,
    focused: bool,
    label: &[u16],
    font: HFONT,
) {
    let whole = RECT {
        left: 0,
        top: 0,
        right: size.0,
        bottom: size.1,
    };
    fill(dc, whole, colorref(color::BASE));
    let (w, h) = ((size.0 - 2 * margin) as f32, (size.1 - 2 * margin) as f32);
    let (m, r) = (margin as f32, h / 2.0);
    let pill = [m, m, w, h];
    let scale = margin as f32 / 4.0;
    {
        let shapes = Shapes::on(dc);
        match look {
            Look::Gloss => {
                shapes.tones(pill, r, color::GLOSS, Some(color::ACCENT_DEEP), scale);
                // `--glint`: the light of the upper half.
                let glint = [
                    m + 2.0 * scale,
                    m + 1.5 * scale,
                    w - 4.0 * scale,
                    h / 2.0 - 1.5 * scale,
                ];
                shapes.wash(glint, glint[3] / 2.0, color::WHITE, 0.22, Some((pill, r)));
            }
            Look::Waiting(passed) => {
                let tones = [
                    color::WAIT[0],
                    color::WAIT[0],
                    color::WAIT[1],
                    color::WAIT[1],
                ];
                shapes.tones(pill, r, tones, Some(color::RIM), scale);
                // The strip that runs out: the wait that has passed.
                let strip = [
                    m,
                    m + h - 4.0 * scale,
                    w * passed.clamp(0.0, 1.0),
                    4.0 * scale,
                ];
                shapes.wash(strip, 0.0, color::ACCENT, 1.0, Some((pill, r)));
            }
            Look::Pearl => shapes.tones(pill, r, color::PEARL, Some(color::PEARL_RIM), scale),
        }
        if pressed {
            // `--press`: the button goes in.
            shapes.wash(pill, r, color::GLOSS_INK, 0.16, None);
        }
        if focused {
            // `--ring`: 2 px of the accent, a gap of the background inside.
            let out = 2.5 * scale;
            let ring = [m - out, m - out, w + 2.0 * out, h + 2.0 * out];
            shapes.ring(ring, r + out, color::ACCENT, 1.0, 2.0 * scale);
        }
    }
    let center = DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX;
    let inner = RECT {
        left: margin,
        top: margin,
        right: size.0 - margin,
        bottom: size.1 - margin,
    };
    match look {
        Look::Gloss => {
            let down = (margin / 4).max(1);
            let shadow = RECT {
                top: inner.top + down,
                bottom: inner.bottom + down,
                ..inner
            };
            draw_text(
                dc,
                font,
                colorref(color::ACCENT_DEEP),
                label,
                shadow,
                center,
            );
            draw_text(dc, font, colorref(color::WHITE), label, inner, center);
        }
        Look::Waiting(_) => draw_text(dc, font, colorref(color::WAIT_INK), label, inner, center),
        Look::Pearl => draw_text(dc, font, colorref(color::PEARL_INK), label, inner, center),
    }
}
