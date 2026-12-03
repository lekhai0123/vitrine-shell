#![windows_subsystem = "windows"]
//! All open windows at once, as live DWM thumbnails over the blurred wallpaper. Started on demand and gone
//! when a window is chosen, so it costs nothing while closed.
//! overview [--show] [--app] [--safe]
mod layout;

use glass_engine::panel::Panel;
use layout::Rect;
use platform_windows::window::on_taskbar;
use platform_windows::{ComApartment, Handle, from_wide, qpc};
use std::cell::RefCell;
use theme::{Backend, GlassParams, Role};
use ui::lang::t;
use ui::shell::{self, Icons};
use ui::uia;
use ui::{Canvas, Font, Look, Text, rect};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("VitrineOverview");
/// Transparent window above the panel; thumbnails are always drawn over the window that hosts them.
const STAGE: PCWSTR = w!("VitrineOverviewStage");
const WM_BG: u32 = WM_APP + 1;
const WM_UIA: u32 = WM_APP + 60;
const WM_ICON: u32 = WM_APP + 2;
const TIME: f64 = 0.20;
const LABEL: f32 = 34.0;
const MAX: usize = 60;

struct Win {
    hwnd: HWND,
    title: String,
    exe: String,
    from: Rect,
    to: Rect,
    thumb: Option<isize>,
    /// Minimised: no live picture, shown in the strip at the bottom.
    strip: bool,
}

struct App {
    hwnd: HWND,
    stage: HWND,
    panel: Panel,
    look: Look,
    text: Text,
    scale: f32,
    origin: POINT,
    size: (f32, f32),
    wins: Vec<Win>,
    sel: Option<usize>,
    start: f64,
    /// Running towards closing; the window to activate, if one was chosen.
    closing: Option<Option<HWND>>,
    icons: Icons,
    icon_rx: std::sync::mpsc::Receiver<shell::Icon>,
    bitmaps: std::collections::HashMap<String, Option<ID2D1Bitmap1>>,
    armed: bool,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });
fn with<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

fn title(h: HWND) -> String {
    let mut b = [0u16; 256];
    // SAFETY: slice carries its length.
    let n = unsafe { GetWindowTextW(h, &mut b) };
    from_wide(&b[..n.max(0) as usize])
}

fn exe_of(h: HWND) -> String {
    let mut pid = 0;
    let mut b = [0u16; 1024];
    let mut n = b.len() as u32;
    // SAFETY: handle closed by RAII; buffer sized.
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut pid));
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let p = Handle(p);
        if QueryFullProcessImageNameW(p.0, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n).is_err() {
            return String::new();
        }
    }
    from_wide(&b[..n as usize])
}

/// Visible bounds without the invisible resize border.
fn bounds(h: HWND) -> RECT {
    let mut r = RECT::default();
    // SAFETY: out pointers; plain queries.
    unsafe {
        let size = size_of::<RECT>() as u32;
        if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut r).cast(), size).is_err() {
            let _ = GetWindowRect(h, &mut r);
        }
    }
    r
}

fn windows() -> Vec<HWND> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        // SAFETY: lparam is the vector below, alive for the enumeration.
        unsafe { (*(l.0 as *mut Vec<HWND>)).push(h) };
        true.into()
    }
    let mut all: Vec<HWND> = vec![];
    // SAFETY: see `each`.
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&raw mut all as isize));
    }
    all.retain(|h| on_taskbar(*h));
    all.truncate(MAX);
    all
}

fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

fn params(l: &Look) -> GlassParams {
    let p = l.params(Role::Text);
    GlassParams {
        backend: if p.backend == Backend::Flat { Backend::Flat } else { Backend::Wallpaper },
        frost: 1.0,
        blur_passes: 4,
        refraction_px: 0.0,
        chroma_px: 0.0,
        highlight: 0.0,
        tint: 0.12,
        legibility: 0.5,
        ..p
    }
}

