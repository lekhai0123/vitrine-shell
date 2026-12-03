//! Pop-up menus and questions drawn like the rest of Vitrine instead of with Windows' own look. They are
//! layered windows painted in software, so opening one costs no graphics device. Modal, like TrackPopupMenu:
//! the call returns once a choice is made or the menu is dismissed.
use crate::{Canvas, Font, Look, Rgb, Text, rect};
use std::cell::RefCell;
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("VitrineMenu");
/// Logical sizes.
const ROW: f32 = 28.0;
const SEP: f32 = 9.0;
const PAD: f32 = 6.0;
const GUTTER: f32 = 30.0;
const MARGIN: f32 = 12.0;
const T_SUB: usize = 1;

#[derive(Clone, Debug)]
pub enum Entry {
    Item { id: u32, label: String, keys: String, checked: bool, enabled: bool, icon: Option<(Vec<u8>, u32)> },
    Sub { label: String, entries: Vec<Entry>, enabled: bool, icon: Option<(Vec<u8>, u32)>, native: Option<isize> },
    Separator,
}

/// A plain command.
pub fn item(id: u32, label: &str) -> Entry {
    Entry::Item { id, label: label.into(), keys: String::new(), checked: false, enabled: true, icon: None }
}
pub fn check(id: u32, label: &str, on: bool) -> Entry {
    Entry::Item { id, label: label.into(), keys: String::new(), checked: on, enabled: true, icon: None }
}
pub fn grey(id: u32, label: &str, enabled: bool) -> Entry {
    Entry::Item { id, label: label.into(), keys: String::new(), checked: false, enabled, icon: None }
}

impl Entry {
    fn selectable(&self) -> bool {
        match self {
            Entry::Item { enabled, .. } | Entry::Sub { enabled, .. } => *enabled,
            Entry::Separator => false,
        }
    }
    fn height(&self) -> f32 {
        if matches!(self, Entry::Separator) { SEP } else { ROW }
    }
    fn label(&self) -> &str {
        match self {
            Entry::Item { label, .. } | Entry::Sub { label, .. } => label,
            Entry::Separator => "",
        }
    }
}

thread_local!(static TEXT: RefCell<Option<Text>> = const { RefCell::new(None) });

fn with_text<T>(f: impl FnOnce(&mut Text) -> Result<T>) -> Result<T> {
    TEXT.with_borrow_mut(|t| {
        if t.is_none() {
            *t = Some(Text::new()?);
        }
        match t {
            Some(t) => f(t),
            None => Err(Error::empty()),
        }
    })
}

#[derive(Clone, Copy)]
struct Colors {
    bg: Rgb,
    fg: Rgb,
    dim: Rgb,
    accent: Rgb,
    on_accent: Rgb,
    line: f32,
}

fn colors(l: &Look) -> Colors {
    if l.dark {
        Colors {
            bg: [0.17, 0.17, 0.19],
            fg: [0.95; 3],
            dim: [0.62; 3],
            accent: l.accent,
            on_accent: l.on_accent,
            line: 0.14,
        }
    } else {
        Colors {
            bg: [0.975, 0.975, 0.98],
            fg: [0.09, 0.09, 0.1],
            dim: [0.45; 3],
            accent: l.accent,
            on_accent: l.on_accent,
            line: 0.10,
        }
    }
}

/// Paints into a layered window at `at` (screen pixels) of `size`, through a software render target.
fn present(
    hwnd: HWND,
    at: POINT,
    size: (i32, i32),
    scale: f32,
    draw: impl FnOnce(&mut Canvas) -> Result<()>,
) -> Result<()> {
    let (w, h) = size;
    // SAFETY: GDI objects released on every path; the DIB outlives the render target's use of it.
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let r = CreateDIBSection(Some(screen), &bi, DIB_RGB_COLORS, &mut bits, None, 0).and_then(|bmp| {
            let old = SelectObject(dc, bmp.into());
            let r = (|| -> Result<()> {
                let f: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
                let props = D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    ..Default::default()
                };
                let rt = f.CreateDCRenderTarget(&props)?;
                rt.BindDC(dc, &RECT { left: 0, top: 0, right: w, bottom: h })?;
                let d: ID2D1DeviceContext = rt.cast()?;
                d.BeginDraw();
                d.Clear(None);
                d.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                d.SetTransform(&windows_numerics::Matrix3x2::scale(scale, scale));
                let r = with_text(|text| draw(&mut Canvas { dc: &d, text }));
                d.EndDraw(None, None)?;
                r
            })();
            if r.is_ok() {
                let (sz, zero) = (SIZE { cx: w, cy: h }, POINT::default());
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                    ..Default::default()
                };
                let _ = UpdateLayeredWindow(
                    hwnd,
                    Some(screen),
                    Some(&at),
                    Some(&sz),
                    Some(dc),
                    Some(&zero),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bmp.into());
            r
        });
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        r
    }
}

