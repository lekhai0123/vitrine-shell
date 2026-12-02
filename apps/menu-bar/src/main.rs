#![windows_subsystem = "windows"]
//! Menu bar at the top of the primary monitor. Space is reserved through the documented AppBar API
//! and returned on exit. The native taskbar and system tray stay available.
//! menu-bar [--safe] [--quit]
mod calendar;
mod flyout;
mod media;
mod sys;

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
const T_CLOCK: usize = 1;
const T_LOAD: usize = 2;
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
}

thread_local!(static BAR: RefCell<Option<Bar>> = const { RefCell::new(None) });
thread_local!(static RAW: RefCell<isize> = const { RefCell::new(0) });

fn with<T>(f: impl FnOnce(&mut Bar) -> T) -> Option<T> {
    BAR.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

/// A plain milky strip: no background source at all, so nothing of the wallpaper's colours shows.
fn params(l: &Look) -> GlassParams {
    GlassParams { backend: Backend::Flat, highlight: 0.0, ..l.params(Role::Text) }
}

/// The bar's palette: almost opaque.
fn milky(p: Palette) -> Palette {
    Palette { flat_strength: 0.985, ..p }
}

unsafe extern "system" fn on_fg(_: HWINEVENTHOOK, _: u32, h: HWND, _: i32, _: i32, _: u32, _: u32) {
    // SAFETY: own window.
    unsafe {
        let _ = PostMessageW(Some(HWND(RAW.with_borrow(|r| *r) as _)), WM_FG, WPARAM(0), LPARAM(h.0 as isize));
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
        (HEIGHT * self.scale).round() as i32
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
            if self.look.ap.bar_reserve {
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
            self.panel.set_rect([0.0, 0.0, w as f32, h as f32], 0.0);
            SetWindowPos(self.hwnd, Some(HWND_TOPMOST), r.left, r.top, w as i32, h as i32, SWP_NOACTIVATE)?;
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
        let pal = milky(self.look.palette);
        self.panel.set_palette(pal);
        let (s, fg) = (self.scale, pal.text);
        let w = self.panel.size().0 as f32 / s;
        let (app, hot) = (self.app.clone(), self.hot);
        let vol = self.audio.as_ref().and_then(Audio::get);
        let (net, load, time) = (self.net, self.load_text.clone(), clock(self.look.ap.bar_seconds));
        let (bat, awake) = (sys::battery(), self.awake);
        // Only while the Windows taskbar is hidden; then its tray icons are reached from here.
        let tray = self.look.ap.replace_taskbar && !ui::appearance::safe_mode();
        let (text, accent) = (&mut self.text, self.look.accent);
        let mut hits = vec![];
        self.panel.render(|dc| {
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::scale(s, s)) };
            let mut c = Canvas { dc, text };
            let mut mark = |c: &Canvas, l: f32, r: f32, what: Hot| -> Result<()> {
                hits.push((l, r, what));
                if hot == Some(what) {
                    c.rrect(rect(l, 3.0, r - l, HEIGHT - 6.0), 7.0, fg, 0.14)?;
                }
                Ok(())
            };
            mark(&c, 8.0, 40.0, Hot::Logo)?;
            c.label(1, Font::Glyph, "\u{E9F5}", rect(15.0, 0.0, 24.0, HEIGHT), fg)?;
            let tw = c.measure(2, Font::Title, &app)?.min(420.0);
            mark(&c, 44.0, 64.0 + tw, Hot::App)?;
            c.label(2, Font::Title, &app, rect(54.0, 0.0, 420.0, HEIGHT), fg)?;
            // Right side, laid out from the edge inwards.
            let cw = c.measure(3, Font::Body, &time)?;
            let end = w - DESKTOP;
            hits.push((end, w + 1.0, Hot::Desktop));
            if hot == Some(Hot::Desktop) {
                c.rrect(rect(end, 0.0, DESKTOP, HEIGHT), 0.0, fg, 0.16)?;
            }
            c.rrect(rect(end, 6.0, 1.0, HEIGHT - 12.0), 0.0, fg, 0.35)?;
            let mut mark = |c: &Canvas, l: f32, r: f32, what: Hot| -> Result<()> {
                hits.push((l, r, what));
                if hot == Some(what) {
                    c.rrect(rect(l, 3.0, r - l, HEIGHT - 6.0), 7.0, fg, 0.14)?;
                }
                Ok(())
            };
            let mut x = end - 14.0 - cw;
            mark(&c, x - 10.0, end - 4.0, Hot::Clock)?;
            c.label(3, Font::Body, &time, rect(x, 0.0, cw + 4.0, HEIGHT), fg)?;
            x -= 18.0;
            let right = x;
            let mut left = x - 64.0;
            if bat.is_some() {
                left -= 62.0;
            }
            mark(&c, left - 8.0, right, Hot::Status)?;
            x = left;
            c.label(4, Font::Glyph, net_glyph(net), rect(x, 0.0, 24.0, HEIGHT), fg)?;
            c.label(5, Font::Glyph, volume_glyph(vol), rect(x + 32.0, 0.0, 24.0, HEIGHT), fg)?;
            if let Some((p, charging)) = bat {
                // Battery glyphs run E850..E85A by tenths; charging variants start at E85A.
                let g = char::from_u32(if charging { 0xE85A } else { 0xE850 } + p as u32 / 10)
                    .unwrap_or('\u{E83F}')
                    .to_string();
                c.label(6, Font::Glyph, &g, rect(x + 64.0, 0.0, 24.0, HEIGHT), fg)?;
                c.label(7, Font::Small, &format!("{p}%"), rect(x + 90.0, 0.0, 40.0, HEIGHT), fg)?;
            }
            if awake {
                left -= 30.0;
                c.label(10, Font::Icon, "\u{E7E8}", rect(left, 0.0, 24.0, HEIGHT), fg)?;
            }
            if tray {
                left -= 34.0;
                mark(&c, left - 2.0, left + 28.0, Hot::Tray)?;
                c.label(11, Font::Icon, "\u{E70E}", rect(left + 6.0, 0.0, 24.0, HEIGHT), fg)?;
            }
            x = left - 46.0;
            mark(&c, x - 4.0, x + 30.0, Hot::Search)?;
            c.label(8, Font::Glyph, "\u{E721}", rect(x + 4.0, 0.0, 24.0, HEIGHT), fg)?;
            if !load.is_empty() {
                let lw = c.measure(9, Font::Small, &load)?;
                c.label(9, Font::Small, &load, rect(x - 20.0 - lw, 0.0, lw + 4.0, HEIGHT), fg)?;
            }
            let _ = accent;
            c.rrect(rect(0.0, HEIGHT - 1.0, w, 1.0), 0.0, fg, 0.10)?;
            // SAFETY: as above.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::identity()) };
            Ok(())
        })?;
        self.hits = hits;
        Ok(())
    }

    fn at(&self, l: LPARAM) -> Option<Hot> {
        let x = (l.0 & 0xFFFF) as i16 as f32 / self.scale;
        self.hits.iter().find(|h| x >= h.0 && x < h.1).map(|h| h.2)
    }

    fn restyle(&mut self) {
        self.look = Look::current();
        self.panel.restyle(params(&self.look), self.look.palette);
        self.panel.reset_background();
        let _ = self.place();
        self.timers();
        if !self.look.ap.bar_system {
            self.load_text.clear();
        }
        if let Some(p) = &mut self.pop {
            p.restyle(&self.look);
        }
        self.dirty();
    }

    fn status(&self) -> Status {
        Status { vol: self.audio.as_ref().and_then(Audio::get), net: self.net, awake: self.awake }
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
        if let Some(p) = &mut self.pop {
            p.toggle(k, r.right, r.bottom, st);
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
            with(|b| b.dirty());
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
        WM_TIMER => {
            with(|b| {
                if w.0 == T_LOAD {
                    if let Some((c, m)) = b.load.sample() {
                        b.load_text = format!("CPU {c}%   RAM {m}%");
                    }
                } else {
                    b.timers();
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
            });
        }
        WM_LBUTTONUP => {
            let hot = with(|b| b.at(l)).flatten();
            match hot {
                Some(Hot::Logo) => logo_menu(h),
                Some(Hot::Search) => ui::appearance::launch("search.exe", &["--show"]),
                Some(Hot::Status) => {
                    with(|b| b.flyout(Kind::Control));
                }
                Some(Hot::Desktop) => ui::actions::show_desktop(),
                Some(Hot::Tray) => {
                    if let Some(d) = ui::appearance::find("VitrineDock") {
                        // SAFETY: posting to another window only fails if it is gone. WM_APP + 21 is the dock's WM_TRAY.
                        unsafe {
                            let _ = PostMessageW(Some(d), WM_APP + 21, WPARAM(0), LPARAM(0));
                        }
                    }
                }
                Some(Hot::Clock) => {
                    with(|b| b.flyout(Kind::Today));
                }
                _ => {}
            }
        }
        WM_MOUSEWHEEL => {
            let d = (w.0 >> 16) as i16 as f32 / 120.0;
            with(|b| {
                if b.hot == Some(Hot::Status)
                    && let Some(a) = &b.audio
                    && let Some((v, _)) = a.get()
                {
                    a.set(v + d * 0.04);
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
        // SAFETY: ends our loop.
        WM_CLOSE => unsafe { PostQuitMessage(0) },
        // SAFETY: ends our loop; FALSE means the shutdown was cancelled.
        WM_ENDSESSION if w.0 != 0 => unsafe { PostQuitMessage(0) },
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
        let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd =
            CreateWindowExW(ex, CLASS, w!("Vitrine Menu Bar"), WS_POPUP, 0, 0, 100, 30, None, None, Some(inst), None)?;
        RAW.set(hwnd.0 as isize);
        let look = Look::current();
        let panel = Panel::new(hwnd, 100, 30, params(&look), look.palette, WM_BG)?;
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
        }));
        with(|b| {
            let _ = b.place();
            b.timers();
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
        if msg.wParam.0 == 2 { Err("graphics device lost".into()) } else { Ok(()) }
    }
}

fn main() {
    platform_windows::log::start("menu-bar", ui::appearance::data_dir());
    if let Err(e) = run() {
        platform_windows::log::fail(&e);
    }
}
