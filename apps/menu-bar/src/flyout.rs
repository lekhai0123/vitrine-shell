//! The two panels that hang from the menu bar: Control Center (status area) and Today (clock).
//! Nothing here runs while they are closed.
use crate::calendar;
use crate::media::{Cmd, Media, Playing};
use crate::sys::{self, Load, Mic, Net, Session};
use glass_engine::panel::Panel;
use std::cell::RefCell;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;
use theme::{ColorMode, Role, metrics};
use ui::lang::t;
use ui::uia;
use ui::{Canvas, Font, Look, Rgb, Text, rect};
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*; // a null locale name means the user default
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("VitrineMenuBarFlyout");
const WM_BG: u32 = WM_APP + 1;
const WM_MEDIA: u32 = WM_APP + 2;
const WM_SNIP: u32 = WM_APP + 3;
/// From the brightness worker: wParam the level in thousandths, usize::MAX for none.
const WM_BRIGHT: u32 = WM_APP + 5;
/// Posted to the bar: wparam = level in 0..=1000, usize::MAX toggles mute.
pub const WM_SET_VOLUME: u32 = WM_APP + 30;
/// From UI Automation: a slider (wParam: its item id) set to lParam percent.
const WM_UIA_SET: u32 = WM_APP + 4;
/// Posted to the bar: toggles keep-awake.
pub const WM_AWAKE: u32 = WM_APP + 31;
const T_TICK: usize = 1;
/// While a program's own menu, opened from the tray grid, is up: the grid stays open until the focus goes elsewhere.
const T_KEEP: usize = 2;
const W: f32 = 340.0;
const PAD: f32 = 14.0;
/// Gap between the bar and the panel, physical.
const TOP: i32 = 6;
const IN: f32 = W - 2.0 * PAD;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Control,
    Today,
    /// The notification icons of other programs, in a grid, as in the Windows taskbar's overflow.
    Tray,
}

/// Posted to the bar: a notification icon in the grid was clicked. wParam: its index; lParam: 1 for the right button.
pub const WM_TRAY_PICK: u32 = WM_APP + 32;
/// One icon's cell in the grid, logical.
const CELL: f32 = 36.0;
/// Columns of the grid.
const COLUMNS: usize = 5;
/// A notification icon as the grid shows it: its name, its picture (premultiplied pixels, size) and its program's
/// window.
pub type TrayEntry = (String, Option<(Vec<u8>, i32)>, isize);

