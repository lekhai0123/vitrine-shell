#![windows_subsystem = "windows"]
//! Appearance settings. Changes are saved at once and every running app follows live.
use glass_engine::panel::Panel;
use platform_windows::{ComApartment, Handle};
use std::cell::RefCell;
use std::time::Instant;
use theme::{Appearance, Backend, ColorMode, Corner, Edge, GlassParams, Hide, Preset, Role};
use ui::{Canvas, Font, Look, Text, rect};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("VitrineSettings");
const WM_BG: u32 = WM_APP + 1;
const W: f32 = 760.0;
const H: f32 = 640.0;
const SIDE: f32 = 180.0;
const PREVIEW: f32 = 150.0;
const ROW: f32 = 46.0;

type Get = fn(&Appearance) -> f32;
type Set = fn(&mut Appearance, f32);

/// One control. Choices and toggles use the index as their value.
enum Kind {
    Slider {
        min: f32,
        max: f32,
        unit: &'static str,
    },
    Choice(&'static [&'static str]),
    Toggle,
    Swatches,
    /// Does something; has no value.
    Button(&'static str),
}

struct Row {
    label: &'static str,
    kind: Kind,
    get: Get,
    set: Set,
}

const CORNERS: Kind = Kind::Choice(&["Off", "All", "App", "Pad", "Find", "Desk", "Lock"]);

fn corner(a: &Appearance, i: usize) -> f32 {
    a.corners[i] as usize as f32
}
fn set_corner(a: &mut Appearance, i: usize, v: f32) {
    a.corners[i] = Corner::ALL[(v as usize).min(Corner::ALL.len() - 1)];
}

/// Our shortcut in the user's Startup folder; no registry entry is made.
fn startup_link() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
        .join("Microsoft\\Windows\\Start Menu\\Programs\\Startup\\Vitrine.lnk")
}
fn set_startup(on: bool) {
    let link = startup_link();
    if !on {
        let _ = std::fs::remove_file(link);
        return;
    }
    let Ok(me) = std::env::current_exe() else { return };
    let exe = me.with_file_name("vitrine.exe");
    // SAFETY: COM on the UI thread; strings live for the calls.
    unsafe {
        use windows::Win32::System::Com::*;
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
        let _ = (|| -> Result<()> {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            l.SetPath(&HSTRING::from(exe.as_os_str()))?;
            if let Some(d) = exe.parent() {
                l.SetWorkingDirectory(&HSTRING::from(d.as_os_str()))?;
            }
            l.cast::<IPersistFile>()?.Save(&HSTRING::from(link.as_os_str()), true)
        })();
    }
}

const fn pct() -> Kind {
    Kind::Slider { min: 0.0, max: 1.0, unit: "%" }
}

macro_rules! row {
    ($l:literal, $k:expr, $g:expr, $s:expr) => {
        Row { label: $l, kind: $k, get: $g, set: $s }
    };
}

const SWATCHES: [Option<[u8; 3]>; 8] = [
    None,
    Some([0, 122, 255]),
    Some([175, 82, 222]),
    Some([255, 45, 85]),
    Some([255, 149, 0]),
    Some([52, 170, 90]),
    Some([0, 150, 160]),
    Some([110, 110, 118]),
];

