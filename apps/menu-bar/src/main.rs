#![windows_subsystem = "windows"]
//! Menu bar at the top of the primary monitor. Space is reserved through the documented AppBar API
//! and returned on exit. The native taskbar and system tray stay available.
//! menu-bar [--safe] [--quit]
mod bright;
mod calendar;
mod corner;
mod flyout;
mod media;
mod sys;
mod tray;

use flyout::{Flyout, Kind, Status};
use glass_engine::panel::Panel;
use platform_windows::{ComApartment, Handle, wide};
use std::cell::RefCell;
use sys::{Audio, Load, Net, NetWatch, Wake};
use theme::{Backend, GlassParams, Palette, Role};
use ui::lang::t;
use ui::{Canvas, Font, Look, Text, rect};
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*; // a null locale name means the user default
use windows::Win32::Graphics::Direct2D::{D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, ID2D1Bitmap1};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("VitrineMenuBar");
const WM_BG: u32 = WM_APP + 1;
const WM_SYS: u32 = WM_APP + 2;
const WM_BAR: u32 = WM_APP + 3;
const WM_FG: u32 = WM_APP + 4;
/// The foreground window moved or changed size (it may have gone fullscreen).
const WM_FG_MOVED: u32 = WM_APP + 6;
/// The icons of other programs changed.
const WM_TRAY_ICONS: u32 = WM_APP + 5;
/// Room per icon, logical.
const SLOT: f32 = 26.0;
const T_CLOCK: usize = 1;
const T_LOAD: usize = 2;
const T_TIP: usize = 3;
/// Confirms a fullscreen foreground window before the bar goes out of sight.
const T_FULL: usize = 4;
pub const HEIGHT: f32 = 30.0;
/// Width of the show-desktop strip.
const DESKTOP: f32 = 12.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hot {
    Logo,
    App,
    Search,
    Status,
    Clock,
    /// Narrow strip at the very end: show desktop.
    Desktop,
    /// Shows the hidden Windows taskbar for its notification area.
    Tray,
    /// A notification icon of another program, by index into the visible ones.
    Icon(usize),
    /// The icons that do not fit.
    More,
}

pub struct Bar {
    hwnd: HWND,
    panel: Panel,
    look: Look,
    text: Text,
    scale: f32,
    audio: Option<Audio>,
    net: Net,
    app: String,
    load: Load,
    load_text: String,
    registered: bool,
    pop: Option<Flyout>,
    /// The display is kept on until switched off again.
    awake: bool,
    /// Click targets of the last frame: (left, right, what), logical.
    hits: Vec<(f32, f32, Hot)>,
    hot: Option<Hot>,
    _net: Option<NetWatch>,
    /// Notification icons of other programs, when that option is on.
    tray: Option<tray::Host>,
    /// Bitmaps of those icons, with the picture serial they were made from.
    /// Per icon: (picture serial, inked for a light bar, bitmap).
    tray_bitmaps: std::collections::HashMap<(isize, u32), (u64, bool, Option<ID2D1Bitmap1>)>,
    /// Visible icons as last drawn, and those that did not fit.
    shown: Vec<tray::Icon>,
    spare: Vec<tray::Icon>,
    /// The name of the notification icon the pointer rests on.
    tip: Option<ui::menu::Tip>,
    /// A window covers the whole screen (a video, a game, a presentation): the bar is out of sight.
    fullscreen: bool,
    /// Integrated: the left corner (the Vitrine menu, CPU and memory), a window of its own.
    corner: Option<corner::Corner>,
    corner_hot: bool,
    /// Watches the foreground window's moves, to notice it going fullscreen without a change of focus.
    fg_hook: Option<HWINEVENTHOOK>,
}

thread_local!(static BAR: RefCell<Option<Bar>> = const { RefCell::new(None) });
thread_local!(static RAW: RefCell<isize> = const { RefCell::new(0) });