#[derive(Clone, Copy, PartialEq, Debug)]
enum Act {
    Volume,
    Brightness,
    Mute,
    Mic,
    Awake,
    Mode,
    Open(&'static str),
    Launch(&'static str, &'static [&'static str]),
    Media(Cmd),
    AppVolume(u64),
    AppMute(u64),
    Month(i32),
    Today,
    Tray(usize),
}

impl Act {
    fn slider(self) -> bool {
        matches!(self, Act::Volume | Act::Brightness | Act::AppVolume(_))
    }
}

/// What the bar knows and the flyout shows.
#[derive(Clone, Copy, Default)]
pub struct Status {
    pub vol: Option<(f32, bool)>,
    pub net: Net,
    pub awake: bool,
}

struct State {
    /// When each app was last heard.
    heard: std::collections::HashMap<u64, Instant>,
    ticks: u32,
    hwnd: HWND,
    owner: HWND,
    panel: Panel,
    look: Look,
    text: Text,
    scale: f32,
    kind: Kind,
    st: Status,
    mic: Option<Mic>,
    /// Display brightness over DDC/CI; the level is None while no monitor offers it.
    bright: Option<crate::bright::Bright>,
    bright_level: Option<f32>,
    apps: Vec<Session>,
    playing: Option<Playing>,
    media: Option<Media>,
    /// Until then the play state shown is the one the user just asked for: players report late.
    asked: Option<(Instant, bool)>,
    /// Only while open.
    snip: Option<ui::snip::Watch>,
    tx: Sender<Option<Playing>>,
    rx: Receiver<Option<Playing>>,
    load: Load,
    usage: Option<(u32, u32)>,
    /// Month on show.
    month: (i32, u32),
    /// Top-right corner the panel hangs from.
    corner: (i32, i32),
    /// The tray grid's icons, and their bitmaps once made.
    tray: Vec<TrayEntry>,
    tray_bmp: Vec<Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap1>>,
    /// The name of the tray icon under the pointer.
    tip: Option<ui::menu::Tip>,
    /// The tray grid hangs centred above or below this point (screen x).
    anchor: Option<i32>,
    /// A program's menu opened from the grid: its process, and when it was asked for.
    keep: Option<(u32, Instant)>,
    /// Opens upwards from `corner` (the bar is at the bottom): `corner` is then the bottom-right one.
    up: bool,
    hits: Vec<(D2D_RECT_F, Act)>,
    hot: Option<usize>,
    drag: Option<Act>,
    /// When it was last hidden; nothing before the first time.
    closed: Option<Instant>,
    open: bool,
    /// Gets the focus back when the panel closes by itself.
    before: isize,
}

/// What screen readers hear for each control.
fn spoken(s: &State, a: Act) -> String {
    let on = |v: bool| t(if v { "On" } else { "Off" });
    let vol = |v: f32| format!("{:.0}%", v * 100.0);
    match a {
        Act::Volume => format!("{}, {}", t("Sound"), s.st.vol.map_or(t("No device").into(), |v| vol(v.0))),
        Act::Brightness => format!("{}, {}", t("Brightness"), vol(s.bright_level.unwrap_or(0.0))),
        Act::Mute => format!("{}, {}", t("Mute sound"), on(s.st.vol.is_some_and(|v| v.1))),
        Act::Mic => {
            let muted = s.mic.as_ref().map(Mic::muted);
            format!("{}, {}", t("Microphone"), muted.map_or(t("No device"), |m| if m { t("Muted") } else { t("On") }))
        }
        Act::Awake => format!("{}, {}", t("Stay awake"), on(s.st.awake)),
        Act::Mode => {
            let m = match s.look.ap.mode {
                ColorMode::Auto => "Auto",
                ColorMode::Light => "Light",
                ColorMode::Dark => "Dark",
            };
            format!("{}, {}", t("Appearance"), t(m))
        }
        Act::AppVolume(i) => s.app(i).map_or(String::new(), |x| format!("{}, {}", x.name, vol(x.get().0))),
        Act::AppMute(i) => {
            s.app(i).map_or(String::new(), |x| format!("{}, {}, {}", t("Mute sound"), x.name, on(x.get().1)))
        }
        Act::Media(Cmd::Toggle) => {
            t(if s.playing.as_ref().is_some_and(|p| p.playing) { "Pause" } else { "Play" }).into()
        }
        Act::Media(Cmd::Next) => t("Next track").into(),
        Act::Media(_) => t("Previous track").into(),
        Act::Month(d) => t(if d < 0 { "Previous month" } else { "Next month" }).into(),
        Act::Today => t("Today").into(),
        Act::Tray(k) => s.tray.get(k).map_or(String::new(), |e| e.0.clone()),
        Act::Launch("overview.exe", _) => t("Overview").into(),
        Act::Launch(..) => t("Settings").into(),
        Act::Open(u) => t(match u {
            "ms-settings:bluetooth" => "Bluetooth",
            "ms-settings:quiethours" => "Focus",
            "ms-settings:nightlight" => "Night light",
            "ms-settings:display" => "Display",
            "ms-screenclip:" => "Screenshot",
            "lock:" => "Lock",
            "ms-actioncenter:" => "Open Windows notifications",
            _ => "Network",
        })
        .into(),
    }
}

struct Access(HWND);
impl uia::Source for Access {
    fn name(&self) -> String {
        t(if with(|s| s.kind) == Some(Kind::Today) { "Today" } else { "Control Center" }).into()
    }
    fn is_list(&self) -> bool {
        false
    }
    fn ids(&self) -> Vec<u64> {
        with(|s| if s.open { (1..=s.hits.len() as u64).collect() } else { vec![] }).unwrap_or_default()
    }
    fn info(&self, id: u64) -> Option<uia::Info> {
        with(|s| {
            let k = (id as usize).checked_sub(1)?;
            let (r, a) = *s.hits.get(k)?;
            let (m, z) = (metrics::SHADOW_MARGIN, s.scale);
            let mut o = POINT::default();
            // SAFETY: own window.
            unsafe {
                let _ = ClientToScreen(s.hwnd, &mut o);
            }
            let px = |x: f32, d: i32| (x * z) as i32 + d;
            Some(uia::Info {
                name: spoken(s, a),
                rect: RECT {
                    left: px(r.left, o.x + m),
                    top: px(r.top, o.y + TOP),
                    right: px(r.right, o.x + m),
                    bottom: px(r.bottom, o.y + TOP),
                },
                selected: false,
                focused: false,
                offscreen: !s.open,
                place: (k + 1, s.hits.len()),
                help: String::new(),
                range: s.level(a).map(|v| (v * 100.0).round() as f64),
            })
        })
        .flatten()
    }
    fn at(&self, x: i32, y: i32) -> Option<u64> {
        self.ids().into_iter().rev().find(|i| {
            self.info(*i)
                .is_some_and(|n| (n.rect.left..n.rect.right).contains(&x) && (n.rect.top..n.rect.bottom).contains(&y))
        })
    }
    fn focus(&self) -> Option<u64> {
        None
    }
    fn set(&self, id: u64, v: u8) {
        // SAFETY: own window; handled after this call returns.
        unsafe {
            let _ = PostMessageW(Some(self.0), WM_UIA_SET, WPARAM(id as usize), LPARAM(v as isize));
        }
    }
    /// The same path as a click, so nothing can behave differently. Sliders have no "press".
    fn act(&self, id: u64, act: uia::Act) {
        // Clients focus an element before invoking it.
        if act != uia::Act::Invoke {
            return;
        }
        let slider = with(|s| s.hits.get((id as usize).wrapping_sub(1)).is_some_and(|h| h.1.slider()));
        let Some(n) = self.info(id) else { return };
        if slider == Some(false) {
            let mut p = POINT { x: (n.rect.left + n.rect.right) / 2, y: (n.rect.top + n.rect.bottom) / 2 };
            // SAFETY: own window.
            unsafe {
                let _ = ScreenToClient(self.0, &mut p);
                let l = LPARAM(((p.y as isize) << 16) | (p.x as isize & 0xFFFF));
                let _ = PostMessageW(Some(self.0), WM_LBUTTONUP, WPARAM(0), l);
            }
        }
    }
}

thread_local!(static STATE: RefCell<Option<State>> = const { RefCell::new(None) });
fn with<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Handle to the single flyout window; the state lives in thread-local storage.
pub struct Flyout(HWND);

impl Flyout {
    pub fn new(owner: HWND, look: &Look, scale: f32) -> Result<Self> {
        // SAFETY: window owned by this thread.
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
            let m = 2 * metrics::SHADOW_MARGIN;
            let (w, h) = ((W * scale) as i32 + m, (400.0 * scale) as i32 + m);
            let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
            let name = w!("Control Center");
            let hwnd = CreateWindowExW(ex, CLASS, name, WS_POPUP, 0, 0, w, h, Some(owner), None, Some(inst), None)?;
            let mut panel = Panel::new(hwnd, w as u32, h as u32, look.params(Role::Text), look.palette, WM_BG)?;
            panel.set_shape(look.ap.radius * scale, metrics::SHADOW_SIGMA);
            panel.set_paused(true);
            panel.prepare();
            let (tx, rx) = channel();
            STATE.set(Some(State {
                hwnd,
                owner,
                panel,
                look: look.clone(),
                text: Text::new()?,
                scale,
                kind: Kind::Control,
                st: Status::default(),
                mic: None,
                bright: None,
                bright_level: None,
                apps: vec![],
                heard: Default::default(),
                ticks: 0,
                playing: None,
                media: None,
                asked: None,
                snip: None,
                tx,
                rx,
                load: Load::default(),
                usage: None,
                month: (2000, 1),
                corner: (0, 0),
                up: false,
                tray: vec![],
                tray_bmp: vec![],
                tip: None,
                anchor: None,
                keep: None,
                hits: vec![],
                hot: None,
                drag: None,
                closed: None,
                open: false,
                before: 0,
            }));
            Ok(Self(hwnd))
        }
    }

    /// `right`/`bottom`: corner of the bar the panel hangs from.
    /// `kind` closed a moment ago: the press that opens it again was the one that closed it (by taking the focus).
    pub fn just_closed(&self, kind: Kind) -> bool {
        with(|s| s.kind == kind && s.closed.is_some_and(|t| t.elapsed().as_millis() < 500)).unwrap_or(false)
    }
    /// The panel on show, if any.
    pub fn showing(&self) -> Option<Kind> {
        with(|s| s.open.then_some(s.kind)).flatten()
    }
    /// Closes an open panel: the pointer went to the bar, which never takes the focus away from it.
    pub fn dismiss(&self) {
        if with(|s| s.open).unwrap_or(false) {
            hide(self.0);
        }
    }
    /// The icons the tray grid shows, in the order the bar knows them.
    /// `centre`: screen x of the chevron, which the grid is centred on.
    pub fn set_tray(&mut self, icons: Vec<TrayEntry>, centre: i32) {
        with(|s| {
            s.tray = icons;
            s.tray_bmp.clear();
            s.anchor = Some(centre);
        });
    }
    /// `up`: the bar is at the bottom; the panel opens upwards from (`right`, `bottom`), the bar's top edge.
    pub fn toggle(&mut self, kind: Kind, right: i32, bottom: i32, st: Status, up: bool) {
        with(|s| s.up = up);
        let visible = with(|s| s.open).unwrap_or(false);
        // Clicking the bar already closed an open panel by taking the focus away.
        let same = with(|s| s.kind == kind && s.closed.is_some_and(|t| t.elapsed().as_millis() < 250)).unwrap_or(false);
        if visible && with(|s| s.kind) == Some(kind) {
            hide(self.0);
            return;
        }
        if visible {
            // Straight to the other panel: the focus stays here.
            close(self.0);
        } else if same {
            return;
        }
        with(|s| {
            // SAFETY: plain query.
            let front = unsafe { GetForegroundWindow() };
            if front != s.hwnd {
                s.before = front.0 as isize;
            }
            s.open(kind, right, bottom, st);
        });
        // SAFETY: own window; a click on the bar grants foreground rights.
        unsafe {
            let _ = SetForegroundWindow(self.0);
            let _ = SetTimer(Some(self.0), T_TICK, 400, None);
        }
    }
    /// The default microphone changed or came and went: the open Control Center shows the current one.
    pub fn mic_changed(&mut self) {
        with(|s| {
            if s.open && s.kind == Kind::Control {
                s.mic = Mic::open();
                s.dirty();
            }
        });
    }
    pub fn update(&mut self, st: Status) {
        with(|s| {
            let vol = if s.drag.is_some() { s.st.vol } else { st.vol };
            s.st = Status { vol, ..st };
            s.dirty();
        });
    }
    pub fn restyle(&mut self, look: &Look) {
        with(|s| {
            let before = s.height();
            s.look = look.clone();
            if s.open && s.height() != before {
                s.place();
            }
            s.panel.restyle(look.params(Role::Text), look.palette);
            s.panel.set_shape(look.ap.radius * s.scale, metrics::SHADOW_SIGMA);
            s.panel.set_paused(!s.open);
            s.dirty();
        });
    }
}

impl Drop for Flyout {
    /// GPU objects and worker threads must end before the process starts tearing down.
    fn drop(&mut self) {
        drop(STATE.take());
        // SAFETY: own window.
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

/// Closes and returns the focus to where it was.
fn hide(h: HWND) {
    let back = close(h);
    // SAFETY: plain queries; a vanished window only fails.
    unsafe {
        if back != 0 && GetForegroundWindow() == h {
            let _ = SetForegroundWindow(HWND(back as _));
        }
    }
}

/// Closes without touching the focus, for when another window is just taking it: handing it back at that moment
/// makes the other window lose and regain it.
fn close(h: HWND) -> isize {
    // SAFETY: own window.
    unsafe {
        let _ = KillTimer(Some(h), T_TICK);
    }
    with(|s| {
        if !std::mem::take(&mut s.open) {
            return 0;
        }
        s.panel.park();
        s.panel.expose(false);
        s.panel.set_paused(true);
        // Ends the media worker and releases the audio sessions.
        s.media = None;
        s.apps.clear();
        s.mic = None;
        s.snip = None;
        s.drag = None;
        s.closed = Some(Instant::now());
        if let Some(t) = &mut s.tip {
            t.hide();
        }
        s.before
    })
    .unwrap_or(0)
}

fn inside(r: &D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn gb(b: u64) -> f64 {
    b as f64 / (1u64 << 30) as f64
}

fn locale(kind: u32) -> String {
    let mut b = [0u16; 80];
    // SAFETY: buffer carries its length.
    unsafe { GetLocaleInfoEx(ui::lang::locale(), kind, Some(&mut b)) };
    platform_windows::from_wide(&b)
}

fn date(t: &SYSTEMTIME, pat: PCWSTR) -> String {
    let mut b = [0u16; 96];
    // SAFETY: buffer carries its length.
    unsafe { GetDateFormatEx(ui::lang::locale(), ENUM_DATE_FORMATS_FLAGS(0), Some(t), pat, Some(&mut b), None) };
    platform_windows::from_wide(&b)
}

fn time(t: &SYSTEMTIME) -> String {
    let mut b = [0u16; 64];
    // SAFETY: buffer carries its length.
    unsafe { GetTimeFormatEx(ui::lang::locale(), TIME_NOSECONDS, Some(t), None, Some(&mut b)) };
    platform_windows::from_wide(&b)
}

/// One frame's drawing state: the canvas plus the click targets collected on the way.
struct Frame<'a> {
    c: Canvas<'a>,
    hits: Vec<(D2D_RECT_F, Act)>,
    hot: Option<Act>,
    fg: Rgb,
    accent: Rgb,
    on: Rgb,
    slot: u64,
}

impl Frame<'_> {
    fn text(&mut self, f: Font, s: &str, r: D2D_RECT_F) -> Result<()> {
        self.slot += 1;
        self.c.label(self.slot, f, s, r, self.fg)?;
        Ok(())
    }
    fn center(&mut self, f: Font, s: &str, r: D2D_RECT_F, ink: Rgb) -> Result<()> {
        self.slot += 1;
        let w = self.c.measure(5000 + self.slot, f, s)?;
        let x = ((r.left + r.right - w) / 2.0).max(r.left);
        self.c.label(self.slot, f, s, rect(x, r.top, r.right - x, r.bottom - r.top), ink)?;
        Ok(())
    }
    fn card(&self, r: D2D_RECT_F) -> Result<()> {
        self.lift(r, 16.0, 0.0)
    }
    /// Brightens the glass: white under dark text raises contrast, black would lower it.
    fn lift(&self, r: D2D_RECT_F, radius: f32, more: f32) -> Result<()> {
        let light = self.fg[0] < 0.5;
        self.c.rrect(r, radius, [1.0; 3], if light { 0.34 } else { 0.10 } + more)
    }
    fn hit(&mut self, r: D2D_RECT_F, a: Act) -> bool {
        self.hits.push((r, a));
        self.hot == Some(a)
    }
    /// Round toggle with a title and a state line next to it.
    fn toggle(&mut self, r: D2D_RECT_F, glyph: &str, name: &'static str, state: &str, on: bool, a: Act) -> Result<()> {
        let hot = self.hit(r, a);
        if hot {
            self.c.rrect(
                rect(r.left + 6.0, r.top + 3.0, r.right - r.left - 12.0, r.bottom - r.top - 6.0),
                12.0,
                self.fg,
                0.08,
            )?;
        }
        let d = 34.0;
        let o = rect(r.left + 12.0, (r.top + r.bottom - d) / 2.0, d, d);
        let (bg, alpha, ink) = if on { (self.accent, 1.0, self.on) } else { (self.fg, 0.14, self.fg) };
        self.c.rrect(o, d / 2.0, bg, alpha)?;
        self.center(Font::Icon, glyph, o, ink)?;
        let x = o.right + 9.0;
        let w = r.right - x - 4.0;
        let mid = (r.top + r.bottom) / 2.0;
        self.text(Font::SmallBold, t(name), rect(x, mid - 17.0, w, 17.0))?;
        self.text(Font::Small, state, rect(x, mid, w, 17.0))
    }
    fn small(&mut self, r: D2D_RECT_F, glyph: &str, name: &'static str, on: bool, a: Act) -> Result<()> {
        let hot = self.hit(r, a);
        let ink = if on { self.on } else { self.fg };
        if on {
            self.c.rrect(r, 16.0, self.accent, 1.0)?;
        } else {
            self.lift(r, 16.0, if hot { 0.14 } else { 0.0 })?;
        }
        self.center(Font::Glyph, glyph, rect(r.left, r.top + 8.0, r.right - r.left, 26.0), ink)?;
        self.center(Font::Small, t(name), rect(r.left + 2.0, r.top + 36.0, r.right - r.left - 4.0, 18.0), ink)
    }
    fn slider(&mut self, r: D2D_RECT_F, v: f32, a: Act) -> Result<()> {
        let (w, mid) = (r.right - r.left, (r.top + r.bottom) / 2.0);
        self.hits.push((r, a));
        self.c.rrect(rect(r.left, mid - 3.0, w, 6.0), 3.0, self.fg, 0.2)?;
        self.c.rrect(rect(r.left, mid - 3.0, (w * v).max(6.0), 6.0), 3.0, self.accent, 1.0)?;
        self.c.rrect(rect(r.left + w * v - 8.0, mid - 8.0, 16.0, 16.0), 8.0, [0.0; 3], 0.12)?;
        self.c.rrect(rect(r.left + w * v - 7.5, mid - 7.5, 15.0, 15.0), 7.5, [1.0; 3], 1.0)
    }
    fn meter(&mut self, r: D2D_RECT_F, name: &'static str, value: &str, k: f32) -> Result<()> {
        self.text(Font::SmallBold, t(name), rect(r.left, r.top, 80.0, 18.0))?;
        self.slot += 1;
        let w = self.c.measure(5000 + self.slot, Font::Small, value)?;
        self.c.label(self.slot, Font::Small, value, rect(r.right - w, r.top, w + 2.0, 18.0), self.fg)?;
        let w = r.right - r.left;
        self.c.rrect(rect(r.left, r.top + 21.0, w, 5.0), 2.5, self.fg, 0.16)?;
        self.c.rrect(rect(r.left, r.top + 21.0, (w * k.clamp(0.0, 1.0)).max(5.0), 5.0), 2.5, self.accent, 1.0)
    }
    fn playing(&mut self, y: f32, p: &Playing) -> Result<()> {
        let r = rect(PAD, y, IN, 64.0);
        self.card(r)?;
        self.text(Font::SmallBold, &p.title, rect(PAD + 14.0, y + 12.0, IN - 138.0, 20.0))?;
        let artist = if p.artist.is_empty() { t("Unknown artist") } else { &p.artist };
        self.text(Font::Small, artist, rect(PAD + 14.0, y + 32.0, IN - 138.0, 18.0))?;
        let keys = [
            ("\u{E892}", Cmd::Previous, p.previous),
            (if p.playing { "\u{E769}" } else { "\u{E768}" }, Cmd::Toggle, true),
            ("\u{E893}", Cmd::Next, p.next),
        ];
        for (i, (g, cmd, ok)) in keys.into_iter().enumerate() {
            let b = rect(PAD + IN - 118.0 + i as f32 * 36.0, y + 15.0, 34.0, 34.0);
            if ok {
                if self.hit(b, Act::Media(cmd)) {
                    self.c.rrect(b, 17.0, self.fg, 0.12)?;
                }
                self.center(Font::Icon, g, b, self.fg)?;
            }
        }
        Ok(())
    }
}

impl State {
    fn dirty(&self) {
        // SAFETY: own window.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
    fn width(&self) -> f32 {
        match self.kind {
            Kind::Tray => self.tray.len().clamp(1, COLUMNS) as f32 * CELL + 2.0 * PAD,
            _ => W,
        }
    }
    fn height(&self) -> f32 {
        let media = if self.playing.is_some() { 72.0 } else { 0.0 };
        match self.kind {
            Kind::Tray => self.tray.len().max(1).div_ceil(COLUMNS) as f32 * CELL + 2.0 * PAD,
            Kind::Control => {
                let apps = if self.apps.is_empty() { 0.0 } else { 38.0 + 34.0 * self.apps.len() as f32 };
                let bright = if self.bright_level.is_some() { 86.0 } else { 0.0 };
                PAD + 112.0 + 8.0 + 62.0 + 8.0 + bright + 78.0 + 8.0 + media + apps + 62.0 + PAD
            }
            Kind::Today => {
                let usage = if self.look.ap.today_system { 130.0 } else { 0.0 };
                PAD + 66.0 + 282.0 + 8.0 + media + usage + 44.0 + PAD
            }
        }
    }
    fn open(&mut self, kind: Kind, right: i32, bottom: i32, st: Status) {
        (self.kind, self.st, self.corner) = (kind, st, (right, bottom));
        self.keep = None;
        // The tray grid is a small, flat panel by the chevron, without a shadow, as on the Windows taskbar.
        let shadow = if kind == Kind::Tray { 0.0 } else { metrics::SHADOW_SIGMA };
        self.panel.set_shape(self.look.ap.radius * self.scale, shadow);
        (self.hot, self.drag) = (None, None);
        // SAFETY: plain query.
        let t = unsafe { GetLocalTime() };
        self.month = (t.wYear as i32, t.wMonth as u32);
        if kind == Kind::Control {
            self.mic = Mic::open();
            match &self.bright {
                Some(b) => b.refresh(),
                None => self.bright = Some(crate::bright::Bright::start(self.hwnd, WM_BRIGHT)),
            }
            self.listen();
        } else {
            let _ = self.load.sample();
        }
        let (tx, h) = (self.tx.clone(), self.hwnd.0 as isize);
        self.media = Some(Media::start(move |p| {
            if tx.send(p).is_ok() {
                // SAFETY: posting to a dead window only fails.
                unsafe {
                    let _ = PostMessageW(Some(HWND(h as _)), WM_MEDIA, WPARAM(0), LPARAM(0));
                }
            }
        }));
        self.snip = Some(ui::snip::Watch::new(self.hwnd, WM_SNIP));
        self.place();
        self.panel.resume(std::time::Duration::from_millis(150));
        self.paint();
        self.open = true;
        self.panel.reveal();
    }
    /// Sizes the window to its content.
    fn place(&mut self) {
        let m = metrics::SHADOW_MARGIN;
        let w = (self.width() * self.scale) as i32 + 2 * m;
        let (cw, ch) = (w - 2 * m, (self.height() * self.scale) as i32);
        // No shadow margin on the bar's side: it would cover the bar.
        let h = ch + m + TOP;
        // The content is laid out from TOP either way; opening upwards only moves the window.
        self.panel.set_rect([m as f32, TOP as f32, cw as f32, ch as f32], self.look.ap.radius * self.scale);
        if self.panel.size() != (w as u32, h as u32) {
            let _ = self.panel.resize(w as u32, h as u32);
        }
        let y = if self.up { self.corner.1 - TOP - ch - (8.0 * self.scale) as i32 } else { self.corner.1 };
        let x = match (self.kind, self.anchor) {
            (Kind::Tray, Some(c)) => c - w / 2,
            _ => self.corner.0 - w + m - 8,
        };
        // SAFETY: own window.
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
        }
        let _ = self.panel.moved();
    }
    fn local(&self, l: LPARAM) -> (f32, f32) {
        let m = metrics::SHADOW_MARGIN as f32;
        let (x, y) = ((l.0 & 0xFFFF) as i16 as f32, (l.0 >> 16 & 0xFFFF) as i16 as f32);
        ((x - m) / self.scale, (y - TOP as f32) / self.scale)
    }
    fn at(&self, l: LPARAM) -> Option<usize> {
        let (x, y) = self.local(l);
        self.hits.iter().rposition(|h| inside(&h.0, x, y))
    }
    /// The name of the tray icon under the pointer, below its cell.
    fn tray_tip(&mut self) {
        let Some((r, Act::Tray(k))) = self.hot.and_then(|i| self.hits.get(i)).copied() else {
            if let Some(t) = &mut self.tip {
                t.hide();
            }
            return;
        };
        let Some(name) = self.tray.get(k).map(|e| e.0.clone()) else { return };
        if self.tip.is_none() {
            self.tip = ui::menu::Tip::new();
        }
        let mut wr = RECT::default();
        // SAFETY: own window.
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut wr);
        }
        let m = metrics::SHADOW_MARGIN as f32;
        let at = POINT {
            x: wr.left + (m + (r.left + r.right) / 2.0 * self.scale) as i32,
            y: wr.top + TOP + (r.bottom * self.scale) as i32,
        };
        if let Some(t) = &mut self.tip {
            t.show(self.hwnd, at, &name);
        }
    }
    fn app(&self, id: u64) -> Option<&Session> {
        self.apps.iter().find(|s| s.id == id)
    }
    /// Apps that were heard in the last moment; a stopped one leaves soon, a short pause does not flicker.
    fn listen(&mut self) {
        let now = Instant::now();
        let all = sys::sessions(8);
        for s in all.iter().filter(|s| s.audible()) {
            self.heard.insert(s.id, now);
        }
        self.heard.retain(|_, t| now.duration_since(*t).as_millis() < 1500);
        self.apps = all.into_iter().filter(|s| self.heard.contains_key(&s.id)).take(4).collect();
    }
    /// Turns the volume control under the pointer.
    fn wheel(&mut self, x: f32, y: f32, notches: f32) {
        let Some(a) = self.hits.iter().rev().find(|h| inside(&h.0, x, y)).map(|h| h.1) else { return };
        let step = notches * self.look.ap.wheel_step;
        match a {
            Act::Volume | Act::Mute => {
                let v = self.st.vol.map_or(0.0, |v| v.0);
                let v = (v + step).clamp(0.0, 1.0);
                self.st.vol = Some((v, false));
                self.tell(WM_SET_VOLUME, (v * 1000.0) as usize);
            }
            Act::AppVolume(i) | Act::AppMute(i) => {
                if let Some(s) = self.app(i) {
                    s.set(s.get().0 + step);
                }
            }
            Act::Brightness => {
                if let Some(v) = self.bright_level {
                    self.set_level(a, (v + step).clamp(0.0, 1.0));
                }
            }
            Act::Month(_) | Act::Today if self.kind == Kind::Today => {
                self.run(Act::Month(if notches > 0.0 { -1 } else { 1 }));
            }
            _ => return,
        }
        self.dirty();
    }
    /// What a slider shows, 0 to 1.
    fn level(&self, a: Act) -> Option<f32> {
        match a {
            Act::Volume => Some(self.st.vol.map_or(0.0, |v| v.0)),
            Act::Brightness => self.bright_level,
            Act::AppVolume(i) => self.app(i).map(|s| s.get().0),
            _ => None,
        }
    }
    fn slide(&mut self, a: Act, x: f32) {
        let Some(r) = self.hits.iter().find(|h| h.1 == a).map(|h| h.0) else { return };
        let v = ((x - r.left) / (r.right - r.left)).clamp(0.0, 1.0);
        self.set_level(a, v);
    }
    fn set_level(&mut self, a: Act, v: f32) {
        match a {
            Act::Brightness => {
                self.bright_level = Some(v);
                if let Some(b) = &self.bright {
                    b.set(v);
                }
            }
            Act::AppVolume(i) => {
                if let Some(s) = self.app(i) {
                    s.set(v)
                }
            }
            _ => {
                self.st.vol = Some((v, false));
                self.tell(WM_SET_VOLUME, (v * 1000.0) as usize);
            }
        }
        self.dirty();
    }
    fn tell(&self, m: u32, w: usize) {
        // SAFETY: own bar window.
        unsafe {
            let _ = PostMessageW(Some(self.owner), m, WPARAM(w), LPARAM(0));
        }
    }

    fn paint(&mut self) {
        if self.draw().is_err() {
            let (w, h) = self.panel.size();
            let _ = self.panel.recreate(w, h).and_then(|()| self.draw());
        }
    }

    fn draw(&mut self) -> Result<()> {
        let pal = self.look.on_glass(self.panel.backdrop_dark());
        self.panel.set_palette(pal);
        let s = self.scale;
        let m = metrics::SHADOW_MARGIN as f32 / s;
        let hot = self.hot.and_then(|i| self.hits.get(i)).map(|h| h.1);
        let (look, kind, st) = (&self.look, self.kind, self.st);
        let (mic, apps, playing) = (self.mic.as_ref().map(Mic::muted), &self.apps, &self.playing);
        let bright = self.bright_level;
        if kind == Kind::Tray && self.tray_bmp.len() != self.tray.len() {
            let n = (16.0 * s).round() as i32;
            let d2d = self.panel.d2d().clone();
            self.tray_bmp = self
                .tray
                .iter()
                .map(|e| e.1.as_ref().and_then(|(px, k)| ui::bitmap(&d2d, px, *k as u32, *k as u32).ok()))
                .collect();
            let _ = n;
        }
        let bmps = self.tray_bmp.clone();
        let (usage, month, text) = (self.usage, self.month, &mut self.text);
        let mut hits = vec![];
        self.panel.render(|dc| {
            let t = windows_numerics::Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: m * s, M32: TOP as f32 };
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { dc.SetTransform(&t) };
            let mut f = Frame {
                c: Canvas { dc, text },
                hits: vec![],
                hot,
                fg: pal.text,
                accent: look.accent,
                on: look.on_accent,
                slot: if kind == Kind::Control { 0 } else { 1000 },
            };
            match kind {
                Kind::Control => control(&mut f, look, st, mic, bright, apps, playing.as_ref())?,
                Kind::Today => today(&mut f, month, playing.as_ref(), look.ap.today_system.then_some(usage))?,
                Kind::Tray => tray_grid(&mut f, &bmps)?,
            }
            hits = std::mem::take(&mut f.hits);
            // SAFETY: as above.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::identity()) };
            Ok(())
        })?;
        self.hits = hits;
        Ok(())
    }

