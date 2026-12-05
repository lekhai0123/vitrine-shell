//! Window frame shared by our application windows: rounded corners, own shadow, window buttons and an
//! edge-to-edge sidebar. The window rect keeps the invisible resize border, so snapping behaves as usual.
use crate::{Canvas, Font, Look, Rgb, rect};
use theme::{Backend, GlassParams, Role};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::Result;

/// Corner radius, transparent border for the shadow, and height of the title bar, logical.
pub const CORNER: f32 = 12.0;
pub const INSET: f32 = 8.0;
pub const BAR: f32 = 52.0;

/// Colours of one frame.
#[derive(Clone, Copy)]
pub struct Ink {
    pub bg: Rgb,
    pub fg: Rgb,
    pub dim: Rgb,
    pub control: Rgb,
    pub accent: Rgb,
    pub on_accent: Rgb,
    pub dark: bool,
}

impl Ink {
    pub fn new(l: &Look) -> Self {
        let dark = l.dark;
        Self {
            bg: background(dark),
            fg: l.palette.text,
            // Secondary text keeps at least 4.5:1 on the content background.
            dim: if dark { [0.66, 0.66, 0.69] } else { [0.40, 0.40, 0.44] },
            control: if dark { [0.24, 0.24, 0.26] } else { [0.945, 0.945, 0.955] },
            accent: l.accent,
            on_accent: l.on_accent,
            dark,
        }
    }
    /// Grouped content on the background.
    pub fn card(&self) -> Rgb {
        if self.dark { [0.17, 0.17, 0.185] } else { [0.965, 0.965, 0.972] }
    }
}

pub fn background(dark: bool) -> Rgb {
    if dark { [0.115, 0.115, 0.125] } else { [1.0, 1.0, 1.0] }
}

/// The sidebar always uses the cached wallpaper, heavily tinted: a hint of depth, not its colours.
pub fn sidebar(l: &Look) -> GlassParams {
    let p = l.params(Role::Text);
    GlassParams {
        backend: match p.backend {
            Backend::Flat => Backend::Flat,
            _ if l.ap.sidebar_wallpaper => Backend::Wallpaper,
            backend => backend,
        },
        blur_passes: 4,
        frost: 1.0,
        saturation: 0.45,
        tint: 0.66,
        refraction_px: p.refraction_px.min(18.0),
        edge_px: 14.0,
        chroma_px: 0.0,
        highlight: p.highlight * 0.35,
        ..p
    }
}