fn with<T>(f: impl FnOnce(&mut Bar) -> T) -> Option<T> {
    BAR.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

/// A plain milky strip: no background source at all, so nothing of the wallpaper's colours shows.
/// `a` is above `b` in z-order.
fn above(a: HWND, b: HWND) -> bool {
    let mut h = b;
    // SAFETY: plain queries.
    while let Ok(p) = unsafe { GetWindow(h, GW_HWNDPREV) } {
        if p == a {
            return true;
        }
        h = p;
    }
    false
}

/// The window is not at `r` (screen pixels) yet.
fn moved(h: HWND, r: RECT) -> bool {
    let mut now = RECT::default();
    // SAFETY: plain query of an own window.
    unsafe {
        let _ = GetWindowRect(h, &mut now);
    }
    now != r
}

/// See `Bar::glass_params`.
fn glass_of(l: &Look) -> GlassParams {
    if l.ap.bar_integrated() && !l.ap.dock_fixed() { l.params(Role::Icons) } else { params(l) }
}

fn params(l: &Look) -> GlassParams {
    GlassParams { backend: Backend::Flat, highlight: 0.0, ..l.params(Role::Text) }
}

/// The bar's palette: almost opaque.
fn milky(p: Palette) -> Palette {
    Palette { flat_strength: 0.985, ..p }
}

unsafe extern "system" fn on_moved(_: HWINEVENTHOOK, _: u32, h: HWND, o: i32, _: i32, _: u32, _: u32) {
    // SAFETY: own window; read-only query.
    unsafe {
        if o == OBJID_WINDOW.0 && GetForegroundWindow() == h {
            let _ = PostMessageW(Some(HWND(RAW.with_borrow(|r| *r) as _)), WM_FG_MOVED, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "system" fn on_fg(_: HWINEVENTHOOK, _: u32, h: HWND, _: i32, _: i32, _: u32, _: u32) {
    // SAFETY: own window.
    unsafe {
        let _ = PostMessageW(Some(HWND(RAW.with_borrow(|r| *r) as _)), WM_FG, WPARAM(0), LPARAM(h.0 as isize));
    }
}

/// Time and short date, for the integrated bar (two lines, as in the Windows taskbar).
fn clock_lines(seconds: bool) -> (String, String) {
    // SAFETY: buffers sized; user's locale formats.
    unsafe {
        let t = GetLocalTime();
        let (mut d, mut c) = ([0u16; 64], [0u16; 64]);
        GetDateFormatEx(ui::lang::locale(), DATE_SHORTDATE, Some(&t), None, Some(&mut d), None);
        GetTimeFormatEx(
            ui::lang::locale(),
            if seconds { TIME_FORMAT_FLAGS(0) } else { TIME_NOSECONDS },
            Some(&t),
            None,
            Some(&mut c),
        );
        (platform_windows::from_wide(&c), platform_windows::from_wide(&d))
    }
}

fn clock(seconds: bool) -> String {
    // SAFETY: buffers sized; user's locale formats.
    unsafe {
        let t = GetLocalTime();
        let (mut d, mut c) = ([0u16; 64], [0u16; 64]);
        let pat = w!("ddd d MMM");
        GetDateFormatEx(ui::lang::locale(), ENUM_DATE_FORMATS_FLAGS(0), Some(&t), pat, Some(&mut d), None);
        GetTimeFormatEx(
            ui::lang::locale(),
            if seconds { TIME_FORMAT_FLAGS(0) } else { TIME_NOSECONDS },
            Some(&t),
            None,
            Some(&mut c),
        );
        format!("{}   {}", platform_windows::from_wide(&d), platform_windows::from_wide(&c))
    }
}

pub fn volume_glyph(v: Option<(f32, bool)>) -> &'static str {
    match v {
        None | Some((_, true)) => "\u{E74F}",
        Some((l, _)) if l < 0.01 => "\u{E992}",
        Some((l, _)) if l < 0.34 => "\u{E993}",
        Some((l, _)) if l < 0.67 => "\u{E994}",
        _ => "\u{E995}",
    }
}

pub fn net_glyph(n: Net) -> &'static str {
    match n {
        Net::Offline => "\u{F384}",
        Net::Wired => "\u{E839}",
        Net::Wireless => "\u{E701}",
    }
}

impl Bar {
    fn dirty(&self) {
        // SAFETY: own window.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
    fn height(&self) -> i32 {
        (self.bar_height() * self.scale).round() as i32
    }
    /// The contents sit in the bottom corners, beside the dock, instead of a bar along the top.
    fn integrated(&self) -> bool {
        self.look.ap.bar_integrated()
    }
    /// Glass of the bar. Integrated beside a floating dock: the dock's own liquid glass; otherwise the milky bar
    /// (over the fixed dock nothing of it is drawn but the contents).
    fn glass_params(&self) -> GlassParams {
        glass_of(&self.look)
    }
    fn palette(&self) -> Palette {
        if self.integrated() && !self.look.ap.dock_fixed() {
            self.look.on_glass(self.panel.backdrop_dark())
        } else {
            milky(self.look.palette)
        }
    }
    /// Show-desktop strip at the far right: only where the bar meets the screen corner.
    fn desktop_strip(&self) -> f32 {
        if self.integrated() && !self.look.ap.dock_fixed() { 0.0 } else { DESKTOP }
    }
    /// Width of the integrated right corner, logical, as `draw` lays it out from the right edge.
    fn right_width(&mut self) -> f32 {
        let (time, date) = clock_lines(self.look.ap.bar_seconds);
        let cw = Canvas::measure_with(&mut self.text, 3, Font::Body, &time)
            .unwrap_or(60.0)
            .max(Canvas::measure_with(&mut self.text, 12, Font::Small, &date).unwrap_or(70.0));
        let bat = if sys::battery().is_some() { 62.0 } else { 0.0 };
        let awake = if self.awake { 30.0 } else { 0.0 };
        let windows_tray = if self.look.ap.replace_taskbar && !ui::appearance::safe_mode() && !self.look.ap.tray_icons {
            34.0
        } else {
            0.0
        };
        let chevron = if self.tray.is_some() { 38.0 } else { 8.0 };
        self.desktop_strip() + 14.0 + cw + 18.0 + 64.0 + bat + awake + windows_tray + chevron + 8.0
    }
    /// The left corner window, at the screen's bottom left.
    fn place_corner(&mut self, m: RECT, gap: i32) -> Result<()> {
        let fixed = self.look.ap.dock_fixed();
        let new = self.corner.is_none();
        if new {
            let c = corner::Corner::new(self.hwnd, self.glass_params(), self.palette())?;
            c.panel.prepare();
            self.corner = Some(c);
        }
        let (scale, h, load) = (self.scale, self.height(), self.load_text.clone());
        let radius = if fixed { 0.0 } else { self.look.ap.radius.min(self.bar_height() / 2.0) * scale };
        let full = self.fullscreen;
        let Some(c) = &mut self.corner else { return Ok(()) };
        let w = (c.width(&load) * scale).round() as i32;
        c.panel.set_bare(fixed);
        if c.panel.size() != (w as u32, h as u32) {
            c.panel.resize(w as u32, h as u32)?;
        }
        c.panel.set_rect([0.0, 0.0, w as f32, h as f32], radius);
        if !full {
            // SAFETY: own window.
            unsafe {
                let at = RECT {
                    left: m.left + gap,
                    top: m.bottom - gap - h,
                    right: m.left + gap + w,
                    bottom: m.bottom - gap,
                };
                if moved(c.hwnd, at) || !IsWindowVisible(c.hwnd).as_bool() {
                    SetWindowPos(c.hwnd, None, at.left, at.top, w, h, SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW)?;
                }
            }
        }
        // Just below the right corner, so that the fixed dock, which goes below the left one, is under both;
        // without raising the right one (that would raise its panels over a program's menu).
        // SAFETY: plain query; own windows.
        unsafe {
            if GetWindow(self.hwnd, GW_HWNDNEXT).ok() != Some(c.hwnd) {
                let _ = SetWindowPos(c.hwnd, Some(self.hwnd), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            // The fixed dock under both corners, whatever raised it meanwhile: it goes below the left corner
            // (nothing of ours is raised, so a menu opened from the tray grid stays on top).
            if fixed
                && let Ok(dock) = FindWindowW(w!("VitrineDock"), None)
                && above(dock, c.hwnd)
            {
                let _ = SetWindowPos(dock, Some(c.hwnd), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
        c.panel.moved()?;
        // Prepared out of sight; shown once it is in place (its first frame follows with the bar's).
        if new && !full {
            c.panel.reveal();
        }
        Ok(())
    }
    /// Logical height: the top bar's, or the fixed dock's when integrated.
    fn bar_height(&self) -> f32 {
        if self.integrated() { self.look.ap.fixed_bar_height() } else { HEIGHT }
    }
    fn bar_data(&self) -> APPBARDATA {
        APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: self.hwnd,
            uCallbackMessage: WM_BAR,
            uEdge: ABE_TOP,
            ..Default::default()
        }
    }

    fn place(&mut self) -> Result<()> {
        // SAFETY: AppBar protocol; own window.
        unsafe {
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let m = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
            let _ = GetMonitorInfoW(m, &mut mi);
            let mut r = mi.rcMonitor;
            r.bottom = r.top + self.height();
            let integrated = self.integrated();
            let fixed = self.look.ap.dock_fixed();
            // Beside a floating dock the corners float too, as pills the dock's distance from the edges.
            let gap = if fixed { 0 } else { (6.0 * self.scale).round() as i32 };
            let pill =
                if integrated && !fixed { self.look.ap.radius.min(self.bar_height() / 2.0) * self.scale } else { 0.0 };
            if integrated {
                // The right corner, as wide as its contents; over the fixed dock it is drawn on its glass.
                let m = mi.rcMonitor;
                let w = (self.right_width() * self.scale).round() as i32;
                r = RECT {
                    left: m.right - gap - w,
                    top: m.bottom - gap - self.height(),
                    right: m.right - gap,
                    bottom: m.bottom - gap,
                };
                self.release();
                self.panel.set_bare(fixed);
                self.place_corner(m, gap)?;
            } else {
                self.panel.set_bare(false);
                self.corner = None;
            }
            if integrated {
            } else if self.look.ap.bar_reserve {
                let mut d = self.bar_data();
                if !self.registered {
                    self.registered = SHAppBarMessage(ABM_NEW, &mut d) != 0;
                }
                d.rc = r;
                SHAppBarMessage(ABM_QUERYPOS, &mut d);
                d.rc.bottom = d.rc.top + self.height();
                SHAppBarMessage(ABM_SETPOS, &mut d);
                r = d.rc;
            } else {
                self.release();
            }
            let (w, h) = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
            if self.panel.size() != (w, h) {
                self.panel.resize(w, h)?;
            }
            self.panel.set_rect([0.0, 0.0, w as f32, h as f32], pill);
            if self.fullscreen {
                // Stays out of sight; placed again when the fullscreen window goes.
                return Ok(());
            }
            // Only when something changed, and without raising it: it is topmost from the start, and raising it
            // would raise its panels too (they are owned by it), over a program's menu opened from the tray grid.
            if moved(self.hwnd, r) {
                SetWindowPos(self.hwnd, None, r.left, r.top, w as i32, h as i32, SWP_NOACTIVATE | SWP_NOZORDER)?;
            }
        }
        self.panel.moved()
    }

    /// Gives the reserved space back.
    fn release(&mut self) {
        if std::mem::take(&mut self.registered) {
            // SAFETY: own registration.
            unsafe {
                SHAppBarMessage(ABM_REMOVE, &mut self.bar_data());
            }
        }
    }

    fn timers(&self) {
        // SAFETY: own window.
        unsafe {
            let t = GetLocalTime();
            // Wake on the next full second or minute instead of polling.
            let ms = if self.look.ap.bar_seconds {
                1000 - t.wMilliseconds as u32
            } else {
                60_000 - t.wSecond as u32 * 1000 - t.wMilliseconds as u32
            };
            let _ = SetTimer(Some(self.hwnd), T_CLOCK, ms + 5, None);
            if self.look.ap.bar_system {
                let _ = SetTimer(Some(self.hwnd), T_LOAD, 2000, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), T_LOAD);
            }
        }
    }

    fn foreground(&mut self, h: HWND) {
        let n = app_name(h);
        // Our own panels are not "the active application".
        if !n.is_empty() && n != self.app {
            self.app = n;
            self.dirty();
        }
        self.watch(h);
        self.check_fullscreen();
    }

    /// Follows moves of the foreground window only: a video goes fullscreen without a change of focus.
    fn watch(&mut self, h: HWND) {
        // SAFETY: hooks owned by this thread; out of context.
        unsafe {
            if let Some(k) = self.fg_hook.take() {
                let _ = UnhookWinEvent(k);
            }
            let mut pid = 0;
            let tid = GetWindowThreadProcessId(h, Some(&mut pid));
            if tid == 0 || pid == std::process::id() {
                return;
            }
            let k = SetWinEventHook(
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_OBJECT_LOCATIONCHANGE,
                None,
                Some(on_moved),
                pid,
                tid,
                WINEVENT_OUTOFCONTEXT,
            );
            self.fg_hook = (!k.is_invalid()).then_some(k);
        }
    }

    /// Out of sight while the foreground window covers the bar's screen, as the taskbar does; Explorer's own
    /// notice of fullscreen windows does not reach a bar while the Windows taskbar is hidden.
    fn check_fullscreen(&mut self) {
        let full = Self::fullscreen_now();
        // SAFETY: own window's timer.
        unsafe {
            if full && !self.fullscreen {
                // Hidden only once it lasts: switching windows or showing the desktop briefly brings screen-sized
                // shell windows (ForegroundStaging, the switcher, Start) to the front, and hiding at once made the
                // corners flicker away and back.
                let _ = SetTimer(Some(self.hwnd), T_FULL, 300, None);
                return;
            }
            let _ = KillTimer(Some(self.hwnd), T_FULL);
        }
        self.set_fullscreen(full);
    }

    /// The timer of `check_fullscreen` ran out: hidden if the window is still fullscreen.
    fn confirm_fullscreen(&mut self) {
        // SAFETY: own one-shot timer.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_FULL);
        }
        let full = Self::fullscreen_now();
        self.set_fullscreen(full);
    }

    /// Whether the foreground window covers the primary screen, not counting the shell's own windows.
    fn fullscreen_now() -> bool {
        // SAFETY: read-only queries.
        unsafe {
            let f = GetForegroundWindow();
            let mut r = RECT::default();
            let _ = GetWindowRect(f, &mut r);
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY), &mut mi);
            let m = mi.rcMonitor;
            let mut b = [0u16; 64];
            let n = GetClassNameW(f, &mut b);
            let c = platform_windows::from_wide(&b[..n.max(0) as usize]);
            let shell = matches!(
                c.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "VitrineDock"
                    | ""
                    | "ForegroundStaging"
                    | "MultitaskingViewFrame"
                    | "TaskSwitcherWnd"
                    | "XamlExplorerHostIslandWindow"
                    | "Windows.UI.Core.CoreWindow"
                    | "NotifyIconOverflowWindow"
                    | "TopLevelWindowForOverflowXamlIsland"
            ) || c.starts_with("VitrineMenuBar");
            // Out of sight or cloaked (another virtual desktop, a suspended app): nothing covers the bar.
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(f, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
            let hidden = !IsWindowVisible(f).as_bool() || cloaked != 0;
            // A maximised window with a title bar is not fullscreen, even where it reaches the top.
            let zoomed = IsZoomed(f).as_bool() && GetWindowLongW(f, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0;
            !f.0.is_null()
                && !shell
                && !hidden
                && !zoomed
                && r.left <= m.left
                && r.top <= m.top
                && r.right >= m.right
                && r.bottom >= m.bottom
        }
    }

    fn set_fullscreen(&mut self, full: bool) {
        if full == self.fullscreen {
            return;
        }
        self.fullscreen = full;
        if full {
            self.pop = None;
            self.hide_tip();
            self.panel.park();
            if let Some(c) = &self.corner {
                c.panel.park();
            }
        } else {
            let _ = self.place();
            self.panel.resume(std::time::Duration::from_millis(150));
            self.paint();
            self.panel.reveal();
            if let Some(c) = &self.corner {
                c.panel.reveal();
            }
        }
    }

    fn paint(&mut self) {
        if self.draw().is_err() {
            let (w, h) = self.panel.size();
            if self.panel.recreate(w, h).and_then(|()| self.draw()).is_err() {
                // SAFETY: ends our loop; the supervisor restarts us.
                unsafe { PostQuitMessage(2) };
            }
        }
    }

    fn draw(&mut self) -> Result<()> {
        let pal = self.palette();
        self.panel.set_palette(pal);
        let (s, fg) = (self.scale, pal.text);
        let w = self.panel.size().0 as f32 / s;
        let (app, hot) = (self.app.clone(), self.hot);
        let vol = self.audio.as_ref().and_then(Audio::get);
        let (net, load, time) = (self.net, self.load_text.clone(), clock(self.look.ap.bar_seconds));
        let integrated = self.integrated();
        let lines = clock_lines(self.look.ap.bar_seconds);
        let hh = self.bar_height();
        let desk = self.desktop_strip();
        let (bat, awake) = (sys::battery(), self.awake);
        // Icons of other programs, newest last, with bitmaps made for those that changed.
        let icons: Vec<tray::Icon> = self
            .tray
            .as_ref()
            .map(|t| {
                t.icons
                    .lock()
                    .map(|v| v.iter().filter(|i| !i.hidden && i.icon != 0).cloned().collect())
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        let n = (16.0 * s).round() as i32;
        // A light bar: white icons made for the dark taskbar get the text colour.
        let light = fg.iter().sum::<f32>() < 1.5;
        for i in &icons {
            let key = (i.hwnd, i.id);
            if self.tray_bitmaps.get(&key).is_none_or(|b| (b.0, b.1) != (i.serial, light)) {
                let b = tray::pixels(i.icon, n).and_then(|mut px| {
                    if light {
                        tray::ink_light(&mut px, fg);
                    }
                    ui::bitmap(self.panel.d2d(), &px, n as u32, n as u32).ok()
                });
                self.tray_bitmaps.insert(key, (i.serial, light, b));
            }
        }
        self.tray_bitmaps.retain(|k, _| icons.iter().any(|i| (i.hwnd, i.id) == *k));
        let bitmaps = &self.tray_bitmaps;
        let mut shown = vec![];
        let mut spare = vec![];
        // Only while the Windows taskbar is hidden; then its tray icons are reached from here.
        let tray = self.look.ap.replace_taskbar && !ui::appearance::safe_mode() && !self.look.ap.tray_icons;
        let (text, accent) = (&mut self.text, self.look.accent);
        let mut hits = vec![];
        self.panel.render(|dc| {
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::scale(s, s)) };
            let mut c = Canvas { dc, text };
            let mut mark = |c: &Canvas, l: f32, r: f32, what: Hot| -> Result<()> {
                hits.push((l, r, what));
                if hot == Some(what) {
                    c.rrect(rect(l, 3.0, r - l, hh - 6.0), 7.0, fg, 0.14)?;
                }
                Ok(())
            };
            // Integrated: the Vitrine menu, CPU and memory are in the left corner's own window.
            if !integrated {
                mark(&c, 8.0, 40.0, Hot::Logo)?;
                c.label(1, Font::Glyph, "\u{E9F5}", rect(15.0, 0.0, 24.0, hh), fg)?;

                let tw = c.measure(2, Font::Title, &app)?.min(420.0);
                mark(&c, 44.0, 64.0 + tw, Hot::App)?;
                c.label(2, Font::Title, &app, rect(54.0, 0.0, 420.0, hh), fg)?;
            }
            // Right side, laid out from the edge inwards.
            let cw = c.measure(3, Font::Body, &time)?;
            let end = w - desk;
            if desk > 0.0 {
                hits.push((end, w + 1.0, Hot::Desktop));
                if hot == Some(Hot::Desktop) {
                    c.rrect(rect(end, 0.0, desk, hh), 0.0, fg, 0.16)?;
                }
                c.rrect(rect(end, 6.0, 1.0, hh - 12.0), 0.0, fg, 0.35)?;
            }
            let mut mark = |c: &Canvas, l: f32, r: f32, what: Hot| -> Result<()> {
                hits.push((l, r, what));
                if hot == Some(what) {
                    c.rrect(rect(l, 3.0, r - l, hh - 6.0), 7.0, fg, 0.14)?;
                }
                Ok(())
            };
            let mut x;
            if integrated {
                // Time over date, right-aligned, as in the Windows taskbar.
                let tw = c.measure(3, Font::Body, &lines.0)?;
                let dw = c.measure(12, Font::Small, &lines.1)?;
                let cw = tw.max(dw);
                x = end - 14.0 - cw;
                mark(&c, x - 10.0, end - 4.0, Hot::Clock)?;
                c.label(3, Font::Body, &lines.0, rect(end - 14.0 - tw, hh / 2.0 - 18.0, tw + 4.0, 18.0), fg)?;
                c.label(12, Font::Small, &lines.1, rect(end - 14.0 - dw, hh / 2.0, dw + 4.0, 18.0), fg)?;
            } else {
                x = end - 14.0 - cw;
                mark(&c, x - 10.0, end - 4.0, Hot::Clock)?;
                c.label(3, Font::Body, &time, rect(x, 0.0, cw + 4.0, hh), fg)?;
            }
            x -= 18.0;
            let right = x;
            let mut left = x - 64.0;
            if bat.is_some() {
                left -= 62.0;
            }
            mark(&c, left - 8.0, right, Hot::Status)?;
            x = left;
            c.label(4, Font::Glyph, net_glyph(net), rect(x, 0.0, 24.0, hh), fg)?;
            c.label(5, Font::Glyph, volume_glyph(vol), rect(x + 32.0, 0.0, 24.0, hh), fg)?;
            if let Some((p, charging)) = bat {
                // Battery glyphs run E850..E85A by tenths; charging variants start at E85A.
                let g = char::from_u32(if charging { 0xE85A } else { 0xE850 } + p as u32 / 10)
                    .unwrap_or('\u{E83F}')
                    .to_string();
                c.label(6, Font::Glyph, &g, rect(x + 64.0, 0.0, 24.0, hh), fg)?;
                c.label(7, Font::Small, &format!("{p}%"), rect(x + 90.0, 0.0, 40.0, hh), fg)?;
            }
            if awake {
                left -= 30.0;
                c.label(10, Font::Icon, "\u{E7E8}", rect(left, 0.0, 24.0, hh), fg)?;
            }
            if tray {
                left -= 34.0;
                mark(&c, left - 2.0, left + 28.0, Hot::Tray)?;
                c.label(11, Font::Icon, "\u{E70E}", rect(left + 6.0, 0.0, 24.0, hh), fg)?;
            }
            if integrated {
                // No search here; the icons of other programs wait behind one button, left of the status.
                x = left - 4.0;
            } else {
                x = left - 46.0;
                mark(&c, x - 4.0, x + 30.0, Hot::Search)?;
                c.label(8, Font::Glyph, "\u{E721}", rect(x + 4.0, 0.0, 24.0, hh), fg)?;
            }
            // Notification icons, from the search glyph leftwards, as far as there is room.
            if !icons.is_empty() {
                let room = ((x - 12.0 - (w * 0.45)) / SLOT).floor().max(1.0) as usize;
                let fit = if integrated {
                    0
                } else if icons.len() > room {
                    room - 1
                } else {
                    icons.len()
                };
                let mut ix = x - 8.0;
                if fit < icons.len() {
                    ix -= SLOT;
                    mark(&c, ix, ix + SLOT - 2.0, Hot::More)?;
                    // Integrated: a chevron, as the Windows taskbar's.
                    let g = if integrated { "\u{E70E}" } else { "\u{E712}" };
                    c.label(20, Font::Icon, g, rect(ix + 5.0, 0.0, 20.0, hh), fg)?;
                    spare = icons[..icons.len() - fit].to_vec();
                }
                for (k, i) in icons[icons.len() - fit..].iter().rev().enumerate() {
                    ix -= SLOT;
                    mark(&c, ix, ix + SLOT - 2.0, Hot::Icon(fit - 1 - k))?;
                    if let Some((_, _, Some(b))) = bitmaps.get(&(i.hwnd, i.id)) {
                        let r = rect(ix + 5.0, (hh - 16.0) / 2.0, 16.0, 16.0);
                        // SAFETY: inside BeginDraw/EndDraw.
                        unsafe {
                            dc.DrawBitmap(b, Some(&r), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None)
                        };
                    }
                }
                shown = icons[icons.len() - fit..].to_vec();
                // What comes further left starts where the icons end.
                x = ix + 12.0;
            }
            if !load.is_empty() && !integrated {
                let lw = c.measure(9, Font::Small, &load)?;
                c.label(9, Font::Small, &load, rect(x - 20.0 - lw, 0.0, lw + 4.0, hh), fg)?;
            }
            let _ = accent;
            if !integrated {
                c.rrect(rect(0.0, hh - 1.0, w, 1.0), 0.0, fg, 0.10)?;
            }
            // SAFETY: as above.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::identity()) };
            Ok(())
        })?;
        self.hits = hits;
        self.shown = shown;
        self.spare = spare;
        self.publish_places();
        let (scale, hh, load, hot) = (self.scale, self.bar_height(), self.load_text.clone(), self.corner_hot);
        if let Some(c) = &mut self.corner {
            c.draw(scale, hh, &load, fg, hot)?;
        }
        Ok(())
    }

    /// Tells the tray where each icon is, for programs that ask (`Shell_NotifyIconGetRect`).
    fn publish_places(&self) {
        let mut wr = RECT::default();
        // SAFETY: own window.
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut wr);
        }
        let place = |what: Hot| {
            self.hits.iter().find(|h| h.2 == what).map(|&(l, r, _)| RECT {
                left: wr.left + (l * self.scale) as i32,
                top: wr.top,
                right: wr.left + (r * self.scale) as i32,
                bottom: wr.bottom,
            })
        };
        let mut v = vec![];
        for (k, i) in self.shown.iter().enumerate() {
            if let Some(r) = place(Hot::Icon(k)) {
                v.push((i.hwnd, i.id, i.guid, r));
            }
        }
        if let Some(r) = place(Hot::More) {
            v.extend(self.spare.iter().map(|i| (i.hwnd, i.id, i.guid, r)));
        }
        tray::set_places(v);
    }

    /// The name of the notification icon under the pointer, below it.
    fn show_tip(&mut self) {
        let Some(Hot::Icon(k)) = self.hot else { return };
        let Some(text) = self.shown.get(k).map(|i| i.tip.clone()) else { return };
        let Some(&(l, r, _)) = self.hits.iter().find(|x| x.2 == Hot::Icon(k)) else { return };
        if self.tip.is_none() {
            self.tip = ui::menu::Tip::new();
        }
        let mut wr = RECT::default();
        // SAFETY: own window.
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut wr);
        }
        let at = POINT { x: wr.left + ((l + r) / 2.0 * self.scale) as i32, y: wr.bottom };
        if let Some(t) = &mut self.tip {
            t.show(self.hwnd, at, &text);
        }
    }

    fn hide_tip(&mut self) {
        if let Some(t) = &mut self.tip {
            t.hide();
        }
    }

    /// A click on a notification icon, passed on to its program.
    fn icon_click(&self, k: usize, right: bool, double: bool) {
        let Some(i) = self.shown.get(k) else { return };
        let mut p = POINT::default();
        // SAFETY: plain query.
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        tray::click(i, right, double, p);
    }

    fn at(&self, l: LPARAM) -> Option<Hot> {
        let x = (l.0 & 0xFFFF) as i16 as f32 / self.scale;
        self.hits.iter().find(|h| x >= h.0 && x < h.1).map(|h| h.2)
    }

    fn restyle(&mut self) {
        self.look = Look::current();
        self.panel.restyle(self.glass_params(), self.look.palette);
        self.panel.reset_background();
        self.corner = None;
        let _ = self.place();
        self.timers();
        if !self.look.ap.bar_system {
            self.load_text.clear();
        }
        if let Some(p) = &mut self.pop {
            p.restyle(&self.look);
        }
        // Experimental: icons of other programs in the bar.
        let want = self.look.ap.tray_icons && !ui::appearance::safe_mode();
        if want && self.tray.is_none() {
            self.tray = Some(tray::Host::start(self.hwnd, WM_TRAY_ICONS));
        } else if !want && self.tray.is_some() {
            self.tray = None;
            self.tray_bitmaps.clear();
        }
        self.dirty();
    }

    fn status(&self) -> Status {
        Status { vol: self.audio.as_ref().and_then(Audio::get), net: self.net, awake: self.awake }
    }
    /// The icons that do not fit, in a grid above or below the chevron, as in the Windows taskbar.
    fn tray_grid(&mut self) {
        // The chevron again: closes the grid.
        if let Some(p) = &self.pop
            && (p.showing() == Some(Kind::Tray) || p.just_closed(Kind::Tray))
        {
            p.dismiss();
            return;
        }
        let fg = self.palette().text;
        let light = fg.iter().sum::<f32>() < 1.5;
        let entries: Vec<flyout::TrayEntry> = self
            .spare
            .iter()
            .map(|i| {
                let name = if i.tip.is_empty() {
                    t("Notification icon").to_string()
                } else {
                    i.tip.lines().next().unwrap_or("").to_string()
                };
                let n = (16.0 * self.scale).round() as i32;
                let px = tray::pixels(i.icon, n).map(|mut px| {
                    if light {
                        tray::ink_light(&mut px, fg);
                    }
                    (px, n)
                });
                (name, px, i.hwnd)
            })
            .collect();
        let Some(&(l, r, _)) = self.hits.iter().find(|h| h.2 == Hot::More) else { return };
        let mut wr = RECT::default();
        // SAFETY: own window.
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut wr);
        }
        if self.pop.is_none() {
            self.pop = Flyout::new(self.hwnd, &self.look, self.scale).ok();
        }
        let (st, up) = (self.status(), self.integrated());
        // Hangs from the chevron's right end.
        let right = wr.left + ((r + 8.0) * self.scale) as i32;
        // Centred on the chevron.
        let centre = wr.left + ((l + r) / 2.0 * self.scale) as i32;
        if let Some(p) = &mut self.pop {
            p.set_tray(entries, centre);
            p.toggle(Kind::Tray, right, if up { wr.top } else { wr.bottom }, st, up);
        }
    }

    fn flyout(&mut self, k: Kind) {
        let mut r = RECT::default();
        // SAFETY: own window.
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut r);
        }
        if self.pop.is_none() {
            self.pop = Flyout::new(self.hwnd, &self.look, self.scale).ok();
        }
        let st = self.status();
        let up = self.integrated();
        if let Some(p) = &mut self.pop {
            p.toggle(k, r.right, if up { r.top } else { r.bottom }, st, up);
        }
    }
}