    fn run(&mut self, a: Act) -> bool {
        match a {
            Act::Tray(k) => {
                // SAFETY: posting to the bar.
                unsafe {
                    let _ = PostMessageW(Some(self.owner), WM_TRAY_PICK, WPARAM(k), LPARAM(0));
                }
                return true;
            }
            Act::Mute => self.tell(WM_SET_VOLUME, usize::MAX),
            Act::Mic => {
                if let Some(m) = &self.mic {
                    m.toggle()
                }
            }
            Act::Awake => self.tell(WM_AWAKE, 0),
            Act::Mode => {
                if !ui::appearance::safe_mode() {
                    let _ = ui::appearance::update(|a| {
                        a.mode = match a.mode {
                            ColorMode::Auto => ColorMode::Light,
                            ColorMode::Light => ColorMode::Dark,
                            ColorMode::Dark => ColorMode::Auto,
                        }
                    });
                }
            }
            Act::Media(c) => {
                if let Some(m) = &self.media {
                    m.send(c)
                }
                // Answer the click at once; the player's own report follows.
                if let (Cmd::Toggle, Some(p)) = (c, &mut self.playing) {
                    p.playing = !p.playing;
                    self.asked = Some((Instant::now(), p.playing));
                }
            }
            Act::AppMute(i) => {
                if let Some(s) = self.app(i) {
                    s.toggle_mute()
                }
            }
            Act::Month(d) => self.month = calendar::step(self.month.0, self.month.1, d),
            Act::Today => {
                // SAFETY: plain query.
                let t = unsafe { GetLocalTime() };
                self.month = (t.wYear as i32, t.wMonth as u32);
            }
            Act::Open(u) => {
                ui::shell::run(ui::shell::Action::Open, u.into());
                return true;
            }
            Act::Launch(e, args) => {
                ui::appearance::launch(e, args);
                return true;
            }
            Act::Volume | Act::Brightness | Act::AppVolume(_) => {}
        }
        self.dirty();
        false
    }
}