fn sections() -> Vec<(&'static str, &'static str, Vec<Row>)> {
    vec![
        (
            "Glass",
            "\u{E790}",
            vec![
                row!("Clarity", pct(), |a| a.clarity, |a, v| a.clarity = v),
                row!("Blur", pct(), |a| a.blur, |a, v| a.blur = v),
                row!("Refraction", pct(), |a| a.refraction, |a, v| a.refraction = v),
                row!("Dispersion", pct(), |a| a.dispersion, |a, v| a.dispersion = v),
                row!("Highlights", pct(), |a| a.highlight, |a, v| a.highlight = v),
                row!("Text readability", pct(), |a| a.legibility, |a, v| a.legibility = v),
                row!("Corner radius", Kind::Slider { min: 0.0, max: 40.0, unit: "px" }, |a| a.radius, |a, v| a
                    .radius =
                    v),
                row!(
                    "Quality",
                    Kind::Choice(&["Off", "Light", "Balanced", "Quality", "Ultra"]),
                    |a| Preset::ALL.iter().position(|p| *p == a.preset).unwrap_or(2) as f32,
                    |a, v| a.preset = Preset::ALL[(v as usize).min(4)]
                ),
            ],
        ),
        (
            "Colors",
            "\u{E771}",
            vec![
                row!("Appearance", Kind::Choice(&["Auto", "Light", "Dark"]), |a| a.mode as usize as f32, |a, v| a
                    .mode =
                    [ColorMode::Auto, ColorMode::Light, ColorMode::Dark][(v as usize).min(2)]),
                row!(
                    "Accent",
                    Kind::Swatches,
                    |a| SWATCHES.iter().position(|s| *s == a.accent).map_or(-1.0, |i| i as f32),
                    |a, v| a.accent = SWATCHES[(v as usize).min(SWATCHES.len() - 1)]
                ),
                row!("Adapt to background", Kind::Toggle, |a| a.adaptive as u8 as f32, |a, v| a.adaptive = v > 0.5),
                row!("Show in screenshots", Kind::Toggle, |a| a.in_screenshots as u8 as f32, |a, v| a.in_screenshots =
                    v > 0.5),
            ],
        ),
        (
            "Dock",
            "\u{E90C}",
            vec![
                row!("Icon size", Kind::Slider { min: 32.0, max: 96.0, unit: "px" }, |a| a.dock_size, |a, v| a
                    .dock_size =
                    v),
                row!("Magnification", Kind::Slider { min: 1.0, max: 2.2, unit: "×" }, |a| a.dock_zoom, |a, v| a
                    .dock_zoom =
                    v),
                row!(
                    "Position",
                    Kind::Choice(&["Bottom", "Left", "Right"]),
                    |a| a.dock_edge as usize as f32,
                    |a, v| a.dock_edge = [Edge::Bottom, Edge::Left, Edge::Right][(v as usize).min(2)]
                ),
                row!(
                    "Auto-hide",
                    Kind::Choice(&["Never", "When covered", "Always"]),
                    |a| a.dock_hide as usize as f32,
                    |a, v| a.dock_hide = [Hide::Never, Hide::Smart, Hide::Always][(v as usize).min(2)]
                ),
                row!("Show running apps", Kind::Toggle, |a| a.dock_running as u8 as f32, |a, v| a.dock_running =
                    v > 0.5),
                row!("Show Recycle Bin", Kind::Toggle, |a| a.dock_trash as u8 as f32, |a, v| a.dock_trash = v > 0.5),
                row!("Bounce opening apps", Kind::Toggle, |a| a.dock_bounce as u8 as f32, |a, v| a.dock_bounce =
                    v > 0.5),
                row!("Reserve screen space", Kind::Toggle, |a| a.dock_reserve as u8 as f32, |a, v| a.dock_reserve =
                    v > 0.5),
                row!("Hide Windows taskbar", Kind::Toggle, |a| a.replace_taskbar as u8 as f32, |a, v| a
                    .replace_taskbar =
                    v > 0.5),
            ],
        ),
        (
            "Corners",
            "\u{E740}",
            vec![
                row!("Top left", CORNERS, |a| corner(a, 0), |a, v| set_corner(a, 0, v)),
                row!("Top right", CORNERS, |a| corner(a, 1), |a, v| set_corner(a, 1, v)),
                row!("Bottom left", CORNERS, |a| corner(a, 2), |a, v| set_corner(a, 2, v)),
                row!("Bottom right", CORNERS, |a| corner(a, 3), |a, v| set_corner(a, 3, v)),
                row!("Keyboard shortcuts", Kind::Toggle, |a| a.shortcuts as u8 as f32, |a, v| a.shortcuts = v > 0.5),
            ],
        ),
        (
            "Menu bar",
            "\u{E8A7}",
            vec![
                row!("Reserve screen space", Kind::Toggle, |a| a.bar_reserve as u8 as f32, |a, v| a.bar_reserve =
                    v > 0.5),
                row!("Show seconds", Kind::Toggle, |a| a.bar_seconds as u8 as f32, |a, v| a.bar_seconds = v > 0.5),
                row!("Show CPU and memory", Kind::Toggle, |a| a.bar_system as u8 as f32, |a, v| a.bar_system = v > 0.5),
            ],
        ),
        (
            "General",
            "\u{E713}",
            vec![
                row!("Start with Windows", Kind::Toggle, |_| startup_link().exists() as u8 as f32, |_, v| set_startup(
                    v > 0.5
                )),
                row!("Start Vitrine now", Kind::Button("Start"), |_| 0.0, |_, _| ui::appearance::launch(
                    "vitrine.exe",
                    &[]
                )),
                row!("Quit Vitrine", Kind::Button("Quit"), |_| 0.0, |_, _| ui::appearance::launch(
                    "vitrine.exe",
                    &["--quit"]
                )),
                row!("Windows taskbar", Kind::Button("Bring it back"), |_| 0.0, |a, _| {
                    a.replace_taskbar = false;
                    ui::appearance::launch("dock.exe", &["--restore-taskbar"]);
                }),
                row!("Log and settings files", Kind::Button("Open folder"), |_| 0.0, |_, _| ui::appearance::launch(
                    "vitrine-explorer.exe",
                    &[&ui::appearance::data_dir().to_string_lossy()]
                )),
            ],
        ),
    ]
}