/// Card with a soft shadow, filling the window minus the margin.
fn card(c: &Canvas, w: f32, h: f32, col: &Colors, radius: f32) -> Result<()> {
    for i in 0..9 {
        let g = 10.0 - i as f32;
        c.rrect(rect(MARGIN - g, MARGIN - g + 2.0, w + 2.0 * g, h + 2.0 * g), radius + g, [0.0; 3], 0.014)?;
    }
    c.rrect(rect(MARGIN - 0.5, MARGIN - 0.5, w + 1.0, h + 1.0), radius + 0.5, col.fg, col.line + 0.04)?;
    c.rrect(rect(MARGIN, MARGIN, w, h), radius, col.bg, 1.0)
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    // SAFETY: forwarding.
    unsafe { DefWindowProcW(h, m, w, l) }
}

fn window() -> Result<HWND> {
    // SAFETY: window owned by this thread, destroyed by the caller.
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        CreateWindowExW(ex, CLASS, w!(""), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None)
    }
}

/// A hint for what the pointer rests on, in the look of the menus. Not modal and never takes the pointer:
/// the caller shows and hides it.
pub struct Tip {
    hwnd: HWND,
    shown: Option<(String, POINT)>,
}

impl Tip {
    pub fn new() -> Option<Tip> {
        let hwnd = window().ok()?;
        // SAFETY: own window; clicks go through it.
        unsafe {
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
            SetWindowLongW(hwnd, GWL_EXSTYLE, ex | WS_EX_TRANSPARENT.0 as i32);
        }
        Some(Tip { hwnd, shown: None })
    }