fn control(
    f: &mut Frame,
    look: &Look,
    st: Status,
    mic: Option<bool>,
    bright: Option<f32>,
    apps: &[Session],
    playing: Option<&Playing>,
) -> Result<()> {
    let half = (IN - 8.0) / 2.0;
    let mut y = PAD;
    f.card(rect(PAD, y, IN, 112.0))?;
    let net = match st.net {
        Net::Offline => t("Offline"),
        Net::Wired => t("Connected"),
        Net::Wireless => "Wi-Fi",
    };
    let cell =
        |i: usize| rect(PAD + 4.0 + (i % 2) as f32 * (half + 4.0), PAD + 4.0 + (i / 2) as f32 * 52.0, half - 4.0, 52.0);
    f.toggle(
        cell(0),
        crate::net_glyph(st.net),
        "Network",
        net,
        st.net != Net::Offline,
        Act::Open("ms-settings:network-status"),
    )?;
    let (awake, astate) = (st.awake, if st.awake { t("Screen stays on") } else { t("Off") });
    f.toggle(cell(1), "\u{E7E8}", "Stay awake", astate, awake, Act::Awake)?;
    f.toggle(cell(2), "\u{E702}", "Bluetooth", t("Settings"), false, Act::Open("ms-settings:bluetooth"))?;
    let (muted, mstate) = match mic {
        None => (false, t("No device")),
        Some(true) => (false, t("Muted")),
        Some(false) => (true, t("On")),
    };
    f.toggle(cell(3), if muted { "\u{E720}" } else { "\u{EC54}" }, "Microphone", mstate, muted, Act::Mic)?;
    y += 120.0;
    let w4 = (IN - 24.0) / 4.0;
    let at = |i: usize, y: f32| rect(PAD + i as f32 * (w4 + 8.0), y, w4, 62.0);
    let mode = match look.ap.mode {
        ColorMode::Auto => t("Auto"),
        ColorMode::Light => t("Light"),
        ColorMode::Dark => t("Dark"),
    };
    let custom = look.ap.mode != ColorMode::Auto;
    f.small(at(0, y), "\u{E708}", "Focus", false, Act::Open("ms-settings:quiethours"))?;
    f.small(at(1, y), "\u{E793}", mode, custom, Act::Mode)?;
    f.small(at(2, y), "\u{E7F5}", "Night light", false, Act::Open("ms-settings:nightlight"))?;
    f.small(at(3, y), "\u{E7F4}", "Display", false, Act::Open("ms-settings:display"))?;
    y += 70.0;
    if let Some(b) = bright {
        f.card(rect(PAD, y, IN, 78.0))?;
        f.text(Font::SmallBold, t("Display"), rect(PAD + 14.0, y + 8.0, 120.0, 20.0))?;
        f.center(Font::Small, &format!("{:.0}%", b * 100.0), rect(PAD + IN - 84.0, y + 8.0, 70.0, 20.0), f.fg)?;
        f.center(Font::Icon, "\u{E706}", rect(PAD + 10.0, y + 34.0, 32.0, 32.0), f.fg)?;
        f.slider(rect(PAD + 54.0, y + 36.0, IN - 74.0, 28.0), b, Act::Brightness)?;
        y += 86.0;
    }
    f.card(rect(PAD, y, IN, 78.0))?;
    f.text(Font::SmallBold, t("Sound"), rect(PAD + 14.0, y + 8.0, 120.0, 20.0))?;
    let pct =
        st.vol.map_or(t("No device").into(), |v| if v.1 { t("Muted").into() } else { format!("{:.0}%", v.0 * 100.0) });
    f.center(Font::Small, &pct, rect(PAD + IN - 84.0, y + 8.0, 70.0, 20.0), f.fg)?;
    let g = rect(PAD + 10.0, y + 34.0, 32.0, 32.0);
    if f.hit(g, Act::Mute) {
        f.c.rrect(g, 16.0, f.fg, 0.12)?;
    }
    f.center(Font::Icon, crate::volume_glyph(st.vol), g, f.fg)?;
    let v = st.vol.map_or(0.0, |v| if v.1 { 0.0 } else { v.0 });
    f.slider(rect(PAD + 54.0, y + 36.0, IN - 74.0, 28.0), v, Act::Volume)?;
    y += 86.0;
    if let Some(p) = playing {
        f.playing(y, p)?;
        y += 72.0;
    }
    if !apps.is_empty() {
        let h = 30.0 + 34.0 * apps.len() as f32;
        f.card(rect(PAD, y, IN, h))?;
        f.text(Font::SmallBold, t("Apps playing sound"), rect(PAD + 14.0, y + 6.0, 220.0, 20.0))?;
        for (i, a) in apps.iter().enumerate() {
            let (v, muted) = a.get();
            let r = y + 28.0 + i as f32 * 34.0;
            let g = rect(PAD + 10.0, r, 30.0, 30.0);
            f.hit(g, Act::AppMute(a.id));
            f.center(Font::Icon, crate::volume_glyph(Some((v, muted))), g, f.fg)?;
            f.text(Font::Small, &a.name, rect(PAD + 46.0, r + 4.0, 108.0, 22.0))?;
            f.slider(rect(PAD + 162.0, r + 2.0, IN - 182.0, 26.0), if muted { 0.0 } else { v }, Act::AppVolume(a.id))?;
        }
        y += h + 8.0;
    }
    f.small(at(0, y), "\u{E722}", "Screenshot", false, Act::Open("ms-screenclip:"))?;
    f.small(at(1, y), "\u{E7C4}", "Overview", false, Act::Launch("overview.exe", &["--show"]))?;
    f.small(at(2, y), "\u{E713}", "Settings", false, Act::Launch("settings.exe", &[]))?;
    f.small(at(3, y), "\u{E72E}", "Lock", false, Act::Open("lock:"))
}