impl App {
    fn dirty(&self) {
        // SAFETY: own window.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
    /// 0 = windows where they really are, 1 = arranged.
    fn progress(&self) -> f32 {
        let t = ease(((qpc() - self.start) / TIME) as f32);
        if self.closing.is_some() { 1.0 - t } else { t }
    }
    fn settled(&self) -> bool {
        qpc() - self.start >= TIME
    }
    fn shapes(&self) -> Vec<Rect> {
        self.wins.iter().map(|w| w.to).collect()
    }

    /// Computes targets for the current windows.
    fn arrange(&mut self) {
        let (w, h) = self.size;
        let strip = self.wins.iter().any(|w| w.strip);
        let live: Vec<usize> = (0..self.wins.len()).filter(|i| !self.wins[*i].strip).collect();
        let sizes: Vec<(f32, f32)> =
            live.iter().map(|i| (self.wins[*i].from.w.max(80.0), self.wins[*i].from.h.max(60.0))).collect();
        let (mx, top) = (60.0, 40.0);
        let bottom = if strip { 150.0 } else { 40.0 };
        let r = layout::arrange(&sizes, w - 2.0 * mx, h - top - bottom, 36.0, LABEL);
        for (k, i) in live.iter().enumerate() {
            let t = r[k];
            self.wins[*i].to = Rect { x: t.x + mx, y: t.y + top, ..t };
        }
        let small: Vec<usize> = (0..self.wins.len()).filter(|i| self.wins[*i].strip).collect();
        let cell = ((w - 2.0 * mx) / small.len().max(1) as f32).min(120.0);
        let x0 = (w - cell * small.len() as f32) / 2.0;
        for (k, i) in small.into_iter().enumerate() {
            self.wins[i].to = Rect { x: x0 + k as f32 * cell, y: h - 128.0, w: cell, h: 92.0 };
        }
    }

    /// Moves the thumbnails to their place for this frame.
    fn pose(&self) {
        let k = self.progress();
        let s = self.scale;
        for w in &self.wins {
            let Some(t) = w.thumb else { continue };
            let mix = |a: f32, b: f32| ((a + (b - a) * k) * s).round() as i32;
            let (l, t0) = (mix(w.from.x, w.to.x), mix(w.from.y, w.to.y));
            let (r, b) = (mix(w.from.x + w.from.w, w.to.x + w.to.w), mix(w.from.y + w.from.h, w.to.y + w.to.h));
            let p = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
                rcDestination: RECT { left: l, top: t0, right: r, bottom: b },
                opacity: 255,
                fVisible: true.into(),
                ..Default::default()
            };
            // SAFETY: registered by us; a vanished source only fails.
            unsafe {
                let _ = DwmUpdateThumbnailProperties(t, &p);
            }
        }
    }