struct App {
    hwnd: HWND,
    panel: Option<Panel>,
    look: Look,
    ap: Appearance,
    text: Text,
    scale: f32,
    section: usize,
    focus: usize,
    drag: Option<usize>,
    saved: Instant,
    unsaved: bool,
    error: String,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });
fn with<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

/// The preview is drawn on the cached wallpaper inside this window.
fn params(l: &Look, a: &Appearance) -> GlassParams {
    let p = if l.plain { Preset::NoEffects.params() } else { a.params(Role::Icons) };
    GlassParams { backend: if p.backend == Backend::Flat { Backend::Flat } else { Backend::Wallpaper }, ..p }
}

fn control() -> (f32, f32) {
    (SIDE + 200.0, W - SIDE - 200.0 - 32.0)
}

impl App {
    fn dirty(&self) {
        // SAFETY: own window.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
    fn top(i: usize) -> f32 {
        PREVIEW + 60.0 + i as f32 * ROW
    }

    fn change(&mut self, i: usize, v: f32, last: bool) {
        let s = sections();
        (s[self.section].2[i].set)(&mut self.ap, v);
        self.ap = std::mem::take(&mut self.ap).sanitized();
        self.unsaved = true;
        // Live, but at most ten times per second while dragging.
        if last || self.saved.elapsed().as_millis() > 100 {
            self.save();
        }
        let p = params(&self.look, &self.ap);
        let radius = self.ap.radius;
        if let Some(panel) = &mut self.panel {
            panel.restyle(p, self.look.palette);
            panel.set_shape(radius, 14.0);
        }
        self.place();
        self.dirty();
    }
    fn save(&mut self) {
        self.error = ui::appearance::save(&self.ap).err().map(|e| e.to_string()).unwrap_or_default();
        self.saved = Instant::now();
        self.unsaved = false;
    }
    fn place(&mut self) {
        let s = self.scale;
        let r = [(SIDE + 110.0) * s, 34.0 * s, (W - SIDE - 220.0) * s, 80.0 * s];
        let radius = self.ap.radius.min(40.0) * s;
        if let Some(p) = &mut self.panel {
            p.set_rect(r, radius);
        }
    }
    fn reset(&mut self) {
        self.ap = Appearance::default();
        self.save();
        let p = params(&self.look, &self.ap);
        if let Some(panel) = &mut self.panel {
            panel.restyle(p, self.look.palette);
        }
        self.place();
        self.dirty();
    }

    fn press(&mut self, x: f32, y: f32) {
        if x < SIDE {
            let i = ((y - 56.0) / 38.0).floor();
            if i >= 0.0 && (i as usize) < sections().len() {
                self.section = i as usize;
                self.focus = 0;
            } else if y > H - 52.0 {
                self.reset();
            }
            return self.dirty();
        }
        let s = sections();
        let i = ((y - Self::top(0)) / ROW).floor();
        let Some(r) = (i >= 0.0).then(|| s[self.section].2.get(i as usize)).flatten() else { return };
        let i = i as usize;
        self.focus = i;
        let (cx, cw) = control();
        match r.kind {
            Kind::Slider { .. } if x >= cx - 10.0 => {
                self.drag = Some(i);
                // SAFETY: own window.
                unsafe { SetCapture(self.hwnd) };
                self.slide(i, x, false);
            }
            Kind::Choice(o) if x >= cx => {
                let k = ((x - cx) / (cw / o.len() as f32)) as usize;
                self.change(i, k.min(o.len() - 1) as f32, true);
            }
            Kind::Toggle if x >= cx => {
                let v = (r.get)(&self.ap);
                self.change(i, 1.0 - v, true);
            }
            Kind::Button(_) if (cx..cx + 150.0).contains(&x) => self.change(i, 1.0, true),
            Kind::Swatches if x >= cx => {
                let k = ((x - cx) / 38.0) as usize;
                if k < SWATCHES.len() {
                    self.change(i, k as f32, true);
                    self.look = Look::current();
                }
            }
            _ => {}
        }
        self.dirty();
    }
    fn slide(&mut self, i: usize, x: f32, last: bool) {
        let s = sections();
        if let Kind::Slider { min, max, .. } = s[self.section].2[i].kind {
            let (cx, cw) = control();
            let v = ((x - cx) / (cw - 60.0)).clamp(0.0, 1.0);
            self.change(i, min + v * (max - min), last);
        }
    }
    fn key(&mut self, k: VIRTUAL_KEY) -> bool {
        let s = sections();
        let rows = &s[self.section].2;
        let Some(r) = rows.get(self.focus) else { return false };
        let v = (r.get)(&self.ap);
        let d = match k {
            VK_LEFT => -1.0,
            VK_RIGHT => 1.0,
            VK_UP | VK_DOWN => {
                let n = rows.len();
                self.focus = (self.focus + if k == VK_DOWN { 1 } else { n - 1 }) % n;
                self.dirty();
                return true;
            }
            VK_TAB => {
                self.section = (self.section + 1) % s.len();
                self.focus = 0;
                self.dirty();
                return true;
            }
            VK_SPACE | VK_RETURN if matches!(r.kind, Kind::Button(_)) => {
                self.change(self.focus, 1.0, true);
                return true;
            }
            VK_SPACE if matches!(r.kind, Kind::Toggle) => {
                self.change(self.focus, 1.0 - v, true);
                return true;
            }
            _ => return false,
        };
        let i = self.focus;
        match r.kind {
            Kind::Slider { min, max, .. } => self.change(i, (v + d * (max - min) / 20.0).clamp(min, max), true),
            Kind::Choice(o) => self.change(i, (v + d).clamp(0.0, o.len() as f32 - 1.0), true),
            Kind::Button(_) => {}
            Kind::Toggle => self.change(i, if d > 0.0 { 1.0 } else { 0.0 }, true),
            Kind::Swatches => {
                self.change(i, (v + d).clamp(0.0, SWATCHES.len() as f32 - 1.0), true);
                self.look = Look::current();
            }
        }
        true
    }

    fn paint(&mut self) {
        let Some(mut panel) = self.panel.take() else { return };
        let (s, look) = (self.scale, self.look.clone());
        let fg = look.palette.text;
        let bg = if look.dark { [0.12, 0.12, 0.13] } else { [0.98, 0.98, 0.985] };
        let side = if look.dark { [0.15, 0.15, 0.16] } else { [0.945, 0.945, 0.955] };
        let dim = if look.dark { [0.68, 0.68, 0.70] } else { [0.36, 0.36, 0.39] };
        let card = if look.dark { [0.16, 0.16, 0.175] } else { [1.0, 1.0, 1.0] };
        let (ap, section, focus, error) = (&self.ap, self.section, self.focus, &self.error);
        let text = &mut self.text;
        let r = panel.render(|dc| {
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::scale(s, s)) };
            let mut c = Canvas { dc, text };
            let all = sections();
            c.rrect(rect(0.0, 0.0, SIDE, H), 0.0, side, 1.0)?;
            c.label(1, Font::Search, "Settings", rect(20.0, 12.0, 150.0, 36.0), fg)?;
            for (i, (n, g, _)) in all.iter().enumerate() {
                let y = 56.0 + i as f32 * 38.0;
                let on = i == section;
                if on {
                    c.rrect(rect(10.0, y, SIDE - 20.0, 32.0), 9.0, look.accent, 1.0)?;
                }
                let ink = if on { look.on_accent } else { fg };
                c.label(10 + i as u64, Font::Glyph, g, rect(20.0, y, 26.0, 32.0), ink)?;
                c.label(20 + i as u64, Font::Body, n, rect(52.0, y, 110.0, 32.0), ink)?;
            }
            c.label(30, Font::Small, "Reset to defaults", rect(20.0, H - 44.0, 150.0, 24.0), dim)?;
            // Everything below the live preview.
            c.rrect(rect(SIDE, PREVIEW, W - SIDE, H - PREVIEW), 0.0, bg, 1.0)?;
            c.label(31, Font::Title, "Preview", rect(SIDE + 134.0, 34.0, 200.0, 80.0), [1.0; 3])?;
            let (name, _, rows) = &all[section];
            c.label(32, Font::Search, name, rect(SIDE + 28.0, PREVIEW + 10.0, 300.0, 40.0), fg)?;
            c.rrect(
                rect(SIDE + 20.0, App::top(0) - 4.0, W - SIDE - 40.0, rows.len() as f32 * ROW + 8.0),
                14.0,
                card,
                1.0,
            )?;
            let (cx, cw) = control();
            for (i, r) in rows.iter().enumerate() {
                let y = App::top(i);
                if i > 0 {
                    c.rrect(rect(SIDE + 36.0, y, W - SIDE - 72.0, 1.0), 0.0, fg, 0.07)?;
                }
                let slot = 100 + (section * 100 + i * 10) as u64;
                c.label(
                    slot,
                    if i == focus { Font::Title } else { Font::Body },
                    r.label,
                    rect(SIDE + 36.0, y, 160.0, ROW),
                    fg,
                )?;
                let v = (r.get)(ap);
                match r.kind {
                    Kind::Slider { min, max, unit } => {
                        let w = cw - 60.0;
                        let k = (v - min) / (max - min);
                        let my = y + ROW / 2.0;
                        c.rrect(rect(cx, my - 2.5, w, 5.0), 2.5, fg, 0.16)?;
                        c.rrect(rect(cx, my - 2.5, (w * k).max(5.0), 5.0), 2.5, look.accent, 1.0)?;
                        c.rrect(rect(cx + w * k - 10.0, my - 10.0, 20.0, 20.0), 10.0, [0.0; 3], 0.14)?;
                        c.rrect(rect(cx + w * k - 9.0, my - 9.5, 18.0, 18.0), 9.0, [1.0; 3], 1.0)?;
                        let t = match unit {
                            "%" => format!("{:.0}%", v * 100.0),
                            "×" => format!("{v:.1}×"),
                            u => format!("{v:.0} {u}"),
                        };
                        c.label(slot + 1, Font::Small, &t, rect(cx + w + 16.0, y, 60.0, ROW), dim)?;
                    }
                    Kind::Choice(o) => {
                        let w = cw / o.len() as f32;
                        c.rrect(rect(cx, y + 8.0, cw, ROW - 16.0), 9.0, fg, 0.08)?;
                        for (k, n) in o.iter().enumerate() {
                            let on = v as usize == k;
                            if on {
                                c.rrect(
                                    rect(cx + k as f32 * w + 2.0, y + 10.0, w - 4.0, ROW - 20.0),
                                    7.0,
                                    look.accent,
                                    1.0,
                                )?;
                            }
                            let ink = if on { look.on_accent } else { fg };
                            let tw = c.measure(slot + 1 + k as u64, Font::Small, n)?;
                            let x = cx + k as f32 * w + ((w - tw) / 2.0).max(2.0);
                            c.label(slot + 1 + k as u64, Font::Small, n, rect(x, y + 8.0, w, ROW - 16.0), ink)?;
                        }
                    }
                    Kind::Toggle => {
                        let on = v > 0.5;
                        let (col, a) = if on { (look.accent, 1.0) } else { (fg, 0.18) };
                        c.rrect(rect(cx, y + 11.0, 42.0, 24.0), 12.0, col, a)?;
                        c.rrect(rect(cx + if on { 20.0 } else { 2.0 }, y + 13.0, 20.0, 20.0), 10.0, [1.0; 3], 1.0)?;
                    }
                    Kind::Button(n) => {
                        c.rrect(rect(cx, y + 8.0, 150.0, ROW - 16.0), 9.0, fg, 0.10)?;
                        let tw = c.measure(slot + 1, Font::Body, n)?;
                        c.label(
                            slot + 1,
                            Font::Body,
                            n,
                            rect(cx + (150.0 - tw) / 2.0, y + 8.0, 140.0, ROW - 16.0),
                            fg,
                        )?;
                    }
                    Kind::Swatches => {
                        for (k, sw) in SWATCHES.iter().enumerate() {
                            let x = cx + k as f32 * 38.0;
                            let col = sw.map_or([0.5; 3], |s| s.map(|b| b as f32 / 255.0));
                            if v as i32 == k as i32 {
                                c.rrect(rect(x - 3.0, y + 8.0, 30.0, 30.0), 15.0, fg, 0.5)?;
                            }
                            c.rrect(rect(x, y + 11.0, 24.0, 24.0), 12.0, col, 1.0)?;
                            if sw.is_none() {
                                c.label(slot + 1, Font::Small, "A", rect(x + 8.0, y + 11.0, 20.0, 24.0), [1.0; 3])?;
                            }
                        }
                    }
                }
            }
            if *name == "Corners" {
                for (k, t) in [
                    "All: every window   App: windows of the current app   Pad: Launchpad",
                    "Find: Search   Desk: show desktop   Lock: lock the screen",
                    "Shortcuts: Ctrl+Alt with Up (all), Down (app), A (Launchpad), D (desktop)",
                ]
                .into_iter()
                .enumerate()
                {
                    let y = App::top(rows.len()) + 14.0 + k as f32 * 22.0;
                    c.label(60 + k as u64, Font::Small, t, rect(SIDE + 36.0, y, W - SIDE - 60.0, 22.0), dim)?;
                }
            }
            if !error.is_empty() {
                c.label(40, Font::Small, error, rect(SIDE + 28.0, H - 40.0, W - SIDE - 56.0, 24.0), [0.85, 0.2, 0.2])?;
            }
            // SAFETY: as above.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::identity()) };
            Ok(())
        });
        if r.is_err() {
            let (w, h) = panel.size();
            let _ = panel.recreate(w, h);
            self.dirty();
        }
        self.panel = Some(panel);
    }
}