/// Width of the invisible resize border, physical.
pub fn border(h: HWND) -> i32 {
    // SAFETY: metrics of the window's own DPI.
    unsafe {
        let dpi = GetDpiForWindow(h);
        GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

/// Non-client messages. `drag` tells whether a client point belongs to the title bar. `None`: not handled here.
pub fn message(h: HWND, m: u32, w: WPARAM, l: LPARAM, drag: impl FnOnce(i32, i32) -> bool) -> Option<LRESULT> {
    match m {
        // Everything is client area; a maximised window is larger than the screen by its border.
        WM_NCCALCSIZE if w.0 != 0 => {
            // SAFETY: NCCALCSIZE_PARAMS for wparam TRUE.
            unsafe {
                if IsZoomed(h).as_bool() {
                    let p = &mut *(l.0 as *mut NCCALCSIZE_PARAMS);
                    let b = border(h);
                    p.rgrc[0].left += b;
                    p.rgrc[0].right -= b;
                    p.rgrc[0].top += b;
                    p.rgrc[0].bottom -= b;
                }
            }
            Some(LRESULT(0))
        }
        // No classic frame may flash through on activation.
        // SAFETY: documented way to suppress the frame repaint.
        WM_NCACTIVATE => Some(unsafe { DefWindowProcW(h, m, w, LPARAM(-1)) }),
        WM_NCPAINT => Some(LRESULT(0)),
        WM_NCHITTEST => {
            let mut p = POINT { x: (l.0 & 0xFFFF) as i16 as i32, y: (l.0 >> 16 & 0xFFFF) as i16 as i32 };
            let mut rc = RECT::default();
            // SAFETY: own window queries.
            let fixed = unsafe {
                let _ = ScreenToClient(h, &mut p);
                let _ = GetClientRect(h, &mut rc);
                IsZoomed(h).as_bool() || GetWindowLongW(h, GWL_STYLE) as u32 & WS_THICKFRAME.0 == 0
            };
            if !fixed {
                let b = border(h) + 3;
                let (l, r) = (p.x < b, p.x >= rc.right - b);
                let (t, d) = (p.y < 5, p.y >= rc.bottom - b);
                let hit = match (l, r, t, d) {
                    (true, _, true, _) => HTTOPLEFT,
                    (_, true, true, _) => HTTOPRIGHT,
                    (true, _, _, true) => HTBOTTOMLEFT,
                    (_, true, _, true) => HTBOTTOMRIGHT,
                    (true, ..) => HTLEFT,
                    (_, true, ..) => HTRIGHT,
                    (_, _, true, _) => HTTOP,
                    (_, _, _, true) => HTBOTTOM,
                    _ => HTCLIENT,
                };
                if hit != HTCLIENT {
                    return Some(LRESULT(hit as isize));
                }
            }
            Some(LRESULT(if drag(p.x, p.y) { HTCAPTION } else { HTCLIENT } as isize))
        }
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Close,
    Minimize,
    Maximize,
}

/// Window button under a point of the visible window.
pub fn button_at(x: f32, y: f32) -> Option<Button> {
    [Button::Close, Button::Minimize, Button::Maximize]
        .into_iter()
        .enumerate()
        .find(|(i, _)| (x - 20.0 - *i as f32 * 20.0).abs() < 9.0 && (y - BAR / 2.0).abs() < 9.0)
        .map(|b| b.1)
}

/// Does what a button says. Posted, so no borrow is held.
pub fn press(h: HWND, b: Button) {
    let c = match b {
        Button::Close => SC_CLOSE,
        Button::Minimize => SC_MINIMIZE,
        // SAFETY: own window query.
        Button::Maximize if unsafe { IsZoomed(h) }.as_bool() => SC_RESTORE,
        Button::Maximize => SC_MAXIMIZE,
    };
    // SAFETY: own window.
    unsafe {
        let _ = PostMessageW(Some(h), WM_SYSCOMMAND, WPARAM(c as usize), LPARAM(0));
    }
}

/// Draws the window buttons. `hover`: the pointer is over one of them.
pub fn lights(c: &mut Canvas, hover: bool, active: bool, zoomed: bool, can_zoom: bool, dark: bool) -> Result<()> {
    let off = if dark { [0.35; 3] } else { [0.78; 3] };
    let all = [
        ([1.0, 0.37, 0.34], "✕", true),
        ([1.0, 0.74, 0.18], "–", true),
        ([0.16, 0.79, 0.25], if zoomed { "❐" } else { "+" }, can_zoom),
    ];
    let cy = BAR / 2.0;
    for (i, (col, sign, on)) in all.into_iter().enumerate() {
        let cx = 20.0 + i as f32 * 20.0;
        let col = if on && (active || hover) { col } else { off };
        c.rrect(rect(cx - 6.5, cy - 6.5, 13.0, 13.0), 6.5, [0.0; 3], 0.12)?;
        c.rrect(rect(cx - 6.0, cy - 6.0, 12.0, 12.0), 6.0, col, 1.0)?;
        if hover && on {
            let mw = c.measure(1200 + i as u64, Font::Small, sign)?;
            let r = rect(cx - mw / 2.0, cy - 8.5, 20.0, 16.0);
            c.label(1200 + i as u64, Font::Small, sign, r, [0.15; 3])?;
        }
    }
    Ok(())
}