    fn draw(&mut self) -> Result<()> {
        let pal = self.look.on_glass(self.panel.backdrop_dark());
        self.panel.set_palette(pal);
        let (pw, ph) = self.panel.size();
        self.panel.set_rect([0.0, 0.0, pw as f32, ph as f32], 0.0);
        for w in &self.wins {
            if w.strip && !self.bitmaps.contains_key(&w.exe) && self.icons.request(&w.exe) {
                self.bitmaps.insert(w.exe.clone(), None);
            }
        }
        let k = self.progress();
        let (s, size, accent, fg) = (self.scale, self.size, self.look.accent, pal.text);
        let (wins, sel, bitmaps, text) = (&self.wins, self.sel, &self.bitmaps, &mut self.text);
        self.panel.render(|dc| {
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::scale(s, s)) };
            let mut c = Canvas { dc, text };
            if wins.is_empty() {
                let t = t("No open windows");
                let w = c.measure(1, Font::Search, t)?;
                c.label(2, Font::Search, t, rect((size.0 - w) / 2.0, size.1 / 2.0 - 20.0, w + 4.0, 40.0), fg)?;
            }
            for (i, w) in wins.iter().enumerate() {
                let t = w.to;
                let on = sel == Some(i) && k > 0.95;
                if w.strip {
                    if on {
                        c.rrect(rect(t.x + 4.0, t.y - 4.0, t.w - 8.0, t.h + 8.0), 14.0, fg, 0.14)?;
                    }
                    let r = rect(t.x + (t.w - 48.0) / 2.0, t.y + 8.0, 48.0, 48.0);
                    match bitmaps.get(&w.exe).and_then(Option::as_ref) {
                        // SAFETY: inside BeginDraw/EndDraw.
                        Some(b) => unsafe {
                            dc.DrawBitmap(b, Some(&r), k, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None)
                        },
                        None => c.rrect(r, 11.0, fg, 0.15)?,
                    }
                } else if on {
                    let o = 5.0;
                    c.rrect(rect(t.x - o, t.y - o, t.w + 2.0 * o, t.h + 2.0 * o), 10.0, accent, 1.0)?;
                }
                if k > 0.6 {
                    let slot = 10 + i as u64;
                    let wide = t.w.max(120.0) - 8.0;
                    let m = c.measure(1000 + slot, Font::Small, &w.title)?.min(wide);
                    let y = if w.strip { t.y + 62.0 } else { t.y + t.h + 8.0 };
                    c.label(slot, Font::Small, &w.title, rect(t.x + (t.w - m) / 2.0, y, wide, 22.0), fg)?;
                }
            }
            // SAFETY: as above.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::identity()) };
            Ok(())
        })
    }

    fn paint(&mut self) {
        self.pose();
        if self.draw().is_err() {
            let (w, h) = self.panel.size();
            self.bitmaps.clear();
            if self.panel.recreate(w, h).and_then(|()| self.draw()).is_err() {
                // SAFETY: nothing to show; leave.
                unsafe { PostQuitMessage(2) };
            }
        }
    }

    fn at(&self, l: LPARAM) -> Option<usize> {
        let x = (l.0 & 0xFFFF) as i16 as f32 / self.scale;
        let y = (l.0 >> 16 & 0xFFFF) as i16 as f32 / self.scale;
        self.wins.iter().position(|w| {
            let t = w.to;
            x >= t.x && x < t.x + t.w && y >= t.y && y < t.y + t.h + if w.strip { 0.0 } else { LABEL - 8.0 }
        })
    }

    fn close(&mut self, to: Option<HWND>) {
        if self.closing.is_none() {
            self.closing = Some(to);
            self.start = qpc();
            if let Some(h) = to
                && let Some(w) = self.wins.iter().position(|w| w.hwnd == h)
            {
                // The chosen window ends on top of the others.
                let w = self.wins.remove(w);
                if let Some(t) = w.thumb {
                    // SAFETY: registered by us.
                    unsafe {
                        let _ = DwmUnregisterThumbnail(t);
                    }
                }
                let thumb = thumbnail(self.stage, h);
                self.wins.push(Win { thumb, ..w });
                self.sel = None;
            }
            // SAFETY: foreign window, asynchronous; still foreground here, so activation is allowed.
            if let Some(h) = to {
                unsafe {
                    if IsIconic(h).as_bool() {
                        let _ = ShowWindowAsync(h, SW_RESTORE);
                    }
                    let _ = SetForegroundWindow(GetLastActivePopup(h));
                }
            }
            self.dirty();
        }
    }

    /// Asks a window to close and drops it from the picture once it is gone.
    fn close_window(&mut self, i: usize) {
        if let Some(w) = self.wins.get(i) {
            // SAFETY: polite request; the app may still ask to save.
            unsafe {
                let _ = PostMessageW(Some(w.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                let _ = SetTimer(Some(self.hwnd), 1, 250, None);
            }
        }
    }
    fn prune(&mut self) {
        let n = self.wins.len();
        let chosen = self.sel.and_then(|s| self.wins.get(s)).map(|w| w.hwnd);
        // SAFETY: plain query.
        self.wins.retain(|w| unsafe { IsWindow(Some(w.hwnd)) }.as_bool());
        if self.wins.len() != n {
            self.sel = chosen.and_then(|h| self.wins.iter().position(|w| w.hwnd == h));
            self.arrange();
        }
        self.dirty();
    }

    fn key(&mut self, k: VIRTUAL_KEY) {
        let r = self.shapes();
        let mut go = |dx, dy| {
            self.sel = Some(match self.sel {
                Some(s) => layout::neighbour(&r, s, dx, dy),
                None => 0,
            })
            .filter(|s| *s < r.len());
        };
        match k {
            VK_LEFT => go(-1, 0),
            VK_RIGHT => go(1, 0),
            VK_UP => go(0, -1),
            VK_DOWN => go(0, 1),
            VK_TAB if !r.is_empty() => {
                // SAFETY: key state query.
                let back = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                let n = r.len();
                self.sel = Some(self.sel.map_or(0, |s| (s + if back { n - 1 } else { 1 }) % n));
            }
            VK_RETURN | VK_SPACE => {
                if let Some(h) = self.sel.and_then(|s| self.wins.get(s)).map(|w| w.hwnd) {
                    return self.close(Some(h));
                }
            }
            VK_DELETE => {
                if let Some(s) = self.sel {
                    self.close_window(s)
                }
            }
            VK_ESCAPE => return self.close(None),
            _ => {}
        }
        self.dirty();
    }
}

fn thumbnail(host: HWND, h: HWND) -> Option<isize> {
    // SAFETY: host is ours; unregistered when the process ends at the latest.
    unsafe {
        let t = DwmRegisterThumbnail(host, h).ok()?;
        // Crop the invisible resize border away.
        let (mut o, v) = (RECT::default(), bounds(h));
        let _ = GetWindowRect(h, &mut o);
        let p = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTSOURCE,
            rcSource: RECT {
                left: v.left - o.left,
                top: v.top - o.top,
                right: v.right - o.left,
                bottom: v.bottom - o.top,
            },
            ..Default::default()
        };
        let _ = DwmUpdateThumbnailProperties(t, &p);
        Some(t)
    }
}