/// FileDescription of the process behind a window; empty for shell surfaces and our own windows.
fn app_name(h: HWND) -> String {
    let mut pid = 0;
    // SAFETY: handle closed by RAII; buffers sized by the APIs.
    unsafe {
        let mut cls = [0u16; 64];
        let k = GetClassNameW(h, &mut cls);
        let cls = platform_windows::from_wide(&cls[..k.max(0) as usize]);
        if matches!(cls.as_str(), "Progman" | "WorkerW") {
            return t("Desktop").into();
        }
        if cls.is_empty() || cls.starts_with("Shell_") || cls == "VitrineDock" || cls.starts_with("VitrineMenuBar") {
            return String::new();
        }
        GetWindowThreadProcessId(h, Some(&mut pid));
        // UWP windows are hosted by ApplicationFrameHost: the title is the better name.
        if cls == "ApplicationFrameWindow" {
            let mut t = [0u16; 128];
            let k = GetWindowTextW(h, &mut t);
            return platform_windows::from_wide(&t[..k.max(0) as usize]);
        }
        match cls.as_str() {
            "VitrineExplorer" => return t("Files").into(),
            "VitrineSettings" => return t("Settings").into(),
            _ if cls.starts_with("Vitrine") => return String::new(),
            _ => {}
        }
        process_name(pid)
    }
}