    /// Shows `text` centred below `at` (screen pixels), kept on the monitor of `owner`.
    pub fn show(&mut self, owner: HWND, at: POINT, text: &str) {
        let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).take(6).collect();
        if lines.is_empty() {
            self.hide();
            return;
        }
        if self.shown.as_ref().is_some_and(|(t, p)| t == text && p.x == at.x && p.y == at.y) {
            return;
        }
        let look = Look::current();
        let col = colors(&look);
        let s = crate::dpi(owner) as f32 / 96.0;
        const LINE: f32 = 18.0;
        const IN: f32 = 10.0;
        let widths: Vec<f32> = lines
            .iter()
            .enumerate()
            .map(|(i, l)| {
                with_text(|t| crate::Canvas::measure_with(t, 2000 + i as u64, Font::Small, l)).unwrap_or(200.0)
            })
            .collect();
        let (w, h) =
            (widths.iter().fold(0f32, |a, b| a.max(*b)).min(420.0) + 2.0 * IN, lines.len() as f32 * LINE + 8.0);
        let size = (((w + 2.0 * MARGIN) * s).ceil() as i32, ((h + 2.0 * MARGIN) * s).ceil() as i32);
        let mut pos = POINT { x: at.x - size.0 / 2, y: at.y - (MARGIN * s) as i32 + (4.0 * s) as i32 };
        // SAFETY: plain queries.
        unsafe {
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            if GetMonitorInfoW(MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
                pos.x = pos.x.clamp(mi.rcMonitor.left, (mi.rcMonitor.right - size.0).max(mi.rcMonitor.left));
            }
        }
        let radius = 7.0;
        let r = present(self.hwnd, pos, size, s, |c| {
            card(c, w, h, &col, radius)?;
            for (i, l) in lines.iter().enumerate() {
                let y = MARGIN + 4.0 + i as f32 * LINE;
                c.label(
                    2000 + i as u64,
                    Font::Small,
                    l,
                    rect(MARGIN + IN, y, w - IN, LINE),
                    if i == 0 { col.fg } else { col.dim },
                )?;
            }
            Ok(())
        });
        if r.is_ok() {
            // SAFETY: own window, shown without activation.
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            self.shown = Some((text.to_string(), at));
        }
    }

    pub fn hide(&mut self) {
        if self.shown.take().is_some() {
            // SAFETY: own window.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }
}

impl Drop for Tip {
    fn drop(&mut self) {
        // SAFETY: own window, on its thread.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// One open menu: the root or a submenu.
struct Level {
    hwnd: HWND,
    entries: Vec<Entry>,
    /// Top-left of the card, screen pixels.
    at: POINT,
    /// Card size, logical.
    size: (f32, f32),
    hot: Option<usize>,
    /// Width of the label column, logical.
    label_w: f32,
}

struct Menu {
    look: Look,
    col: Colors,
    scale: f32,
    levels: Vec<Level>,
}

fn measure(entries: &[Entry]) -> (f32, f32, f32) {
    let (mut label, mut keys) = (0.0f32, 0.0f32);
    let _ = with_text(|t| {
        for e in entries {
            let l = t.layout(9_000_000, Font::Body, e.label(), 2000.0, ROW)?;
            let mut m = Default::default();
            // SAFETY: out param.
            unsafe { l.GetMetrics(&mut m)? };
            label = label.max(m.width);
            if let Entry::Item { keys: k, .. } = e
                && !k.is_empty()
            {
                let l = t.layout(9_000_001, Font::Small, k, 2000.0, ROW)?;
                let mut m = Default::default();
                // SAFETY: out param.
                unsafe { l.GetMetrics(&mut m)? };
                keys = keys.max(m.width + 24.0);
            }
        }
        Ok(())
    });
    let label = label.min(420.0);
    let w = (PAD + GUTTER + label + keys + 30.0 + PAD).max(190.0);
    let h = 2.0 * PAD + entries.iter().map(Entry::height).sum::<f32>();
    (w, h, label)
}

impl Menu {
    fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }
    /// Opens a level with its card's corner near `at`, kept on the screen.
    fn open(&mut self, entries: Vec<Entry>, at: POINT, flip_from: Option<i32>) -> Result<()> {
        let (w, h, label_w) = measure(&entries);
        let hwnd = window()?;
        let (pw, ph) = (self.px(w), self.px(h));
        // SAFETY: plain queries.
        let work = unsafe {
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), &mut mi);
            mi.rcWork
        };
        let mut x = at.x;
        if x + pw > work.right {
            // A submenu goes to the other side of its parent; a root menu just moves in.
            x = flip_from.map_or(work.right - pw, |left| left - pw);
        }
        let mut y = at.y;
        if y + ph > work.bottom {
            y = if flip_from.is_some() { work.bottom - ph } else { (at.y - ph).max(work.top) };
        }
        let at = POINT { x: x.max(work.left), y: y.max(work.top) };
        self.levels.push(Level { hwnd, entries, at, size: (w, h), hot: None, label_w });
        self.paint(self.levels.len() - 1);
        // SAFETY: own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        Ok(())
    }
    fn close_from(&mut self, k: usize) {
        while self.levels.len() > k {
            if let Some(l) = self.levels.pop() {
                // SAFETY: own window.
                unsafe {
                    let _ = DestroyWindow(l.hwnd);
                }
            }
        }
    }
    fn paint(&self, k: usize) {
        let Some(l) = self.levels.get(k) else { return };
        let (w, h) = l.size;
        let m = self.px(MARGIN);
        let at = POINT { x: l.at.x - m, y: l.at.y - m };
        let size = (self.px(w) + 2 * m, self.px(h) + 2 * m);
        let col = self.col;
        let open_child = self.levels.get(k + 1).is_some();
        let _ = present(l.hwnd, at, size, self.scale, |c| {
            card(c, w, h, &col, 10.0)?;
            let mut y = MARGIN + PAD;
            for (i, e) in l.entries.iter().enumerate() {
                let x = MARGIN + PAD;
                if let Entry::Separator = e {
                    c.rrect(rect(x + 8.0, y + SEP / 2.0, w - 2.0 * PAD - 16.0, 1.0), 0.0, col.fg, col.line)?;
                    y += SEP;
                    continue;
                }
                let hot = l.hot == Some(i) && e.selectable();
                let ink = match (hot, e.selectable()) {
                    (true, _) => col.on_accent,
                    (_, true) => col.fg,
                    _ => col.dim,
                };
                if hot || (open_child && l.hot == Some(i)) {
                    c.rrect(rect(x, y + 1.0, w - 2.0 * PAD, ROW - 2.0), 6.0, col.accent, if hot { 1.0 } else { 0.5 })?;
                }
                let slot = 9_100_000 + (k * 1000 + i) as u64 * 4;
                let (icon, checked) = match e {
                    Entry::Item { icon, checked, .. } => (icon, *checked),
                    Entry::Sub { icon, .. } => (icon, false),
                    Entry::Separator => (&None, false),
                };
                if checked {
                    c.glyph(slot, rect(x + 8.0, y + 8.0, 12.0, 12.0), 0.9, "\u{E73E}", ink, 1.0)?;
                } else if let Some((px, n)) = icon {
                    let b = crate::bitmap(c.dc, px, *n, *n)?;
                    // SAFETY: inside BeginDraw/EndDraw.
                    unsafe {
                        c.dc.DrawBitmap(
                            &b,
                            Some(&rect(x + 6.0, y + 6.0, 16.0, 16.0)),
                            1.0,
                            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                            None,
                            None,
                        )
                    };
                }
                c.label(slot + 1, Font::Body, e.label(), rect(x + GUTTER, y, l.label_w + 4.0, ROW), ink)?;
                match e {
                    Entry::Item { keys, .. } if !keys.is_empty() => {
                        let kw = c.measure(slot + 2, Font::Small, keys)?;
                        let kc = if hot { ink } else { col.dim };
                        c.label(
                            slot + 3,
                            Font::Small,
                            keys,
                            rect(x + w - 2.0 * PAD - kw - 12.0, y, kw + 4.0, ROW),
                            kc,
                        )?;
                    }
                    Entry::Sub { .. } => {
                        c.glyph(
                            slot + 2,
                            rect(x + w - 2.0 * PAD - 22.0, y + 9.0, 10.0, 10.0),
                            0.9,
                            "\u{E76C}",
                            ink,
                            1.0,
                        )?;
                    }
                    _ => {}
                }
                y += ROW;
            }
            Ok(())
        });
    }
    /// Level and row under a screen point.
    fn at(&self, p: POINT) -> Option<(usize, Option<usize>)> {
        for (k, l) in self.levels.iter().enumerate().rev() {
            let (x, y) = ((p.x - l.at.x) as f32 / self.scale, (p.y - l.at.y) as f32 / self.scale);
            if x < 0.0 || y < 0.0 || x >= l.size.0 || y >= l.size.1 {
                continue;
            }
            let mut top = PAD;
            for (i, e) in l.entries.iter().enumerate() {
                if y >= top && y < top + e.height() {
                    return Some((k, Some(i)));
                }
                top += e.height();
            }
            return Some((k, None));
        }
        None
    }
    fn row_top(&self, k: usize, i: usize) -> i32 {
        let l = &self.levels[k];
        let y = PAD + l.entries[..i].iter().map(Entry::height).sum::<f32>();
        l.at.y + self.px(y)
    }
    fn set_hot(&mut self, k: usize, i: Option<usize>) {
        if self.levels[k].hot != i {
            self.levels[k].hot = i;
            self.paint(k);
        }
    }
    /// Opens the submenu of the hot row of level `k`, if it has one.
    fn open_sub(&mut self, k: usize) -> Option<u32> {
        let i = self.levels.get(k)?.hot?;
        let Entry::Sub { entries, enabled: true, native, .. } = self.levels[k].entries[i].clone() else { return None };
        self.close_from(k + 1);
        let l = &self.levels[k];
        let right = l.at.x + self.px(l.size.0) - self.px(4.0);
        let top = self.row_top(k, i) - self.px(PAD);
        if let Some(h) = native {
            // Owner-drawn by its program (e.g. "Open with"): shown with Windows' own menu.
            // SAFETY: the menu belongs to the caller and is alive for the call.
            let r = unsafe { TrackPopupMenuEx(HMENU(h as _), TPM_RETURNCMD.0, right, top, self.levels[0].hwnd, None) };
            return Some(r.0 as u32);
        }
        let _ = self.open(entries, POINT { x: right, y: top }, Some(l.at.x));
        self.paint(k);
        None
    }
    fn step(&mut self, k: usize, d: i32) {
        let n = self.levels[k].entries.len() as i32;
        let mut i = self.levels[k].hot.map_or(if d > 0 { -1 } else { n }, |h| h as i32);
        for _ in 0..n {
            i = (i + d).rem_euclid(n);
            if self.levels[k].entries[i as usize].selectable() {
                break;
            }
        }
        self.set_hot(k, Some(i as usize));
    }
}