fn today(f: &mut Frame, month: (i32, u32), playing: Option<&Playing>, usage: Option<Option<(u32, u32)>>) -> Result<()> {
    // SAFETY: plain query.
    let now = unsafe { GetLocalTime() };
    let mut y = PAD;
    f.text(Font::Big, &time(&now), rect(PAD + 8.0, y, IN, 40.0))?;
    f.text(Font::Body, &date(&now, w!("dddd, d MMMM")), rect(PAD + 9.0, y + 40.0, IN, 22.0))?;
    y += 66.0;
    f.card(rect(PAD, y, IN, 282.0))?;
    let first =
        SYSTEMTIME { wYear: month.0.clamp(1601, 9999) as u16, wMonth: month.1 as u16, wDay: 1, ..Default::default() };
    f.text(Font::Title, &date(&first, w!("MMMM yyyy")), rect(PAD + 16.0, y + 10.0, 180.0, 26.0))?;
    for (i, (g, a)) in
        [("\u{E76B}", Act::Month(-1)), ("\u{E915}", Act::Today), ("\u{E76C}", Act::Month(1))].into_iter().enumerate()
    {
        let b = rect(PAD + IN - 102.0 + i as f32 * 30.0, y + 9.0, 28.0, 28.0);
        if f.hit(b, a) {
            f.c.rrect(b, 14.0, f.fg, 0.12)?;
        }
        f.center(Font::Icon, g, b, f.fg)?;
    }
    // LOCALE_IFIRSTDAYOFWEEK: 0 = Monday.
    let start = locale(0x100C).parse::<u32>().unwrap_or(0);
    let cw = (IN - 20.0) / 7.0;
    let cell = |k: u32| rect(PAD + 10.0 + (k % 7) as f32 * cw, y + 70.0 + (k / 7) as f32 * 34.0, cw, 34.0);
    for d in 0..7u32 {
        // LOCALE_SSHORTESTDAYNAME1 = Monday.
        // Vietnamese one-letter names repeat; its abbreviations (T2 to CN) do not.
        let n = locale(if ui::lang::vietnamese() { 0x31 } else { 0x60 } + (start + d) % 7);
        f.center(Font::Small, &n, rect(PAD + 10.0 + d as f32 * cw, y + 44.0, cw, 22.0), f.fg)?;
    }
    let lead = calendar::lead(month.0, month.1, start);
    for d in 1..=calendar::length(month.0, month.1) {
        let r = cell(lead + d - 1);
        let is = (now.wYear as i32, now.wMonth as u32, now.wDay as u32) == (month.0, month.1, d);
        let ink = if is { f.on } else { f.fg };
        if is {
            let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
            f.c.rrect(rect(cx - 15.0, cy - 15.0, 30.0, 30.0), 15.0, f.accent, 1.0)?;
        }
        f.center(if is { Font::SmallBold } else { Font::Small }, &d.to_string(), r, ink)?;
    }
    y += 290.0;
    if let Some(p) = playing {
        f.playing(y, p)?;
        y += 72.0;
    }
    if let Some(usage) = usage {
        f.card(rect(PAD, y, IN, 122.0))?;
        let row = |i: usize| rect(PAD + 16.0, y + 12.0 + i as f32 * 35.0, IN - 32.0, 30.0);
        let pct = |v: Option<u32>| v.map_or("…".into(), |v| format!("{v}%"));
        f.meter(row(0), "CPU", &pct(usage.map(|u| u.0)), usage.map_or(0.0, |u| u.0 as f32 / 100.0))?;
        f.meter(row(1), "Memory", &pct(usage.map(|u| u.1)), usage.map_or(0.0, |u| u.1 as f32 / 100.0))?;
        if let Some((used, total)) = sys::disk() {
            let n = |v| format!("{:.0}", gb(v));
            let s = ui::lang::fill("{} of {} GB", &[&n(used), &n(total)]);
            f.meter(row(2), "Disk", &s, used as f32 / total.max(1) as f32)?;
        }
        y += 130.0;
    }
    let r = rect(PAD, y, IN, 44.0);
    let hot = f.hit(r, Act::Open("ms-actioncenter:"));
    f.lift(r, 16.0, if hot { 0.14 } else { 0.0 })?;
    f.center(Font::SmallBold, t("Open Windows notifications"), r, f.fg)
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_GETOBJECT => {
            if let Some(r) = uia::List::new(h, Access(h)).get_object(w, l) {
                return r;
            }
            // SAFETY: forwarding.
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_DESTROY => uia::List::release(h),
        WM_PAINT => {
            with(State::paint);
            // SAFETY: own window.
            unsafe {
                let _ = ValidateRect(Some(h), None);
            }
        }
        WM_BG => {
            with(|s| {
                if s.panel.on_background(w.0).unwrap_or(true) {
                    s.dirty()
                }
            });
        }
        // The overlay takes the focus and so closes us right after the picture; nothing to undo here, showing
        // the panel again sets the exclusion afresh.
        WM_SNIP => {
            with(|s| s.panel.expose(true));
        }
        WM_BRIGHT => {
            with(|s| {
                // While the slider is held, its own position wins over a late reading.
                if s.drag != Some(Act::Brightness) {
                    let before = s.height();
                    s.bright_level = (w.0 != usize::MAX).then(|| w.0 as f32 / 1000.0);
                    if s.open && s.height() != before {
                        s.place();
                    }
                    s.dirty();
                }
            });
        }
        WM_MEDIA => {
            with(|s| {
                let before = s.height();
                while let Ok(mut p) = s.rx.try_recv() {
                    if let (Some((t, want)), Some(p)) = (s.asked, &mut p) {
                        if p.playing == want || t.elapsed().as_millis() > 2500 {
                            s.asked = None;
                        } else {
                            p.playing = want;
                        }
                    }
                    s.playing = p;
                }
                if s.height() != before {
                    s.place();
                }
                s.dirty();
            });
        }
        WM_TIMER if w.0 == T_KEEP => {
            // Decided first, acted on after: closing borrows the state again.
            let verdict = with(|s| {
                let Some((pid, since)) = s.keep else { return Some(false) };
                // SAFETY: plain queries.
                let (fg, mut p) = (unsafe { GetForegroundWindow() }, 0);
                unsafe { GetWindowThreadProcessId(fg, Some(&mut p)) };
                if fg == s.hwnd {
                    // Back in the grid: closes again on the next click outside.
                    s.keep = None;
                    return Some(false);
                }
                if !s.open {
                    return Some(false);
                }
                // The menu is up, or about to be: menus often do not take the focus themselves.
                let early = since.elapsed().as_millis() < 600 && (p == pid || p == std::process::id());
                if menu_of(pid) || early {
                    return None;
                }
                // The menu is gone, or the focus went elsewhere.
                s.keep = None;
                Some(true)
            })
            .flatten();
            if let Some(close_it) = verdict {
                // SAFETY: own timer.
                unsafe {
                    let _ = KillTimer(Some(h), T_KEEP);
                }
                if close_it {
                    close(h);
                }
            }
        }
        WM_TIMER => {
            with(|s| {
                // The player never did what was asked: show what it really does.
                if s.asked.is_some_and(|a| a.0.elapsed().as_millis() > 2500) {
                    s.asked = None;
                    if let Some(m) = &s.media {
                        m.send(Cmd::Refresh);
                    }
                }
                s.ticks += 1;
                if s.kind == Kind::Today {
                    // CPU load is measured over a second.
                    if s.ticks % 3 == 0 {
                        s.usage = s.load.sample().or(s.usage);
                    }
                } else if s.drag.is_none() {
                    let before = s.height();
                    s.listen();
                    if s.height() != before {
                        s.place();
                    }
                }
                s.dirty();
            });
        }
        // The shadow margin is not the panel: the pointer goes through to the bar under it (same thread), so the
        // chevron or the clock below a panel that opens upwards can still be pressed to close it.
        WM_NCHITTEST => {
            let (x, y) = ((l.0 & 0xFFFF) as i16 as i32, (l.0 >> 16 & 0xFFFF) as i16 as i32);
            let inside = with(|s| {
                let mut r = RECT::default();
                // SAFETY: own window.
                unsafe {
                    let _ = GetWindowRect(h, &mut r);
                }
                let m = metrics::SHADOW_MARGIN;
                let (w, ch) = ((s.width() * s.scale) as i32, (s.height() * s.scale) as i32);
                x >= r.left + m && x < r.left + m + w && y >= r.top + TOP && y < r.top + TOP + ch
            })
            .unwrap_or(true);
            return if inside {
                // SAFETY: forwarding.
                unsafe { DefWindowProcW(h, m, w, l) }
            } else {
                LRESULT(HTTRANSPARENT as isize)
            };
        }
        WM_ACTIVATE if w.0 & 0xFFFF == WA_INACTIVE as usize => {
            // The program's menu took the focus; T_KEEP decides.
            if with(|s| s.keep.is_none()).unwrap_or(true) {
                close(h);
            }
        }
        WM_KEYDOWN if w.0 == VK_ESCAPE.0 as usize => hide(h),
        WM_UIA_SET => {
            with(|s| {
                if let Some(a) = s.hits.get(w.0.wrapping_sub(1)).map(|h| h.1).filter(|a| a.slider()) {
                    s.set_level(a, l.0 as f32 / 100.0);
                }
            });
        }
        WM_LBUTTONDOWN => {
            with(|s| {
                if let Some(a) = s.at(l).map(|i| s.hits[i].1)
                    && a.slider()
                {
                    s.drag = Some(a);
                    // SAFETY: own window.
                    unsafe { SetCapture(h) };
                    let x = s.local(l).0;
                    s.slide(a, x);
                }
            });
        }
        WM_MOUSEMOVE => {
            with(|s| {
                if let Some(a) = s.drag {
                    let x = s.local(l).0;
                    s.slide(a, x);
                } else {
                    let hot = s.at(l);
                    if hot != s.hot {
                        s.hot = hot;
                        s.dirty();
                        if s.kind == Kind::Tray {
                            s.tray_tip();
                        }
                    }
                }
            });
        }
        WM_RBUTTONUP => {
            // A program's own menu, from the tray grid.
            if let Some(Some(Act::Tray(k))) = with(|s| s.at(l).map(|i| s.hits[i].1)) {
                // The grid stays open while the program's menu is up, as on the Windows taskbar.
                with(|s| {
                    let mut pid = 0;
                    if let Some(e) = s.tray.get(k) {
                        // SAFETY: plain query.
                        unsafe { GetWindowThreadProcessId(HWND(e.2 as _), Some(&mut pid)) };
                    }
                    s.keep = Some((pid, Instant::now()));
                });
                // SAFETY: own window.
                unsafe {
                    let _ = SetTimer(Some(h), T_KEEP, 150, None);
                }
                let owner = with(|s| s.owner).unwrap_or_default();
                // SAFETY: posting to the bar.
                unsafe {
                    let _ = PostMessageW(Some(owner), WM_TRAY_PICK, WPARAM(k), LPARAM(1));
                }
            }
        }
        WM_LBUTTONUP => {
            let act = with(|s| if s.drag.take().is_some() { None } else { s.at(l).map(|i| s.hits[i].1) }).flatten();
            // SAFETY: own window.
            unsafe {
                let _ = ReleaseCapture();
            }
            if act == Some(Act::Open("lock:")) {
                hide(h);
                // SAFETY: documented call.
                unsafe {
                    let _ = windows::Win32::System::Shutdown::LockWorkStation();
                }
            } else if let Some(a) = act
                && with(|s| s.run(a)) == Some(true)
            {
                hide(h);
            }
        }
        WM_MOUSEWHEEL => {
            // Touchpads send fractions of a notch.
            let d = (w.0 >> 16) as i16 as f32 / 120.0;
            with(|s| {
                let mut p = POINT { x: (l.0 & 0xFFFF) as i16 as i32, y: (l.0 >> 16 & 0xFFFF) as i16 as i32 };
                // SAFETY: own window.
                unsafe {
                    let _ = ScreenToClient(h, &mut p);
                }
                let (x, y) = s.local(LPARAM(((p.y as isize) << 16) | (p.x as isize & 0xFFFF)));
                s.wheel(x, y, d);
            });
        }
        // SAFETY: forwarding.
        _ => return unsafe { DefWindowProcW(h, m, w, l) },
    }
    LRESULT(0)
}