/// FileDescription of a process, else its file name.
pub fn process_name(pid: u32) -> String {
    use windows::Win32::Storage::FileSystem::*;
    use windows::Win32::System::Threading::*;
    let mut b = [0u16; 1024];
    let mut n = b.len() as u32;
    // SAFETY: handle closed by RAII; buffers sized by the APIs.
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let p = Handle(p);
        if QueryFullProcessImageNameW(p.0, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n).is_err() {
            return String::new();
        }
        let exe = platform_windows::from_wide(&b[..n as usize]);
        let stem = exe.rsplit('\\').next().unwrap_or("").trim_end_matches(".exe").to_string();
        let wexe = wide(&exe);
        let size = GetFileVersionInfoSizeW(PCWSTR(wexe.as_ptr()), None);
        let mut v = vec![0u8; size as usize];
        if size == 0 || GetFileVersionInfoW(PCWSTR(wexe.as_ptr()), None, size, v.as_mut_ptr().cast()).is_err() {
            return stem;
        }
        let (mut q, mut len) = (std::ptr::null_mut(), 0);
        if !VerQueryValueW(v.as_ptr().cast(), w!("\\VarFileInfo\\Translation"), &mut q, &mut len).as_bool() || len < 4 {
            return stem;
        }
        let key = wide(&format!(
            "\\StringFileInfo\\{:04x}{:04x}\\FileDescription",
            *(q as *const u16),
            *(q as *const u16).add(1)
        ));
        if !VerQueryValueW(v.as_ptr().cast(), PCWSTR(key.as_ptr()), &mut q, &mut len).as_bool() || len == 0 {
            return stem;
        }
        let d = platform_windows::from_wide(std::slice::from_raw_parts(q as *const u16, len as usize));
        if d.trim().is_empty() { stem } else { d.trim().to_string() }
    }
}