struct Access(HWND);
impl uia::Source for Access {
    fn name(&self) -> String {
        t("Overview").into()
    }
    fn is_list(&self) -> bool {
        true
    }
    fn ids(&self) -> Vec<u64> {
        with(|a| a.wins.iter().map(|w| w.hwnd.0 as u64).collect()).unwrap_or_default()
    }
    fn info(&self, id: u64) -> Option<uia::Info> {
        with(|a| {
            let k = a.wins.iter().position(|w| w.hwnd.0 as u64 == id)?;
            let r = a.wins[k].to;
            let mut o = POINT::default();
            // SAFETY: own window.
            unsafe {
                let _ = ClientToScreen(a.hwnd, &mut o);
            }
            let px = |v: f32, d: i32| (v * a.scale) as i32 + d;
            let on = a.sel == Some(k);
            Some(uia::Info {
                name: a.wins[k].title.clone(),
                rect: RECT {
                    left: px(r.x, o.x),
                    top: px(r.y, o.y),
                    right: px(r.x + r.w, o.x),
                    bottom: px(r.y + r.h, o.y),
                },
                selected: on,
                focused: on,
                offscreen: false,
                place: (k + 1, a.wins.len()),
                help: String::new(),
                range: None,
            })
        })
        .flatten()
    }
    fn at(&self, x: i32, y: i32) -> Option<u64> {
        let mut p = POINT { x, y };
        // SAFETY: own window.
        unsafe {
            let _ = ScreenToClient(self.0, &mut p);
        }
        let l = LPARAM(((p.y as isize) << 16) | (p.x as isize & 0xFFFF));
        with(|a| a.at(l).map(|i| a.wins[i].hwnd.0 as u64)).flatten()
    }
    fn focus(&self) -> Option<u64> {
        with(|a| a.sel.map(|i| a.wins[i].hwnd.0 as u64)).flatten()
    }
    fn act(&self, id: u64, act: uia::Act) {
        // SAFETY: own window.
        unsafe {
            let w = WPARAM((act == uia::Act::Invoke) as usize);
            let _ = PostMessageW(Some(self.0), WM_UIA, w, LPARAM(id as isize));
        }
    }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_PAINT => {
            with(App::paint);
            // SAFETY: own window.
            unsafe {
                let _ = ValidateRect(Some(h), None);
            }
            with(|a| {
                if !a.settled() {
                    a.panel.wait_frame();
                    a.dirty();
                } else if a.closing.is_some() {
                    // SAFETY: ends our loop after the last frame.
                    unsafe { PostQuitMessage(0) };
                }
            });
        }
        WM_BG => {
            with(|a| a.dirty());
        }
        WM_ICON => {
            with(|a| {
                while let Ok(i) = a.icon_rx.try_recv() {
                    if let Ok(b) = ui::bitmap(a.panel.d2d(), &i.px, i.size, i.size) {
                        a.bitmaps.insert(i.target, Some(b));
                    }
                }
                a.dirty();
            });
        }
        WM_TIMER => {
            with(App::prune);
        }
        WM_MOUSEMOVE => {
            with(|a| {
                let i = a.at(l);
                if i != a.sel && a.closing.is_none() {
                    a.sel = i;
                    a.dirty();
                }
            });
        }
        WM_LBUTTONUP => {
            with(|a| {
                let h = a.at(l).map(|i| a.wins[i].hwnd);
                a.close(h)
            });
        }
        WM_MBUTTONUP => {
            with(|a| {
                if let Some(i) = a.at(l) {
                    a.close_window(i)
                }
            });
        }
        WM_GETOBJECT => {
            if let Some(r) = uia::List::new(h, Access(h)).get_object(w, l) {
                return r;
            }
            // SAFETY: forwarding.
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_DESTROY => uia::List::release(h),
        WM_UIA => {
            with(|a| {
                let Some(k) = a.wins.iter().position(|x| x.hwnd.0 as isize == l.0) else { return };
                a.sel = Some(k);
                a.dirty();
                if w.0 == 1 {
                    let h = a.wins[k].hwnd;
                    a.close(Some(h));
                }
            });
        }
        WM_KEYDOWN => {
            let before = with(|a| a.sel).flatten();
            with(|a| a.key(VIRTUAL_KEY(w.0 as u16)));
            if with(|a| a.sel).flatten() != before {
                uia::List::new(h, Access(h)).focus_changed();
            }
        }
        WM_ACTIVATE if w.0 & 0xFFFF == WA_INACTIVE as usize => {
            with(|a| {
                if a.armed {
                    a.close(None)
                }
            });
        }
        // A second start asks the running one to leave.
        WM_CLOSE => {
            with(|a| a.close(None));
        }
        WM_DISPLAYCHANGE => unsafe { PostQuitMessage(0) },
        // SAFETY: forwarding.
        _ => return unsafe { DefWindowProcW(h, m, w, l) },
    }
    LRESULT(0)
}