fn screen_point(l: LPARAM, from: HWND) -> POINT {
    let mut p = POINT { x: (l.0 & 0xFFFF) as i16 as i32, y: (l.0 >> 16 & 0xFFFF) as i16 as i32 };
    // SAFETY: own window.
    unsafe {
        let _ = ClientToScreen(from, &mut p);
    }
    p
}

/// Shows `entries` at `at` (screen pixels) and returns the chosen id. `owner` should be in front, as for
/// TrackPopupMenu, so the keyboard reaches the menu.
pub fn popup(owner: HWND, at: POINT, entries: Vec<Entry>) -> Option<u32> {
    if entries.is_empty() {
        return None;
    }
    let look = Look::current();
    let mut m = Menu { col: colors(&look), look, scale: crate::dpi(owner) as f32 / 96.0, levels: vec![] };
    m.open(entries, at, None).ok()?;
    let root = m.levels[0].hwnd;
    let opened = Instant::now();
    let mut moved = false;
    let mut result = None;
    // SAFETY: modal loop on this thread; every window it creates is destroyed before returning.
    unsafe {
        SetCapture(root);
        let mut msg = MSG::default();
        loop {
            if GetCapture() != root {
                break;
            }
            let r = GetMessageW(&mut msg, None, 0, 0);
            if r.0 <= 0 {
                if r.0 == 0 {
                    PostQuitMessage(msg.wParam.0 as i32);
                }
                break;
            }
            let deepest = m.levels.len() - 1;
            match msg.message {
                WM_MOUSEMOVE => {
                    moved = true;
                    let p = screen_point(msg.lParam, msg.hwnd);
                    if let Some((k, i)) = m.at(p) {
                        if k + 1 < m.levels.len() && m.levels[k].hot != i {
                            m.close_from(k + 1);
                        }
                        m.set_hot(k, i);
                        let sub = i.is_some_and(|i| matches!(m.levels[k].entries[i], Entry::Sub { enabled: true, .. }));
                        if sub && k + 1 == m.levels.len() {
                            let _ = SetTimer(Some(root), T_SUB, 220, None);
                        }
                    } else if let Some(l) = m.levels.last() {
                        // Outside: the deepest menu forgets its row, an open submenu stays.
                        if l.hot.is_some() && m.levels.len() == 1 {
                            m.set_hot(0, None);
                        }
                    }
                }
                WM_TIMER if msg.hwnd == root && msg.wParam.0 == T_SUB => {
                    let _ = KillTimer(Some(root), T_SUB);
                    let k = m.levels.len() - 1;
                    if let Some(id) = m.open_sub(k) {
                        result = Some(id).filter(|v| *v != 0);
                        break;
                    }
                }
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
                    if m.at(screen_point(msg.lParam, msg.hwnd)).is_none() {
                        break;
                    }
                }
                WM_LBUTTONUP | WM_RBUTTONUP => {
                    // The release of the click that opened the menu chooses nothing.
                    if !moved && opened.elapsed().as_millis() < 300 {
                        continue;
                    }
                    if let Some((k, Some(i))) = m.at(screen_point(msg.lParam, msg.hwnd)) {
                        match &m.levels[k].entries[i] {
                            Entry::Item { id, enabled: true, .. } => {
                                result = Some(*id);
                                break;
                            }
                            Entry::Sub { enabled: true, .. } => {
                                m.set_hot(k, Some(i));
                                if let Some(id) = m.open_sub(k) {
                                    result = Some(id).filter(|v| *v != 0);
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                WM_KEYDOWN | WM_SYSKEYDOWN => match VIRTUAL_KEY(msg.wParam.0 as u16) {
                    VK_ESCAPE | VK_LEFT if deepest > 0 => m.close_from(deepest),
                    VK_ESCAPE | VK_MENU | VK_F10 => break,
                    VK_DOWN => m.step(deepest, 1),
                    VK_UP => m.step(deepest, -1),
                    VK_RIGHT => {
                        if let Some(id) = m.open_sub(deepest) {
                            result = Some(id).filter(|v| *v != 0);
                            break;
                        }
                        if m.levels.len() > deepest + 1 {
                            m.step(deepest + 1, 1);
                        }
                    }
                    VK_RETURN | VK_SPACE => {
                        let l = &m.levels[deepest];
                        match l.hot.map(|i| &l.entries[i]) {
                            Some(Entry::Item { id, enabled: true, .. }) => {
                                result = Some(*id);
                                break;
                            }
                            Some(Entry::Sub { enabled: true, .. }) => {
                                if let Some(id) = m.open_sub(deepest) {
                                    result = Some(id).filter(|v| *v != 0);
                                    break;
                                }
                                if m.levels.len() > deepest + 1 {
                                    m.step(deepest + 1, 1);
                                }
                            }
                            _ => {}
                        }
                    }
                    k => {
                        // The first letter, or the marked one, of an item.
                        let c = char::from_u32(k.0 as u32).map(|c| c.to_ascii_lowercase());
                        let l = &m.levels[deepest];
                        let hit = c.and_then(|c| {
                            l.entries.iter().position(|e| e.selectable() && e.label().to_lowercase().starts_with(c))
                        });
                        if let Some(i) = hit {
                            m.set_hot(deepest, Some(i));
                        }
                    }
                },
                WM_CHAR | WM_SYSCHAR => {}
                WM_CANCELMODE => break,
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        let _ = KillTimer(Some(root), T_SUB);
        if GetCapture() == root {
            let _ = ReleaseCapture();
        }
    }
    m.close_from(0);
    let _ = &m.look;
    result
}

/// A question with two answers, centred on the owner's screen. Returns whether the first was chosen.
pub fn ask(owner: HWND, title: &str, text: &str, yes: &str, no: &str) -> bool {
    let look = Look::current();
    let col = colors(&look);
    let scale = crate::dpi(owner) as f32 / 96.0;
    let Ok(hwnd) = window() else { return false };
    let (w, h) = (380.0f32, 150.0f32);
    let px = |v: f32| (v * scale).round() as i32;
    // SAFETY: plain queries.
    let work = unsafe {
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(owner, MONITOR_DEFAULTTOPRIMARY), &mut mi);
        mi.rcWork
    };
    let m = px(MARGIN);
    let at = POINT { x: (work.left + work.right - px(w)) / 2 - m, y: (work.top + work.bottom - px(h)) / 3 - m };
    let size = (px(w) + 2 * m, px(h) + 2 * m);
    let button =
        |i: usize| rect(MARGIN + w - 20.0 - (i + 1) as f32 * 110.0 + 6.0 * i as f32, MARGIN + h - 52.0, 104.0, 34.0);
    let mut hot: Option<usize> = Some(1);
    let paint = |hot: Option<usize>| {
        let _ = present(hwnd, at, size, scale, |c| {
            card(c, w, h, &col, 14.0)?;
            c.label(1, Font::Heading, title, rect(MARGIN + 20.0, MARGIN + 14.0, w - 40.0, 30.0), col.fg)?;
            c.wrapped(2, Font::Body, text, rect(MARGIN + 20.0, MARGIN + 48.0, w - 40.0, 44.0), col.dim)?;
            for (i, label) in [no, yes].into_iter().enumerate() {
                let r = button(i);
                let primary = i == 1;
                let (bg, a, ink) = if primary { (col.accent, 1.0, col.on_accent) } else { (col.fg, 0.08, col.fg) };
                c.rrect(r, 9.0, bg, a)?;
                if hot == Some(i) {
                    c.rrect(
                        rect(r.left - 2.5, r.top - 2.5, r.right - r.left + 5.0, r.bottom - r.top + 5.0),
                        11.0,
                        col.accent,
                        0.35,
                    )?;
                }
                let tw = c.measure(10 + i as u64, Font::Body, label)?;
                c.label(
                    20 + i as u64,
                    Font::Body,
                    label,
                    rect(r.left + (104.0 - tw) / 2.0, r.top, tw + 4.0, 34.0),
                    ink,
                )?;
            }
            Ok(())
        });
    };
    paint(hot);
    let mut answer = false;
    // Without an owner (an installer, a first question) there is no window of ours in front to borrow the input
    // from: the question becomes an ordinary window that takes the focus and shows in the taskbar.
    let alone = owner.is_invalid();
    // SAFETY: modal loop as in `popup`.
    unsafe {
        if alone {
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) & !(WS_EX_NOACTIVATE.0 as i32) & !(WS_EX_TOOLWINDOW.0 as i32);
            SetWindowLongW(hwnd, GWL_EXSTYLE, ex | WS_EX_APPWINDOW.0 as i32);
            let _ = SetWindowTextW(hwnd, &HSTRING::from(title));
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        SetCapture(hwnd);
        // Capture can be refused (no input to this program yet); losing it later still means "dismissed".
        let mut held = GetCapture() == hwnd;
        let mut msg = MSG::default();
        let which = |l: LPARAM, from: HWND| {
            let p = screen_point(l, from);
            let (x, y) = ((p.x - at.x) as f32 / scale, (p.y - at.y) as f32 / scale);
            (0..2).find(|i| {
                let r = button(*i);
                x >= r.left && x < r.right && y >= r.top && y < r.bottom
            })
        };
        loop {
            // Closed from the taskbar.
            if !IsWindow(Some(hwnd)).as_bool() {
                break;
            }
            if GetCapture() == hwnd {
                held = true;
            } else if held || !alone {
                break;
            }
            let r = GetMessageW(&mut msg, None, 0, 0);
            if r.0 <= 0 {
                if r.0 == 0 {
                    PostQuitMessage(msg.wParam.0 as i32);
                }
                break;
            }
            match msg.message {
                WM_MOUSEMOVE => {
                    let b = which(msg.lParam, msg.hwnd);
                    if b.is_some() && b != hot {
                        hot = b;
                        paint(hot);
                    }
                }
                WM_LBUTTONUP => {
                    if let Some(i) = which(msg.lParam, msg.hwnd) {
                        answer = i == 1;
                        break;
                    }
                }
                WM_KEYDOWN | WM_SYSKEYDOWN => match VIRTUAL_KEY(msg.wParam.0 as u16) {
                    VK_ESCAPE => break,
                    VK_RETURN | VK_SPACE => {
                        answer = hot == Some(1);
                        break;
                    }
                    VK_LEFT | VK_RIGHT | VK_TAB => {
                        hot = Some(1 - hot.unwrap_or(1));
                        paint(hot);
                    }
                    _ => {}
                },
                WM_CHAR | WM_SYSCHAR | WM_LBUTTONDOWN => {}
                WM_CANCELMODE => break,
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        if GetCapture() == hwnd {
            let _ = ReleaseCapture();
        }
        let _ = DestroyWindow(hwnd);
    }
    answer
}

/// Shows a native menu built with AppendMenuW in Vitrine's look; the same result as TrackPopupMenuEx with
/// TPM_RETURNCMD (0 for none). Falls back to the native menu if it cannot be read.
pub fn track(owner: HWND, m: HMENU, x: i32, y: i32) -> BOOL {
    let id = match from_hmenu(m, &|_| {}) {
        Some(e) => popup(owner, POINT { x, y }, e).unwrap_or(0) as i32,
        // SAFETY: the menu belongs to the caller.
        None => unsafe { TrackPopupMenuEx(m, TPM_RETURNCMD.0, x, y, owner, None).0 },
    };
    BOOL(id)
}

/// Reads a native menu (a shell context menu) into entries. `init` fills a submenu before it is read, as
/// WM_INITMENUPOPUP does. Owner-drawn parts cannot be read: such a submenu is kept as a native one, and an
/// owner-drawn root fails, so the caller falls back to the native menu.
pub fn from_hmenu(h: HMENU, init: &dyn Fn(HMENU)) -> Option<Vec<Entry>> {
    let mut out = vec![];
    // SAFETY: the menu is alive for the call; buffers sized by the first query.
    unsafe {
        let n = GetMenuItemCount(Some(h));
        for i in 0..n.max(0) as u32 {
            let mut mi = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_FTYPE | MIIM_STATE | MIIM_ID | MIIM_SUBMENU | MIIM_STRING | MIIM_BITMAP,
                ..Default::default()
            };
            if GetMenuItemInfoW(h, i, true, &mut mi).is_err() {
                continue;
            }
            if mi.fType.0 & MFT_SEPARATOR.0 != 0 {
                if !matches!(out.last(), None | Some(Entry::Separator)) {
                    out.push(Entry::Separator);
                }
                continue;
            }
            let mut buf = vec![0u16; mi.cch as usize + 1];
            mi.dwTypeData = PWSTR(buf.as_mut_ptr());
            mi.cch += 1;
            let _ = GetMenuItemInfoW(h, i, true, &mut mi);
            let raw = platform_windows::from_wide(&buf);
            let owner_drawn = mi.fType.0 & MFT_OWNERDRAW.0 != 0;
            if raw.is_empty() && owner_drawn && mi.hSubMenu.is_invalid() {
                return None;
            }
            let (label, keys) = match raw.split_once('\t') {
                Some((a, b)) => (a.to_string(), b.to_string()),
                None => (raw, String::new()),
            };
            let label = label.replace("&&", "\u{1}").replace('&', "").replace('\u{1}', "&");
            let enabled = mi.fState.0 & (MFS_DISABLED.0 | MFS_GRAYED.0) == 0;
            let icon = bitmap_px(mi.hbmpItem);
            if !mi.hSubMenu.is_invalid() {
                init(mi.hSubMenu);
                let inner = from_hmenu(mi.hSubMenu, init);
                let native = inner.is_none().then_some(mi.hSubMenu.0 as isize);
                out.push(Entry::Sub { label, entries: inner.unwrap_or_default(), enabled, icon, native });
            } else {
                out.push(Entry::Item {
                    id: mi.wID,
                    label,
                    keys,
                    checked: mi.fState.0 & MFS_CHECKED.0 != 0,
                    enabled,
                    icon,
                });
            }
        }
    }
    if matches!(out.last(), Some(Entry::Separator)) {
        out.pop();
    }
    Some(out)
}

/// Pixels of a menu bitmap, when it is a real one and not a placeholder such as HBMMENU_CALLBACK.
fn bitmap_px(b: HBITMAP) -> Option<(Vec<u8>, u32)> {
    let v = b.0 as isize;
    if (-1..=12).contains(&v) {
        return None;
    }
    // SAFETY: the bitmap belongs to the menu, alive for the call; read only.
    unsafe {
        let mut bm = BITMAP::default();
        if GetObjectW(b.into(), size_of::<BITMAP>() as i32, Some((&raw mut bm).cast())) == 0
            || bm.bmWidth != bm.bmHeight
            || bm.bmWidth > 64
        {
            return None;
        }
        let n = bm.bmWidth;
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: n,
                biHeight: -n,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut px = vec![0u8; (n * n * 4) as usize];
        let dc = GetDC(None);
        let got = GetDIBits(dc, b, 0, n as u32, Some(px.as_mut_ptr().cast()), &mut bi, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        if got == 0 {
            return None;
        }
        let (v, _) = px.as_chunks_mut::<4>();
        if v.iter().all(|p| p[3] == 0) {
            v.iter_mut().for_each(|p| p[3] = 255);
        } else if v.iter().any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3]) {
            for p in v.iter_mut() {
                for k in 0..3 {
                    p[k] = (p[k] as u16 * p[3] as u16 / 255) as u8;
                }
            }
        }
        Some((px, n as u32))
    }
}