fn logo_menu(h: HWND) {
    let items = [
        (1, "Appearance settings…"),
        (2, "Search"),
        (3, "Files"),
        (0, ""),
        (4, "Windows Settings"),
        (5, "Task Manager"),
        (0, ""),
        (6, "Lock screen"),
        (8, "Sleep"),
        (9, "Sign out…"),
        (10, "Restart…"),
        (11, "Shut down…"),
        (0, ""),
        (7, "Quit Vitrine (restore native shell only)"),
    ];
    let look = Look::current();
    // Live glass hides from captures; this makes it visible to whoever watches the screen.
    let share =
        (!look.plain && look.ap.preset.params().backend == theme::Backend::Dda).then_some(look.ap.in_screenshots);
    // SAFETY: menu destroyed; owner is our window.
    let id = unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        for (id, s) in items {
            let w = wide(t(s));
            let f = if id == 0 { MF_SEPARATOR } else { MF_STRING };
            let _ = AppendMenuW(m, f, id, PCWSTR(w.as_ptr()));
            if id == 1
                && let Some(on) = share
            {
                let w = wide(t(if look.remote {
                    "Visible when sharing (on for Remote Desktop)"
                } else {
                    "Visible when sharing"
                }));
                let f = if on { MF_STRING | MF_CHECKED } else { MF_STRING };
                let _ = AppendMenuW(m, f, 12, PCWSTR(w.as_ptr()));
            }
        }
        let mut r = RECT::default();
        let _ = GetWindowRect(h, &mut r);
        let _ = SetForegroundWindow(h);
        let id = ui::menu::track(h, m, r.left + 8, r.bottom);
        let _ = DestroyMenu(m);
        id.0
    };
    use ui::shell::{Action, run};
    match id {
        1 => ui::appearance::launch("settings.exe", &[]),
        2 => ui::appearance::launch("search.exe", &["--show"]),
        3 => ui::appearance::launch("vitrine-explorer.exe", &[]),
        4 => run(Action::Open, "ms-settings:".into()),
        5 => run(Action::Open, "taskmgr.exe".into()),
        // SAFETY: documented call.
        6 => unsafe {
            let _ = windows::Win32::System::Shutdown::LockWorkStation();
        },
        7 => ui::appearance::launch("vitrine.exe", &["--quit"]),
        12 if !ui::appearance::safe_mode() => {
            let _ = ui::appearance::update(|a| a.in_screenshots = !a.in_screenshots);
        }
        // SAFETY: documented call; allows wake timers and asks applications first.
        8 => unsafe {
            let _ = windows::Win32::System::Power::SetSuspendState(false, false, false);
        },
        9..=11 => {
            let (arg, what) = match id {
                9 => ("/l", "Sign out now? Unsaved work may be lost."),
                10 => ("/r", "Restart this computer now? Unsaved work may be lost."),
                _ => ("/s", "Shut down this computer now? Unsaved work may be lost."),
            };
            let title = match arg {
                "/l" => t("Sign out…"),
                "/r" => t("Restart…"),
                _ => t("Shut down…"),
            };
            let ok = ui::menu::ask(h, title.trim_end_matches('…'), t(what), title.trim_end_matches('…'), t("Cancel"));
            if ok {
                let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
                let mut c = std::process::Command::new(format!("{root}\\System32\\shutdown.exe"));
                c.arg(arg);
                if arg != "/l" {
                    c.args(["/t", "0"]);
                }
                let _ = c.spawn();
            }
        }
        _ => {}
    }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_PAINT => {
            with(Bar::paint);
            // SAFETY: own window.
            unsafe {
                let _ = ValidateRect(Some(h), None);
            }
        }
        WM_BG => {
            with(|b| {
                if b.panel.on_background(w.0).unwrap_or(true) {
                    b.dirty()
                }
            });
        }
        flyout::WM_TRAY_PICK => {
            let (k, right) = (w.0, l.0 == 1);
            if let Some(Some(i)) = with(|b| b.spare.get(k).cloned()) {
                let mut p = POINT::default();
                // SAFETY: plain query.
                unsafe {
                    let _ = GetCursorPos(&mut p);
                }
                tray::click(&i, right, false, p);
            }
        }
        corner::WM_CORNER => {
            with(|b| match w.0 {
                0 | 1 => {
                    let hot = w.0 == 1;
                    if b.corner_hot != hot {
                        b.corner_hot = hot;
                        b.dirty();
                    }
                }
                4 => {
                    if let Some(p) = &b.pop {
                        p.dismiss();
                    }
                }
                3 => {
                    let new = b.corner.as_mut().is_some_and(|c| c.panel.on_background(l.0 as usize).unwrap_or(true));
                    if new {
                        b.dirty()
                    }
                }
                _ => {}
            });
            if w.0 == 2 {
                logo_menu(h);
                with(|b| {
                    b.corner_hot = false;
                    b.dirty();
                });
            }
        }
        WM_SYS => {
            with(|b| {
                match w.0 {
                    sys::DEVICE => {
                        if let Some(a) = &mut b.audio {
                            a.attach()
                        }
                    }
                    sys::NETWORK => b.net = sys::network(),
                    sys::MIC => {
                        if let Some(p) = &mut b.pop {
                            p.mic_changed();
                        }
                    }
                    _ => {}
                }
                let st = b.status();
                if let Some(p) = &mut b.pop {
                    p.update(st);
                }
                b.dirty();
            });
        }
        WM_FG => {
            with(|b| b.foreground(HWND(l.0 as _)));
        }
        WM_FG_MOVED => {
            with(Bar::check_fullscreen);
        }
        WM_TIMER => {
            with(|b| {
                if w.0 == T_TIP {
                    // SAFETY: own one-shot timer.
                    unsafe {
                        let _ = KillTimer(Some(h), T_TIP);
                    }
                    b.show_tip();
                    return;
                } else if w.0 == T_FULL {
                    b.confirm_fullscreen();
                    return;
                } else if w.0 == T_LOAD {
                    if let Some((c, m)) = b.load.sample() {
                        b.load_text = format!("CPU {c}%   RAM {m}%");
                    }
                } else {
                    b.timers();
                }
                if b.integrated() {
                    let _ = b.place();
                }
                b.dirty();
            });
        }
        WM_BAR => {
            // SAFETY: own window.
            unsafe {
                match w.0 as u32 {
                    ABN_POSCHANGED => {
                        with(|b| {
                            let _ = b.place();
                        });
                    }
                    ABN_FULLSCREENAPP => {
                        let z = if l.0 != 0 { HWND_BOTTOM } else { HWND_TOPMOST };
                        let _ = SetWindowPos(h, Some(z), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    }
                    _ => {}
                }
            }
        }
        WM_MOUSEMOVE => {
            with(|b| {
                let hot = b.at(l);
                if hot != b.hot {
                    b.hot = hot;
                    b.dirty();
                    b.hide_tip();
                    if matches!(hot, Some(Hot::Icon(_))) {
                        // SAFETY: own window.
                        unsafe {
                            let _ = SetTimer(Some(h), T_TIP, 450, None);
                        }
                    }
                    use windows::Win32::UI::Input::KeyboardAndMouse::*;
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: h,
                        ..Default::default()
                    };
                    // SAFETY: own window.
                    unsafe {
                        let _ = TrackMouseEvent(&mut t);
                    }
                }
            });
        }
        // WM_MOUSELEAVE
        0x02A3 => {
            with(|b| {
                b.hot = None;
                b.dirty();
                b.hide_tip();
            });
        }
        WM_TRAY_ICONS => {
            with(|b| b.dirty());
        }
        WM_RBUTTONUP => {
            with(|b| b.hide_tip());
            if let Some(Some(Hot::Icon(k))) = with(|b| b.at(l)) {
                with(|b| b.icon_click(k, true, false));
            }
        }
        WM_LBUTTONDBLCLK => {
            with(|b| b.hide_tip());
            if let Some(Some(Hot::Icon(k))) = with(|b| b.at(l)) {
                with(|b| b.icon_click(k, false, true));
            }
        }
        WM_LBUTTONUP => {
            with(|b| b.hide_tip());
            let hot = with(|b| b.at(l)).flatten();
            match hot {
                Some(Hot::Icon(k)) => {
                    with(|b| b.icon_click(k, false, false));
                }
                Some(Hot::More) => {
                    with(Bar::tray_grid);
                }
                Some(Hot::Logo) => logo_menu(h),
                Some(Hot::Search) => ui::appearance::launch("search.exe", &["--show"]),
                Some(Hot::Status) => {
                    with(|b| b.flyout(Kind::Control));
                }
                Some(Hot::Desktop) => ui::actions::show_desktop(),
                Some(Hot::Tray) => {
                    if let Some(d) = ui::appearance::find("VitrineDock") {
                        // SAFETY: posting to another window only fails if it is gone. WM_APP + 25 is the dock's WM_TRAY.
                        unsafe {
                            let _ = PostMessageW(Some(d), WM_APP + 25, WPARAM(0), LPARAM(0));
                        }
                    }
                }
                Some(Hot::Clock) => {
                    with(|b| b.flyout(Kind::Today));
                }
                // Anywhere else on the bar: an open panel closes, as a click outside it does.
                _ => {
                    with(|b| {
                        if let Some(p) = &b.pop {
                            p.dismiss();
                        }
                    });
                }
            }
        }
        WM_MOUSEWHEEL => {
            let d = (w.0 >> 16) as i16 as f32 / 120.0;
            with(|b| {
                if b.hot == Some(Hot::Status)
                    && let Some(a) = &b.audio
                    && let Some((v, _)) = a.get()
                {
                    a.set(v + d * b.look.ap.wheel_step);
                }
            });
        }
        flyout::WM_AWAKE => {
            with(|b| {
                use windows::Win32::System::Power::*;
                b.awake = !b.awake;
                let on = ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED;
                // SAFETY: lasts until cleared or until this thread ends.
                unsafe { SetThreadExecutionState(if b.awake { ES_CONTINUOUS | on } else { ES_CONTINUOUS }) };
                let st = b.status();
                if let Some(p) = &mut b.pop {
                    p.update(st);
                }
                b.dirty();
            });
        }
        flyout::WM_SET_VOLUME => {
            with(|b| {
                if let Some(a) = &b.audio {
                    if w.0 == usize::MAX { a.toggle_mute() } else { a.set(w.0 as f32 / 1000.0) }
                }
            });
        }
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_POWERBROADCAST => {
            with(|b| {
                if w.0 as u32 == PBT_APMPOWERSTATUSCHANGE && Look::current().economical != b.look.economical {
                    b.restyle();
                }
                b.dirty();
            });
            return LRESULT(1);
        }
        WM_TIMECHANGE => {
            with(|b| {
                b.timers();
                b.dirty();
            });
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            with(|b| {
                b.scale = ui::dpi(h) as f32 / 96.0;
                // The panel is built for one scale; the next opening makes it anew.
                b.pop = None;
                b.restyle();
            });
        }
        WM_SETTINGCHANGE if w.0 == SPI_SETDESKWALLPAPER.0 as usize => {
            with(|b| {
                b.panel.reset_background();
                b.dirty();
            });
        }
        // SAFETY: ends our loop. Logged, with whether it was sent or posted, to tell an unexpected close apart.
        WM_CLOSE => unsafe {
            let sent = windows::Win32::UI::WindowsAndMessaging::InSendMessageEx(None);
            platform_windows::log::write(&format!("closing: WM_CLOSE (send flags {sent:#x})"));
            PostQuitMessage(0)
        },
        // SAFETY: ends our loop; FALSE means the shutdown was cancelled.
        WM_ENDSESSION if w.0 != 0 => unsafe {
            platform_windows::log::write("closing: the session ends");
            PostQuitMessage(0)
        },
        _ if m == ui::appearance::changed() => {
            with(Bar::restyle);
        }
        // SAFETY: forwarding.
        _ => return unsafe { DefWindowProcW(h, m, w, l) },
    }
    LRESULT(0)
}

fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    // SAFETY: window, hooks and COM objects live on this thread.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _mutex = Handle(CreateMutexW(None, false, w!("Local\\VitrineMenuBar"))?);
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        if std::env::args().any(|a| a == "--quit") {
            if let Some(o) = ui::appearance::find("VitrineMenuBar") {
                PostMessageW(Some(o), WM_CLOSE, WPARAM(0), LPARAM(0))?;
            }
            return Ok(());
        }
        if exists {
            return Ok(());
        }
        // The graphics device takes longest to make: it starts now, alongside the rest.
        glass_engine::Gpu::prewarm();
        let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            style: CS_DBLCLKS,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd =
            CreateWindowExW(ex, CLASS, w!("Vitrine Menu Bar"), WS_POPUP, 0, 0, 100, 30, None, None, Some(inst), None)?;
        RAW.set(hwnd.0 as isize);
        let look = Look::current();
        let panel = Panel::new(hwnd, 100, 30, glass_of(&look), look.palette, WM_BG)?;
        let wake = Wake(hwnd.0 as isize, WM_SYS);
        BAR.set(Some(Bar {
            hwnd,
            panel,
            look,
            text: Text::new()?,
            scale: ui::dpi(hwnd) as f32 / 96.0,
            audio: Audio::new(wake).ok(),
            net: sys::network(),
            app: app_name(GetForegroundWindow()),
            load: Load::default(),
            load_text: String::new(),
            registered: false,
            pop: None,
            awake: false,
            hits: vec![],
            hot: None,
            _net: NetWatch::new(wake),
            tray: None,
            tray_bitmaps: Default::default(),
            shown: vec![],
            spare: vec![],
            tip: None,
            fullscreen: false,
            fg_hook: None,
            corner: None,
            corner_hot: false,
        }));
        with(|b| {
            let _ = b.place();
            b.timers();
            if b.look.ap.tray_icons && !ui::appearance::safe_mode() {
                b.tray = Some(tray::Host::start(b.hwnd, WM_TRAY_ICONS));
            }
            b.paint();
        });
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(on_fg),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
        let _ = UnhookWinEvent(hook);
        if let Some(mut b) = BAR.take() {
            b.release();
        }
        let _ = DestroyWindow(hwnd);
        platform_windows::log::write(&format!("message loop ended (code {})", msg.wParam.0));
        if msg.wParam.0 == 2 { Err("graphics device lost".into()) } else { Ok(()) }
    }
}

fn main() {
    platform_windows::log::start("menu-bar", ui::appearance::data_dir());
    if let Err(e) = run() {
        platform_windows::log::fail(&e);
    }
}