unsafe extern "system" fn stageproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // Input goes to the panel below.
    if m == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    // SAFETY: forwarding.
    unsafe { DefWindowProcW(h, m, w, l) }
}

fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let has = |k: &str| std::env::args().any(|a| a == k);
    // SAFETY: windows and COM objects live on this thread.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _mutex = Handle(CreateMutexW(None, false, w!("Local\\VitrineOverview"))?);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Some(o) = ui::appearance::find("VitrineOverview") {
                let _ = PostMessageW(Some(o), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            return Ok(());
        }
        // The graphics device takes longest to make: it starts now, alongside the rest.
        glass_engine::Gpu::prewarm();
        let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
        let fg = GetForegroundWindow();
        let mut list = windows();
        if has("--app") {
            let e = exe_of(fg);
            list.retain(|h| exe_of(*h) == e);
        }
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY), &mut mi);
        let mon = mi.rcMonitor;
        let (pw, ph) = (mon.right - mon.left, mon.bottom - mon.top);
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        for (class, proc) in [(CLASS, wndproc as unsafe extern "system" fn(_, _, _, _) -> _), (STAGE, stageproc)] {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: inst,
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            RegisterClassW(&wc);
        }
        let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
        let hwnd = CreateWindowExW(
            ex,
            CLASS,
            w!("Overview"),
            WS_POPUP,
            mon.left,
            mon.top,
            pw,
            ph,
            None,
            None,
            Some(inst),
            None,
        )?;
        let stage = CreateWindowExW(
            ex | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            STAGE,
            w!(""),
            WS_POPUP,
            mon.left,
            mon.top,
            pw,
            ph,
            Some(hwnd),
            None,
            Some(inst),
            None,
        )?;
        let scale = ui::dpi(hwnd) as f32 / 96.0;
        let look = Look::current();
        let mut panel = Panel::new(hwnd, pw as u32, ph as u32, params(&look), look.palette, WM_BG)?;
        panel.set_shape(0.0, 0.0);
        let (tx, icon_rx) = std::sync::mpsc::channel();
        let raw = hwnd.0 as isize;
        let icons = Icons::start((64.0 * scale) as i32, move |i| {
            if tx.send(i).is_ok() {
                let _ = PostMessageW(Some(HWND(raw as _)), WM_ICON, WPARAM(0), LPARAM(0));
            }
        });
        // EnumWindows is front to back; thumbnails registered later are drawn on top.
        let mut wins: Vec<Win> = list
            .into_iter()
            .map(|h| {
                let r = bounds(h);
                let k = 1.0 / scale;
                let from = Rect {
                    x: (r.left - mon.left) as f32 * k,
                    y: (r.top - mon.top) as f32 * k,
                    w: (r.right - r.left) as f32 * k,
                    h: (r.bottom - r.top) as f32 * k,
                };
                let strip = IsIconic(h).as_bool();
                Win { hwnd: h, title: title(h), exe: exe_of(h), from, to: from, thumb: None, strip }
            })
            .collect();
        for w in wins.iter_mut().rev().filter(|w| !w.strip) {
            w.thumb = thumbnail(stage, w.hwnd);
        }
        APP.set(Some(App {
            hwnd,
            stage,
            panel,
            look,
            text: Text::new()?,
            scale,
            origin: POINT { x: mon.left, y: mon.top },
            size: (pw as f32 / scale, ph as f32 / scale),
            wins,
            sel: None,
            start: qpc(),
            closing: None,
            icons,
            icon_rx,
            bitmaps: Default::default(),
            armed: false,
        }));
        with(|a| {
            let _ = a.origin;
            a.arrange();
            a.paint();
        });
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = ShowWindow(stage, SW_SHOWNOACTIVATE);
        let _ = SetForegroundWindow(hwnd);
        with(|a| {
            a.start = qpc();
            a.armed = true;
            a.dirty();
        });
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = DestroyWindow(stage);
        std::mem::drop(APP.take());
        let _ = DestroyWindow(hwnd);
    }
    Ok(())
}

fn main() {
    platform_windows::log::start("overview", ui::appearance::data_dir());
    if let Err(e) = run() {
        platform_windows::log::fail(&e);
    }
}