fn pos(a: &App, l: LPARAM) -> (f32, f32) {
    ((l.0 & 0xFFFF) as i16 as f32 / a.scale, (l.0 >> 16 & 0xFFFF) as i16 as f32 / a.scale)
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_PAINT => {
            with(App::paint);
            // SAFETY: own window.
            unsafe {
                let _ = ValidateRect(Some(h), None);
            }
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_BG => {
            with(|a| a.dirty());
        }
        WM_MOVE => {
            with(|a| {
                if let Some(p) = &mut a.panel {
                    let _ = p.moved();
                }
                a.dirty();
            });
        }
        WM_LBUTTONDOWN => {
            with(|a| {
                let (x, y) = pos(a, l);
                a.press(x, y);
            });
        }
        WM_MOUSEMOVE => {
            with(|a| {
                if let Some(i) = a.drag {
                    let x = pos(a, l).0;
                    a.slide(i, x, false);
                }
            });
        }
        WM_LBUTTONUP => {
            with(|a| {
                if let Some(i) = a.drag.take() {
                    // SAFETY: own window.
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    let x = pos(a, l).0;
                    a.slide(i, x, true);
                }
            });
        }
        WM_KEYDOWN => {
            with(|a| a.key(VIRTUAL_KEY(w.0 as u16)));
        }
        // The dock menu or Control Center changed something: keep it when we save next.
        _ if m == ui::appearance::changed() => {
            with(|a| {
                if a.drag.is_none() && !a.unsaved {
                    a.ap = ui::appearance::load();
                    a.look = Look::current();
                    a.dirty();
                }
            });
        }
        WM_SETTINGCHANGE => {
            with(|a| {
                a.look = Look::current();
                a.dirty();
            });
        }
        WM_DESTROY => {
            with(|a| {
                if a.unsaved {
                    a.save()
                }
            });
            // SAFETY: ends our loop.
            unsafe { PostQuitMessage(0) };
        }
        // SAFETY: forwarding.
        _ => return unsafe { DefWindowProcW(h, m, w, l) },
    }
    LRESULT(0)
}

fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    // SAFETY: window and COM objects live on this thread.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _mutex = Handle(CreateMutexW(None, false, w!("Local\\VitrineSettings"))?);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Some(o) = ui::appearance::find("VitrineSettings") {
                let _ = SetForegroundWindow(o);
            }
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
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let ex = WS_EX_NOREDIRECTIONBITMAP;
        let hwnd = CreateWindowExW(
            ex,
            CLASS,
            w!("Vitrine Settings"),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            100,
            100,
            None,
            None,
            Some(inst),
            None,
        )?;
        let dpi = GetDpiForWindow(hwnd);
        let scale = dpi as f32 / 96.0;
        let mut r = RECT { left: 0, top: 0, right: (W * scale) as i32, bottom: (H * scale) as i32 };
        AdjustWindowRectExForDpi(&mut r, style, false, ex, dpi)?;
        SetWindowPos(hwnd, None, 0, 0, r.right - r.left, r.bottom - r.top, SWP_NOMOVE | SWP_NOZORDER)?;
        let mut rc = RECT::default();
        GetClientRect(hwnd, &mut rc)?;
        let look = Look::current();
        let ap = look.ap.clone();
        let mut panel = Panel::new(hwnd, rc.right as u32, rc.bottom as u32, params(&look, &ap), look.palette, WM_BG)?;
        // The preview sits on a visible copy of the wallpaper, as if the window were a hole.
        panel.set_backdrop(true);
        let dark = BOOL::from(look.dark);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4);
        APP.set(Some(App {
            hwnd,
            panel: Some(panel),
            look,
            ap,
            text: Text::new()?,
            scale,
            section: 0,
            focus: 0,
            drag: None,
            saved: Instant::now(),
            unsaved: false,
            error: String::new(),
        }));
        with(|a| {
            a.place();
            a.paint();
        });
        let _ = ShowWindow(hwnd, SW_SHOW);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        APP.take();
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("settings: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_section_fits() {
        for (name, _, rows) in sections() {
            assert!(App::top(rows.len()) + 8.0 < H, "{name}");
        }
        assert!(56.0 + sections().len() as f32 * 38.0 < H - 52.0);
    }
    #[test]
    fn every_control_round_trips() {
        // "General" acts on the system instead of the settings file.
        for (name, _, rows) in sections().into_iter().filter(|s| s.0 != "General") {
            for r in rows {
                let values: Vec<f32> = match r.kind {
                    Kind::Slider { min, max, .. } => vec![min, (min + max) / 2.0, max],
                    Kind::Choice(o) => (0..o.len()).map(|i| i as f32).collect(),
                    Kind::Toggle => vec![0.0, 1.0],
                    Kind::Button(_) => vec![],
                    Kind::Swatches => (0..SWATCHES.len()).map(|i| i as f32).collect(),
                };
                for v in values {
                    let mut a = Appearance::default();
                    (r.set)(&mut a, v);
                    let a = a.sanitized();
                    assert!(((r.get)(&a) - v).abs() < 1e-4, "{name}/{} {v}", r.label);
                }
            }
        }
    }
}