/// The tray grid: one cell per icon, as in the Windows taskbar's overflow.
fn tray_grid(f: &mut Frame, bmps: &[Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap1>]) -> Result<()> {
    for (k, b) in bmps.iter().enumerate() {
        let (col, row) = ((k % COLUMNS) as f32, (k / COLUMNS) as f32);
        let r = rect(PAD + col * CELL, PAD + row * CELL, CELL, CELL);
        if f.hit(r, Act::Tray(k)) {
            f.c.rrect(rect(r.left + 2.0, r.top + 2.0, CELL - 4.0, CELL - 4.0), 8.0, f.fg, 0.12)?;
        }
        if let Some(b) = b {
            let i = rect(r.left + (CELL - 16.0) / 2.0, r.top + (CELL - 16.0) / 2.0, 16.0, 16.0);
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe {
                f.c.dc.DrawBitmap(
                    b,
                    Some(&i),
                    1.0,
                    windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                    None,
                    None,
                )
            };
        }
    }
    Ok(())
}

/// A menu of `pid` is on screen: Windows' own (#32768) or a program's popup without a title bar (Qt, WinForms,
/// Electron), visible and not a tooltip.
fn menu_of(pid: u32) -> bool {
    struct Find(u32, bool);
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        // SAFETY: `l` points to the Find below, alive during the enumeration; plain queries.
        unsafe {
            let f = &mut *(l.0 as *mut Find);
            let mut p = 0;
            GetWindowThreadProcessId(h, Some(&mut p));
            if p != f.0 || !IsWindowVisible(h).as_bool() {
                return true.into();
            }
            let mut c = [0u16; 32];
            let n = GetClassNameW(h, &mut c);
            let class = platform_windows::from_wide(&c[..n.max(0) as usize]);
            let style = GetWindowLongW(h, GWL_STYLE) as u32;
            let popup = style & WS_POPUP.0 != 0 && style & WS_CAPTION.0 != WS_CAPTION.0;
            if class == "#32768" || (popup && !class.starts_with("tooltips")) {
                f.1 = true;
                return false.into();
            }
            true.into()
        }
    }
    let mut f = Find(pid, false);
    // SAFETY: callback only reads; `f` outlives the call.
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut Find as isize));
    }
    f.1
}
