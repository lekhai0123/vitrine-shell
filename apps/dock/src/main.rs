#![windows_subsystem = "windows"]
//! macOS-inspired dock. Coexists with the native taskbar, or hides it on request; nothing in the shell is
//! replaced or hooked.
//! dock [--safe] [--quit] [--stats FILE] [--restore-taskbar]
mod corners;
mod drop;
mod layout;
mod preview;
mod stack;
mod taskbar;
mod track;

use glass_engine::panel::{PARKED, Panel};
use layout::{Cell, PAD};
use platform_windows::window::pump_until;
use platform_windows::{Handle, qpc, wide};
use preview::{Preview, WM_PREVIEW_CLICK, WM_PREVIEW_LEFT};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, channel};
use theme::{Edge, Hide, Role, Spring};
use track::{Item, Pin, Tracker};
use ui::lang::{fill, t};
use ui::shell::{self, Action, Icons};
use ui::uia::{self, Act, Info};
use ui::{Canvas, Font, Look, Text, rect};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{OleInitialize, RegisterDragDrop, RevokeDragDrop};
use windows::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("VitrineDock");
const SENSOR: PCWSTR = w!("VitrineDockInput");
const WM_BG: u32 = WM_APP + 1;
const WM_ICON: u32 = WM_APP + 2;
const WM_EVENT: u32 = WM_APP + 3;
const WM_BAR: u32 = WM_APP + 4;
/// Activate an item by id (UI Automation).
const WM_INVOKE: u32 = WM_APP + 5;
/// lparam = number of items in the Recycle Bin.
const WM_TRASH: u32 = WM_APP + 6;
/// The Windows screen snip is starting.
const WM_SNIP: u32 = WM_APP + 7;
/// From the pacing thread: the next animation frame is due.
const WM_FRAME: u32 = WM_APP + 8;

/// Animation pacing on its own thread. Waiting for the next composition (`DwmFlush`) on the window's thread
/// kept a click waiting up to a refresh while the icons were moving; here it waits elsewhere and only posts
/// "draw the next frame", so input is handled at once and frames keep the display's rhythm.
mod pacing {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::*};
    use std::thread::Thread;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

    static RUN: AtomicBool = AtomicBool::new(false);
    /// A frame message is on its way; at most one is ever queued.
    static PENDING: AtomicBool = AtomicBool::new(false);
    static TARGET: AtomicIsize = AtomicIsize::new(0);
    static THREAD: OnceLock<Thread> = OnceLock::new();

    pub fn run(hwnd: HWND, on: bool) {
        RUN.store(on, Relaxed);
        if !on {
            return;
        }
        TARGET.store(hwnd.0 as isize, Relaxed);
        let t = THREAD.get_or_init(|| {
            std::thread::Builder::new()
                .name("pacing".into())
                .spawn(|| {
                    loop {
                        if !RUN.load(Relaxed) {
                            std::thread::park();
                            continue;
                        }
                        // SAFETY: no arguments.
                        if unsafe { DwmFlush() }.is_err() {
                            std::thread::sleep(std::time::Duration::from_millis(16));
                        }
                        if RUN.load(Relaxed) && !PENDING.swap(true, AcqRel) {
                            // SAFETY: posting to our own window; a dead one only fails.
                            unsafe {
                                let h = HWND(TARGET.load(Relaxed) as _);
                                if PostMessageW(Some(h), super::WM_FRAME, WPARAM(0), LPARAM(0)).is_err() {
                                    PENDING.store(false, Release);
                                }
                            }
                        }
                    }
                })
                .map(|j| j.thread().clone())
                .unwrap_or_else(|_| std::thread::current())
        });
        t.unpark();
    }

    /// Called when the frame message is handled.
    pub fn arrived() {
        PENDING.store(false, Release);
    }
}
/// Harness: wparam = item index, returns its screen centre packed as x | y << 16, or 0.
const WM_LOCATE: u32 = WM_APP + 20;
const T_REFRESH: usize = 1;
const T_HOVER: usize = 2;
const T_LEAVE: usize = 3;
const T_VISIBLE: usize = 4;
const T_SNIP: usize = 5;
/// Watches the taskbar shown for its notification area.
const T_TRAY: usize = 9;
/// A file held over a running app's icon: its window comes to the front (or its preview stays open).
const T_SPRING: usize = 10;
/// Looks every half minute whether an animated wallpaper started or stopped (see `animated_wallpaper`).
const T_WALL: usize = 11;
/// How long a dragged file rests on an icon or a preview before the window comes forward, ms.
pub const SPRING_MS: u32 = 800;
/// From the menu bar: show the taskbar for its notification area.
pub const WM_TRAY: u32 = WM_APP + 25;
/// From the stack, once it closed.
pub const WM_STACK_CLOSED: u32 = WM_APP + 26;
/// Thickness of the strip that reveals a hidden dock, physical pixels.
const STRIP: i32 = 3;
/// Transparent border for the shadow.
const M: f32 = 18.0;
const EDGE_GAP: f32 = 6.0;
const LABEL: f32 = 40.0;

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Config {
    pins: Option<Vec<Pin>>,
    folders: Option<Vec<Pin>>,
}

struct Dock {
    /// The dock's own menu is open.
    menu_open: bool,
    /// The taskbar is shown for a moment for its notification area.
    peeking: Option<std::time::Instant>,
    tray_seen: std::time::Instant,
    /// When a preview last opened: the next one follows without the full wait.
    previewed: Option<f64>,
    /// A file is being dragged over the dock (or its preview) right now.
    file_drag: bool,
    /// Draws everything and lets input through.
    hwnd: HWND,
    /// Receives the input: invisible, only as large as the dock currently is. A window region on the
    /// drawing window would do the same, but Windows paints regions of capture-excluded windows black.
    sensor: HWND,
    /// All application windows, for "hide when covered".
    wins: Vec<isize>,
    panel: Panel,
    look: Look,
    text: Text,
    scale: f32,
    pins: Vec<Pin>,
    folders: Vec<Pin>,
    /// Recycle Bin item count last seen, for the empty/full icon.
    trash: i64,
    items: Vec<Item>,
    tracker: Tracker,
    icons: Icons,
    icon_rx: Receiver<shell::Icon>,
    bitmaps: HashMap<String, Option<ID2D1Bitmap1>>,
    preview: Option<Preview>,
    /// Pointer position along the main axis in resting coordinates.
    cursor: f32,
    hover: Option<usize>,
    inside: bool,
    zoom: Spring,
    /// 0 = shown, 1 = hidden behind the screen edge.
    slide: Spring,
    /// The capture is paused; see `doze`.
    asleep: bool,
    locked: bool,
    last: f64,
    /// Input is accepted in the whole magnified area.
    big: bool,
    region: Option<[i32; 4]>,
    /// A visibility check is already scheduled.
    checking: bool,
    fullscreen: bool,
    /// The native taskbar is currently hidden by us.
    replaced: bool,
    /// Screen space reserved through the AppBar API.
    reserved: Option<RECT>,
    foreground: isize,
    attention: HashSet<isize>,
    press: Option<(i32, i32, usize)>,
    dragging: Option<usize>,
    /// An animated wallpaper was found (see `animated_wallpaper`).
    animated: bool,
    /// Intervals between consecutive animation frames, ms.
    frames: Vec<f64>,
    was_animating: bool,
    shell_msg: u32,
    launching: HashMap<usize, f64>,
    fg_hook: Option<HWINEVENTHOOK>,
    access: uia::List,
    corners: corners::Corners,
    /// Visible to captures since then, for a screenshot.
    exposed: Option<f64>,
    _snip: ui::snip::Watch,
}

thread_local!(static DOCK: RefCell<Option<Dock>> = const { RefCell::new(None) });
thread_local!(static HWND_: RefCell<isize> = const { RefCell::new(0) });

fn with<T>(f: impl FnOnce(&mut Dock) -> T) -> Option<T> {
    DOCK.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Pinned Vitrine apps and the bin carry their English name in the file.
fn shown(i: &Item) -> &str {
    if i.target == track::TRASH || ui::own_icon(&i.target).is_some() { ui::lang::own(&i.name) } else { &i.name }
}

fn item_id(i: &Item) -> u64 {
    uia::id_of(&format!("{}|{}", i.target, i.pinned))
}

/// What screen readers see: a toolbar of application buttons.
struct Access(HWND);
impl uia::Source for Access {
    fn name(&self) -> String {
        "Dock".into()
    }
    fn is_list(&self) -> bool {
        false
    }
    fn ids(&self) -> Vec<u64> {
        with(|d| d.items.iter().map(item_id).collect()).unwrap_or_default()
    }
    fn info(&self, id: u64) -> Option<Info> {
        with(|d| {
            let k = d.items.iter().position(|i| item_id(i) == id)?;
            let it = &d.items[k];
            let c = d.cells().0[d.cell_of(k)];
            let r = d.to_rect(c.at, d.inset(), c.size, c.size);
            let mut p = POINT { x: (r.left * d.scale) as i32, y: (r.top * d.scale) as i32 };
            // SAFETY: own window.
            unsafe {
                let _ = ClientToScreen(d.hwnd, &mut p);
            }
            let side = (c.size * d.scale) as i32;
            let help = match it.windows.len() {
                0 => t("Not running").into(),
                1 => t("1 window").into(),
                n => fill("{} windows", &[&n]),
            };
            Some(Info {
                name: shown(it).to_string(),
                rect: RECT { left: p.x, top: p.y, right: p.x + side, bottom: p.y + side },
                selected: false,
                focused: false,
                offscreen: d.slide.x >= 1.0 || d.fullscreen,
                place: (k + 1, d.items.len()),
                help,
                range: None,
            })
        })
        .flatten()
    }
    fn at(&self, x: i32, y: i32) -> Option<u64> {
        with(|d| {
            let mut p = POINT { x, y };
            // SAFETY: own window.
            unsafe {
                let _ = ScreenToClient(d.hwnd, &mut p);
            }
            let (m, _) = d.axes(p.x, p.y);
            let k = layout::hit(&d.cells().0, m).and_then(|k| d.item_of(k))?;
            d.items.get(k).map(item_id)
        })
        .flatten()
    }
    fn focus(&self) -> Option<u64> {
        None
    }
    fn act(&self, id: u64, act: Act) {
        // Clients focus an element before invoking it.
        if act != Act::Invoke {
            return;
        }
        // SAFETY: own window.
        unsafe {
            let _ = PostMessageW(Some(self.0), WM_INVOKE, WPARAM(0), LPARAM(id as isize));
        }
    }
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, e: u32, h: HWND, obj: i32, _: i32, _: u32, _: u32) {
    // Only top-level windows themselves matter; this runs on our thread via the message queue.
    if obj != OBJID_WINDOW.0 || h.0.is_null() {
        return;
    }
    let d = HWND(HWND_.with_borrow(|h| *h) as _);
    // SAFETY: own window; read-only query.
    unsafe {
        let structural = (EVENT_OBJECT_CREATE..=EVENT_OBJECT_HIDE).contains(&e) || e == EVENT_OBJECT_NAMECHANGE;
        if e == EVENT_OBJECT_LOCATIONCHANGE && GetForegroundWindow() != h {
            return;
        }
        if structural && e != EVENT_OBJECT_DESTROY && GetAncestor(h, GA_ROOT) != h {
            return;
        }
        let _ = PostMessageW(Some(d), WM_EVENT, WPARAM(e as usize), LPARAM(h.0 as isize));
    }
}

impl Dock {
    fn kinds(&self) -> Vec<bool> {
        track::slots(&self.items).iter().map(Option::is_some).collect()
    }
    /// Maps a layout cell to an item index, skipping separators.
    fn item_of(&self, cell: usize) -> Option<usize> {
        track::slots(&self.items).get(cell).copied().flatten()
    }
    fn cell_of(&self, item: usize) -> usize {
        track::slots(&self.items).iter().position(|s| *s == Some(item)).unwrap_or(0)
    }
    /// Which stored list an item belongs to and where: pins or folders. Nothing for running apps and the bin.
    fn stored(&self, item: usize) -> Option<(bool, usize)> {
        let i = self.items.get(item)?;
        if i.pinned {
            Some((false, item))
        } else if i.tail && i.target != track::TRASH {
            Some((true, item - self.items.iter().position(|i| i.tail)?))
        } else {
            None
        }
    }
    fn edge(&self) -> Edge {
        if self.fixed() { Edge::Bottom } else { self.look.ap.dock_edge }
    }
    /// The bar along the whole bottom edge, like the Windows taskbar.
    fn fixed(&self) -> bool {
        self.look.ap.dock_fixed()
    }
    /// Distance between the panel and the screen edge.
    fn gap(&self) -> f32 {
        if self.fixed() { 0.0 } else { EDGE_GAP }
    }
    /// Room around the panel for its shadow.
    fn margin(&self) -> f32 {
        if self.fixed() { 0.0 } else { M }
    }
    /// Distance of an icon's near side from the screen edge, at rest.
    fn inset(&self) -> f32 {
        self.gap() + (self.thickness() - self.base()) / 2.0
    }
    /// The bar never hides.
    fn hiding(&self) -> Hide {
        if self.fixed() { Hide::Never } else { self.look.ap.dock_hide }
    }
    /// Full width of the screen, logical.
    fn screen_width(&self) -> f32 {
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: primary monitor always exists.
        unsafe {
            let _ = GetMonitorInfoW(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY), &mut mi);
        }
        (mi.rcMonitor.right - mi.rcMonitor.left) as f32 / self.scale
    }
    fn work(&self) -> RECT {
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: primary monitor always exists.
        unsafe {
            let m = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
            let _ = GetMonitorInfoW(m, &mut mi);
        }
        let mut w = mi.rcWork;
        // Our own reservation is ours to draw on.
        if let Some(r) = self.reserved {
            match self.edge() {
                Edge::Bottom => w.bottom = w.bottom.max(r.bottom),
                Edge::Left => w.left = w.left.min(r.left),
                Edge::Right => w.right = w.right.max(r.right),
            }
        }
        w
    }

    /// Hides or returns the native taskbar according to the settings.
    fn sync_taskbar(&mut self) {
        let want = self.look.ap.replace_taskbar && !ui::appearance::safe_mode();
        if want {
            self.replaced = taskbar::hide();
        } else {
            // Also cleans up after an earlier run that could not.
            taskbar::restore();
            self.replaced = false;
        }
        self.reserve();
    }

    /// Optional: keeps maximised windows off a dock that never hides. Otherwise it floats above them.
    fn reserve(&mut self) {
        let want = self.fixed() || (self.look.ap.dock_reserve && self.look.ap.dock_hide == Hide::Never);
        let edge = match self.edge() {
            Edge::Bottom => ABE_BOTTOM,
            Edge::Left => ABE_LEFT,
            Edge::Right => ABE_RIGHT,
        };
        let mut d = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: self.hwnd,
            uCallbackMessage: WM_BAR,
            uEdge: edge,
            ..Default::default()
        };
        // SAFETY: AppBar protocol; own window.
        unsafe {
            if !want {
                if self.reserved.take().is_some() {
                    SHAppBarMessage(ABM_REMOVE, &mut d);
                }
                return;
            }
            if self.reserved.is_none() {
                SHAppBarMessage(ABM_NEW, &mut d);
            }
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY), &mut mi);
            let m = mi.rcMonitor;
            let thick = ((self.thickness() + 2.0 * self.gap()) * self.scale).round() as i32;
            let fit = |r: RECT| match edge {
                ABE_BOTTOM => RECT { top: r.bottom - thick, ..r },
                ABE_LEFT => RECT { right: r.left + thick, ..r },
                _ => RECT { left: r.right - thick, ..r },
            };
            d.rc = fit(m);
            SHAppBarMessage(ABM_QUERYPOS, &mut d);
            d.rc = fit(d.rc);
            if self.reserved != Some(d.rc) {
                SHAppBarMessage(ABM_SETPOS, &mut d);
                self.reserved = Some(d.rc);
            }
        }
    }
    /// The fixed bar over an animated wallpaper: once a frame of it is in, the glass holds it and stops capturing,
    /// which also lets captures and Remote Desktop see the bar. A snipping session or a new wallpaper lets go;
    /// the next frame is held again.
    fn hold_frame(&mut self) {
        if self.fixed() && self.animated && self.exposed.is_none() && !self.fullscreen {
            self.panel.expose(true);
        }
    }
    /// Leaves the AppBar list, so maximised windows get the space back.
    fn unreserve(&mut self) {
        if self.reserved.take().is_none() {
            return;
        }
        let mut d = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: self.hwnd, ..Default::default() };
        // SAFETY: AppBar protocol; own window.
        unsafe {
            SHAppBarMessage(ABM_REMOVE, &mut d);
        }
    }
    fn base(&self) -> f32 {
        let w = self.work();
        let room = match self.edge() {
            Edge::Bottom => (w.right - w.left) as f32 / self.scale,
            _ => (w.bottom - w.top) as f32 / self.scale,
        } * 0.82;
        // The bar is as low as the Windows taskbar; its icons follow the size setting within that.
        let want = if self.fixed() { self.look.ap.fixed_bar_icon() } else { self.look.ap.dock_size };
        layout::fit(&self.kinds(), want, room - 60.0)
    }
    fn thickness(&self) -> f32 {
        if self.fixed() { self.base() + 16.0 } else { self.base() + 2.0 * PAD + 4.0 }
    }
    /// Room beyond the panel for magnified icons and the label.
    fn overflow(&self) -> f32 {
        self.base() * (self.look.ap.dock_zoom - 1.0) + LABEL
    }

    /// Size along (main, cross), logical: at rest, or the fixed window size.
    fn extent(&self, big: bool) -> (f32, f32) {
        let k = self.kinds();
        let len = if big {
            layout::max_length(&k, self.base(), self.look.ap.dock_zoom) + 120.0
        } else {
            layout::rest_length(&k, self.base())
        };
        if self.fixed() {
            // The whole bottom edge; above the bar, room for enlarged icons and labels.
            return (self.screen_width(), self.thickness() + if big { self.overflow() } else { 0.0 });
        }
        (len + 2.0 * M, self.thickness() + M + EDGE_GAP + if big { self.overflow() } else { M })
    }
    /// Physical (x, y, w, h) inside the window, `main` centred, starting at the screen edge.
    fn strip(&self, main: f32, cross: f32) -> [i32; 4] {
        let (w, h) = self.panel.size();
        let (w, h) = (w as i32, h as i32);
        let (main, cross) = ((main * self.scale).round() as i32, (cross * self.scale).round() as i32);
        match self.edge() {
            Edge::Bottom => [(w - main) / 2, h - cross, main, cross],
            Edge::Left => [0, (h - main) / 2, cross, main],
            Edge::Right => [w - cross, (h - main) / 2, cross, main],
        }
    }

    /// Places the window. Its size does not depend on the state: resizing the swap chain in the middle
    /// of an animation drops frames. What the state changes is the window region.
    fn place(&mut self) -> Result<()> {
        let (main, cross) = self.extent(true);
        let (main, cross) = ((main * self.scale).round() as i32, (cross * self.scale).round() as i32);
        let r = self.work();
        let (w, h) = if self.edge() == Edge::Bottom { (main, cross) } else { (cross, main) };
        let (x, y) = match self.edge() {
            Edge::Bottom => ((r.left + r.right - w) / 2, r.bottom - h),
            Edge::Left => (r.left, (r.top + r.bottom - h) / 2),
            Edge::Right => (r.right - w, (r.top + r.bottom - h) / 2),
        };
        if self.panel.size() != (w as u32, h as u32) {
            self.panel.resize(w as u32, h as u32)?;
        }
        // Nothing may show over a full-screen application.
        let (x, y) = if self.fullscreen { (PARKED, PARKED) } else { (x, y) };
        // SAFETY: own window.
        unsafe { SetWindowPos(self.hwnd, Some(self.z_after()), x, y, w, h, SWP_NOACTIVATE)? };
        // The glass never leaves this band, only icons and labels do.
        let band = self.strip(main as f32 / self.scale, self.extent(false).1);
        self.panel.set_band(Some(band));
        self.region = None;
        self.clip();
        self.panel.moved()
    }

    /// Where the dock goes in z-order: on top, except below the integrated menu bar, whose corners are drawn over
    /// the fixed bar's glass (the dock's input covers only its icons, so nothing is hidden from the pointer).
    fn z_after(&self) -> HWND {
        BELOW_CORNERS.set(self.fixed() && self.look.ap.bar_integrated());
        if self.fixed() && self.look.ap.bar_integrated() {
            // Below both corners: the left one is kept just below the right one by the menu bar.
            // SAFETY: plain queries.
            unsafe {
                FindWindowW(w!("VitrineMenuBarCorner"), None).or_else(|_| FindWindowW(w!("VitrineMenuBar"), None))
            }
            .unwrap_or(HWND_TOPMOST)
        } else {
            HWND_TOPMOST
        }
    }

    /// Input area: everything outside the visible dock belongs to the windows below.
    fn clip(&mut self) {
        let (main, cross) = self.extent(false);
        // The bar takes input only where its icons are: the corners belong to the menu bar's contents.
        let main = if self.fixed() { layout::rest_length(&self.kinds(), self.base()) } else { main };
        let r = if self.big {
            let (w, h) = self.panel.size();
            [0, 0, w as i32, h as i32]
        } else if self.slide.x >= 1.0 {
            self.strip(main, STRIP as f32 / self.scale)
        } else {
            self.strip(main, cross)
        };
        if self.region.replace(r) != Some(r) {
            let [x, y, w, h] = r;
            let mut o = RECT::default();
            // SAFETY: own windows.
            unsafe {
                let _ = GetWindowRect(self.hwnd, &mut o);
                let _ = SetWindowPos(self.sensor, Some(self.z_after()), o.left + x, o.top + y, w, h, SWP_NOACTIVATE);
            }
        }
    }
    /// How far the panel has slid out, logical.
    fn slid(&self) -> f32 {
        self.slide.x.max(0.0) * (self.thickness() + self.gap() + self.margin())
    }

    /// Logical main-axis offset of the resting panel start inside the window.
    fn origin(&self) -> f32 {
        let rl = layout::rest_length(&self.kinds(), self.base());
        (self.extent(true).0 - rl) / 2.0
    }
    /// Main-axis coordinate and distance from the screen edge of a client point.
    fn axes(&self, x: i32, y: i32) -> (f32, f32) {
        let (w, h) = self.panel.size();
        let (x, y) = (x as f32 / self.scale, y as f32 / self.scale);
        match self.edge() {
            Edge::Bottom => (x - self.origin(), h as f32 / self.scale - y),
            Edge::Left => (y - self.origin(), x),
            Edge::Right => (y - self.origin(), w as f32 / self.scale - x),
        }
    }
    fn cells(&self) -> (Vec<Cell>, f32, f32) {
        layout::layout(&self.kinds(), self.base(), self.look.ap.dock_zoom, self.cursor, self.zoom.x.clamp(0.0, 1.1))
    }
    /// Rectangle from main centre, distance from edge (near side), and size along both axes.
    fn to_rect(
        &self,
        at: f32,
        near: f32,
        len: f32,
        depth: f32,
    ) -> windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
        let (w, h) = self.panel.size();
        let (w, h) = (w as f32 / self.scale, h as f32 / self.scale);
        let m = self.origin() + at;
        match self.edge() {
            Edge::Bottom => rect(m - len / 2.0, h - near - depth, len, depth),
            Edge::Left => rect(near, m - len / 2.0, depth, len),
            Edge::Right => rect(w - near - depth, m - len / 2.0, depth, len),
        }
    }

    fn dirty(&self) {
        // SAFETY: own window. The sensor paces painting: a WS_EX_TRANSPARENT window never counts as painted.
        unsafe {
            let _ = InvalidateRect(Some(self.sensor), None, false);
        }
    }
    fn animating(&self) -> bool {
        !settled(&self.zoom) || !settled(&self.slide) || !self.launching.is_empty()
    }

    /// Nobody sees the glass of a hidden dock, so its background is not captured.
    fn doze(&mut self) {
        let out = self.slide.target >= 1.0 && self.slide.x >= 1.0;
        let sleep = self.locked || self.fullscreen || out;
        if sleep == self.asleep {
            return;
        }
        self.asleep = sleep;
        if sleep {
            self.panel.set_paused(true);
        } else {
            // A current background before the first visible pixel, but never a noticeable delay.
            self.panel.resume(std::time::Duration::from_millis(60));
        }
    }

    fn paint(&mut self) {
        let now = qpc();
        let raw = now - self.last;
        let dt = raw.clamp(0.0, 0.05) as f32;
        let animating = self.animating();
        self.last = now;
        self.launching.retain(|_, t| now - *t < 1.6);
        if !settled(&self.slide) {
            self.slide.step(dt);
            if settled(&self.slide) {
                self.slide.x = self.slide.target;
                self.doze();
            }
            self.clip();
        }
        if !settled(&self.zoom) {
            self.zoom.step(dt);
            if settled(&self.zoom) {
                self.zoom.x = self.zoom.target;
                // Fully relaxed: give the area above the dock back to other windows.
                if self.zoom.target == 0.0 && self.big && !self.inside {
                    self.big = false;
                    self.clip();
                }
            }
        }
        if self.draw(now).is_err() {
            self.bitmaps.clear();
            let (w, h) = self.panel.size();
            if self.panel.recreate(w, h).and_then(|()| self.draw(now)).is_err() {
                // SAFETY: ends our loop; the supervisor restarts us.
                unsafe { PostQuitMessage(2) };
            }
        }
        if animating && self.was_animating {
            self.frames.push(raw * 1000.0);
        }
        if animating != self.was_animating {
            self.panel.set_animating(animating);
        }
        self.was_animating = animating;
        if self.frames.len() > 20_000 {
            self.frames.drain(..10_000);
        }
    }

    fn draw(&mut self, now: f64) -> Result<()> {
        let (cells, start, len) = self.cells();
        let near = self.gap() - self.slid();
        let s = self.scale;
        if self.fixed() {
            // Glass along the whole edge, square like the taskbar.
            let (w, h) = self.panel.size();
            let t = self.thickness() * s;
            self.panel.set_rect([0.0, h as f32 - t, w as f32, t], 0.0);
        } else {
            let pr = self.to_rect(start + len / 2.0, near, len, self.thickness());
            let shape = [pr.left * s, pr.top * s, (pr.right - pr.left) * s, (pr.bottom - pr.top) * s];
            self.panel.set_rect(shape, self.look.ap.radius.min(self.thickness() / 2.0) * s);
        }
        // Request missing icons before drawing.
        for i in &self.items {
            if ui::own_icon(&i.target).is_none()
                && !self.bitmaps.contains_key(&i.target)
                && self.icons.request(&i.target)
            {
                self.bitmaps.insert(i.target.clone(), None);
            }
        }
        let pal = self.look.on_glass(self.panel.backdrop_dark());
        self.panel.set_palette(pal);
        let fg = pal.text;
        // Keeps dots readable on any background without changing their colour.
        let halo = if fg[0] > 0.5 { [0.0; 3] } else { [1.0; 3] };
        // (rect, bitmap, running, active, attention, name)
        let mut draws = vec![];
        let mut sep = vec![];
        // Between the icons and the panel's edge (PAD + 2 on the floating dock).
        let pad = (self.thickness() - self.base()) / 2.0;
        for (k, c) in cells.iter().enumerate() {
            let Some(i) = self.item_of(k) else {
                sep.push(self.to_rect(c.at, near + pad + 4.0, 1.0, self.base() - 12.0));
                continue;
            };
            let it = &self.items[i];
            let bounce = self
                .launching
                .get(&i)
                .map_or(0.0, |t| ((now - t) * 7.0).sin().abs() as f32 * 14.0 * (1.6 - (now - t) as f32).max(0.0));
            let r = self.to_rect(c.at, near + pad + bounce, c.size, c.size);
            let dot = self.to_rect(c.at, near + (pad / 2.0 - 2.0).max(1.5), 4.5, 4.5);
            draws.push((
                r,
                self.bitmaps.get(&it.target).cloned().flatten(),
                dot,
                it.windows.len(),
                it.windows.contains(&self.foreground),
                it.windows.iter().any(|w| self.attention.contains(w)),
                shown(it).to_string(),
                self.hover == Some(i),
                self.dragging == Some(i),
                ui::own_icon(&it.target),
            ));
        }
        let (look_accent, edge) = (self.look.accent, self.edge());
        let show_label =
            self.zoom.x > 0.4 && self.dragging.is_none() && !self.preview.as_ref().is_some_and(Preview::visible);
        let (thick, text) = (self.thickness(), &mut self.text);
        let (w, h) = self.panel.size();
        let (lw, lh) = (w as f32 / s, h as f32 / s);
        self.panel.render(|dc| {
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::scale(s, s)) };
            let mut c = Canvas { dc, text };
            for r in sep {
                c.rrect(r, 0.5, fg, 0.28)?;
            }
            for (k, (r, bmp, dot, wins, active, attention, name, hover, drag, own)) in draws.iter().enumerate() {
                if let Some((g, t, b)) = own {
                    c.tile(300 + k as u64, *r, g, *t, *b)?;
                } else {
                    match bmp {
                        Some(b) => {
                            let a = if *drag { 0.6 } else { 1.0 };
                            // SAFETY: inside BeginDraw/EndDraw.
                            unsafe {
                                dc.DrawBitmap(b, Some(r), a, D2D1_INTERPOLATION_MODE_MULTI_SAMPLE_LINEAR, None, None)
                            };
                        }
                        None => {
                            let side = r.right - r.left;
                            c.rrect(*r, side * 0.22, fg, 0.16)?;
                            let first: String = name.chars().take(1).collect();
                            c.label(
                                50 + k as u64,
                                Font::Search,
                                &first,
                                rect(r.left + side * 0.3, r.top, side, side),
                                fg,
                            )?;
                        }
                    }
                }
                if *wins > 0 {
                    let col = if *attention {
                        [1.0, 0.45, 0.1]
                    } else if *active {
                        look_accent
                    } else {
                        fg
                    };
                    let a = if *active || *attention { 1.0 } else { 0.75 };
                    // One dot per window, up to three, like a stack seen from the side.
                    let n = (*wins).min(3);
                    let along = matches!(edge, Edge::Bottom);
                    for k in 0..n {
                        let off = (k as f32 - (n - 1) as f32 / 2.0) * 7.0;
                        let (dx, dy) = if along { (off, 0.0) } else { (0.0, off) };
                        let d = rect(dot.left + dx, dot.top + dy, 4.5, 4.5);
                        c.rrect(rect(d.left - 1.0, d.top - 1.0, 6.5, 6.5), 3.25, halo, 0.45)?;
                        c.rrect(d, 2.25, col, a)?;
                    }
                }
                if *hover && show_label && !name.is_empty() {
                    let l = c.text.layout(900, Font::Body, name, 400.0, 26.0)?;
                    let mut m = Default::default();
                    // SAFETY: out param.
                    unsafe { l.GetMetrics(&mut m)? };
                    let tw = m.width + 20.0;
                    let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
                    let lr = match edge {
                        Edge::Bottom => rect(
                            (cx - tw / 2.0).clamp(2.0, (lw - tw - 2.0).max(2.0)),
                            (r.top - 34.0).max(0.0),
                            tw,
                            26.0,
                        ),
                        Edge::Left => rect((r.right + 10.0).min(lw - tw), cy - 13.0, tw, 26.0),
                        Edge::Right => rect((r.left - 10.0 - tw).max(0.0), cy - 13.0, tw, 26.0),
                    };
                    c.rrect(lr, 8.0, [0.1, 0.1, 0.11], 0.88)?;
                    c.label(900, Font::Body, name, rect(lr.left + 10.0, lr.top, 400.0, 26.0), [0.97; 3])?;
                }
            }
            let _ = (thick, lh);
            // SAFETY: as above.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::identity()) };
            Ok(())
        })
    }

    /// Rebuilds items from pins and live windows.
    fn refresh(&mut self) {
        let wins = self.tracker.windows();
        self.wins = wins.iter().map(|w| w.hwnd).collect();
        let mut new = track::items(&self.pins, &wins, self.look.ap.dock_running, &self.items);
        new.extend(track::tail(&self.folders, self.look.ap.dock_trash));
        let live: HashSet<isize> = wins.iter().map(|w| w.hwnd).collect();
        self.attention.retain(|w| live.contains(w));
        let shape = |v: &[Item]| v.iter().map(|i| (i.target.clone(), i.pinned, i.tail)).collect::<Vec<_>>();
        let changed = shape(&new) != shape(&self.items);
        for (k, i) in new.iter().enumerate() {
            // A window arrived: stop the launch bounce.
            if !i.windows.is_empty() {
                self.launching.remove(&k);
            }
        }
        self.items = new;
        if changed {
            self.hover = None;
            self.launching.clear();
            self.reserve();
            let _ = self.place();
        }
        self.update_visibility();
        self.dirty();
    }

    /// Fullscreen and hide rules, evaluated on window events only.
    fn update_visibility(&mut self) {
        // SAFETY: read-only queries.
        let (fg, r, mon, shell, zoomed) = unsafe {
            let f = GetForegroundWindow();
            let mut r = RECT::default();
            let _ = GetWindowRect(f, &mut r);
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY), &mut mi);
            let mut b = [0u16; 64];
            let n = GetClassNameW(f, &mut b);
            let c = platform_windows::from_wide(&b[..n.max(0) as usize]);
            (
                f,
                r,
                mi.rcMonitor,
                matches!(c.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "VitrineDock" | "VitrineMenuBar" | ""),
                // A maximised window covers the screen too when the taskbar hides itself.
                IsZoomed(f).as_bool() && GetWindowLongW(f, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0,
            )
        };
        let full = !shell
            && !fg.0.is_null()
            && r.left <= mon.left
            && r.top <= mon.top
            && r.right >= mon.right
            && r.bottom >= mon.bottom
            && !zoomed;
        if full != self.fullscreen {
            self.fullscreen = full;
            let sensor = self.sensor;
            // SAFETY: own window.
            unsafe {
                let _ = ShowWindow(sensor, if full { SW_HIDE } else { SW_SHOWNOACTIVATE });
            }
            if full {
                self.panel.park();
            } else {
                let _ = self.place();
                self.asleep = false;
                self.panel.resume(std::time::Duration::from_millis(150));
                let _ = self.draw(qpc());
                self.panel.reveal();
            }
            self.doze();
        }
        let overlapped = || {
            let w = self.work();
            let (main, cross) = self.extent(false);
            let (main, cross) = ((main * self.scale) as i32, (cross * self.scale) as i32);
            let d = match self.edge() {
                Edge::Bottom => RECT {
                    left: (w.left + w.right - main) / 2,
                    right: (w.left + w.right + main) / 2,
                    top: w.bottom - cross,
                    bottom: w.bottom,
                },
                Edge::Left => RECT {
                    left: w.left,
                    right: w.left + cross,
                    top: (w.top + w.bottom - main) / 2,
                    bottom: (w.top + w.bottom + main) / 2,
                },
                Edge::Right => RECT {
                    left: w.right - cross,
                    right: w.right,
                    top: (w.top + w.bottom - main) / 2,
                    bottom: (w.top + w.bottom + main) / 2,
                },
            };
            self.wins.iter().any(|w| {
                let (h, mut r) = (HWND(*w as _), RECT::default());
                // SAFETY: read-only queries; a dead window only fails.
                unsafe {
                    IsWindowVisible(h).as_bool()
                        && !IsIconic(h).as_bool()
                        && GetWindowRect(h, &mut r).is_ok()
                        && glass_engine::capture::intersects(&r, &d)
                }
            })
        };
        let hide = !self.inside
            && match self.hiding() {
                Hide::Never => false,
                Hide::Always => true,
                Hide::Smart => overlapped(),
            };
        let t = if hide { 1.0 } else { 0.0 };
        if self.slide.target != t {
            self.slide.target = t;
            self.doze();
            self.last = qpc();
            self.dirty();
        }
    }

    /// Follows move/resize of the foreground window only: smart hide, and entering fullscreen without a focus change.
    fn follow(&mut self, h: HWND) {
        if let Some(k) = self.fg_hook.take() {
            // SAFETY: our hook.
            unsafe {
                let _ = UnhookWinEvent(k);
            }
        }
        // SAFETY: out-of-context hook limited to one thread.
        unsafe {
            let mut pid = 0;
            let tid = GetWindowThreadProcessId(h, Some(&mut pid));
            let k = SetWinEventHook(
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_OBJECT_LOCATIONCHANGE,
                None,
                Some(on_event),
                pid,
                tid,
                WINEVENT_OUTOFCONTEXT,
            );
            self.fg_hook = (!k.is_invalid()).then_some(k);
        }
    }

    fn enter(&mut self) {
        if self.inside {
            return;
        }
        self.inside = true;
        // SAFETY: own window.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_LEAVE);
        }
        self.slide.target = 0.0;
        self.doze();
        self.last = qpc();
        self.check_trash();
        if !self.big {
            self.big = true;
            self.clip();
        }
        self.zoom.target = 1.0;
        self.dirty();
    }
    /// A menu or a stack of this dock is open: the dock stays as it is until it closes.
    fn held(&self) -> bool {
        self.menu_open || stack::is_open()
    }
    /// After a menu or a stack closed: leave if the pointer is no longer on the dock.
    fn recheck(&self) {
        // SAFETY: own window.
        unsafe {
            let _ = SetTimer(Some(self.hwnd), T_LEAVE, 150, None);
        }
    }

    fn leave(&mut self) {
        if self.held() {
            return;
        }
        self.inside = false;
        self.hover = None;
        self.press = None;
        self.file_drag = false;
        if self.dragging.take().is_some() {
            self.save_pins();
        }
        self.zoom.target = 0.0;
        self.last = qpc();
        if let Some(p) = &self.preview {
            p.hide();
        }
        self.update_visibility();
        self.dirty();
    }

    fn mouse(&mut self, x: i32, y: i32) {
        let (m, d) = self.axes(x, y);
        let (cells, start, len) = self.cells();
        let on = m >= start - 2.0 && m <= start + len + 2.0;
        let over_icon = layout::hit(&cells, m).is_some_and(|k| d <= self.inset() + cells[k].size);
        // The area above the panel belongs to the dock only where an enlarged icon really is.
        if !on || (d > self.gap() + self.thickness() && !over_icon) {
            if self.inside && self.press.is_none() && !self.held() {
                if self.preview.as_ref().is_some_and(Preview::visible) {
                    // Probably on the way to the preview.
                    // SAFETY: own window.
                    unsafe {
                        let _ = SetTimer(Some(self.hwnd), T_LEAVE, 250, None);
                    }
                } else {
                    self.leave();
                }
            }
            return;
        }
        self.enter();
        self.track();
        // The cursor is measured in resting coordinates, so scale through the current panel.
        let rl = layout::rest_length(&self.kinds(), self.base());
        let (_, start, len) = self.cells();
        self.cursor = ((m - start) / len.max(1.0) * rl).clamp(0.0, rl);
        let hit = layout::hit(&self.cells().0, m).and_then(|k| self.item_of(k));
        if let Some((px, py, i)) = self.press
            && self.dragging.is_none()
            && ((px - x).abs() > 6 || (py - y).abs() > 6)
            && self.stored(i).is_some()
        {
            self.dragging = Some(i);
        }
        if let (Some(from), Some(to)) = (self.dragging, hit)
            && from != to
            && let (Some((zone, a)), Some((z2, b))) = (self.stored(from), self.stored(to))
            && zone == z2
        {
            let i = self.items.remove(from);
            self.items.insert(to, i);
            let list = if zone { &mut self.folders } else { &mut self.pins };
            let p = list.remove(a);
            list.insert(b, p);
            self.dragging = Some(to);
        }
        if hit != self.hover {
            self.hover = hit;
            if let Some(p) = &self.preview {
                p.hide();
            }
            // SAFETY: own window.
            unsafe {
                let quick = self.previewed.is_some_and(|t| qpc() - t < 1.5);
                let _ = SetTimer(Some(self.hwnd), T_HOVER, if quick { 60 } else { 280 }, None);
                // A dragged file resting here springs the app open, as on the taskbar.
                if self.file_drag && hit.is_some() {
                    let _ = SetTimer(Some(self.hwnd), T_SPRING, SPRING_MS, None);
                } else {
                    let _ = KillTimer(Some(self.hwnd), T_SPRING);
                }
            }
        }
        self.dirty();
    }
    /// Asks for WM_MOUSELEAVE; one-shot, so every move inside re-arms it.
    fn track(&self) {
        let mut t = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: self.sensor,
            ..Default::default()
        };
        // SAFETY: own window.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_LEAVE);
            let _ = TrackMouseEvent(&mut t);
        }
    }

    /// Whether the pointer is on the way from item `i` to its open preview.
    fn on_way(&self, i: usize, p: POINT) -> bool {
        let Some(r) = self.preview.as_ref().filter(|v| v.visible()).map(Preview::rect) else { return false };
        let a = self.anchor(i, 0.0);
        let pad = (40.0 * self.scale) as i32;
        let (l, t) = (r.left.min(a.x) - pad, r.top.min(a.y) - pad);
        let (rr, b) = (r.right.max(a.x) + pad, r.bottom.max(a.y) + pad);
        (l..rr).contains(&p.x) && (t..b).contains(&p.y)
    }

    fn anchor(&self, i: usize, above: f32) -> POINT {
        let c = self.cells().0[self.cell_of(i)];
        let r = self.to_rect(c.at, self.inset() + c.size + above, 0.0, 0.0);
        let mut p = POINT { x: (r.left * self.scale) as i32, y: (r.top * self.scale) as i32 };
        // SAFETY: own window.
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut p);
        }
        p
    }

    fn click(&mut self, i: usize, new_instance: bool) {
        let Some(it) = self.items.get(i).cloned() else { return };
        for w in &it.windows {
            self.attention.remove(w);
        }
        if it.tail && it.target != track::TRASH && std::path::Path::new(&it.target).is_dir() {
            let a = self.anchor(i, 14.0);
            let (edge, look, scale) = (self.edge(), self.look.clone(), self.scale);
            return stack::toggle(it.target.into(), it.name, a, edge, &look, scale);
        }
        if it.tail {
            return shell::run(Action::Open, it.target);
        }
        // Launchpad stays resident: a message opens it at once, no bounce.
        if it.target.to_lowercase().ends_with("\\launchpad.exe") {
            return ui::appearance::launchpad();
        }
        if it.windows.is_empty() || new_instance {
            if self.look.ap.dock_bounce {
                self.launching.insert(i, qpc());
            }
            self.last = qpc();
            shell::run(Action::Open, it.target);
            self.dirty();
            return;
        }
        // What is in front right now, not what the last event said: events arrive late, and a dialog of the
        // app counts as the app.
        // SAFETY: plain queries.
        let front = unsafe { root(GetForegroundWindow()) }.0 as isize;
        // SAFETY: foreign windows, documented calls.
        unsafe {
            let next = if it.windows.contains(&front) {
                if it.windows.len() == 1 {
                    // A second click puts it away, the next one brings it back.
                    let _ = ShowWindowAsync(HWND(front as _), SW_MINIMIZE);
                    return;
                }
                // Cycle: the least recently used window of the group comes next.
                it.windows[it.windows.len() - 1]
            } else {
                it.windows[0]
            };
            if activate(HWND(next as _)) {
                self.foreground = next;
            }
        }
    }

    fn remove(&mut self, i: usize) {
        if let Some((folder, k)) = self.stored(i) {
            let list = if folder { &mut self.folders } else { &mut self.pins };
            list.remove(k);
            self.save_pins();
            self.refresh();
        }
    }

    /// Pins a dropped application, shortcut or folder.
    fn pin_path(&mut self, p: &std::path::Path) {
        let name = if p.is_dir() { p.file_name() } else { p.file_stem() };
        let name = name.map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string());
        let target = p.to_string_lossy().into_owned();
        let list = if p.is_dir() { &mut self.folders } else { &mut self.pins };
        if list.iter().any(|x| x.target.eq_ignore_ascii_case(&target)) {
            return;
        }
        let link = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
        let id = if link { track::resolve(p) } else { None }
            .unwrap_or(track::AppId { aumid: String::new(), exe: target.to_lowercase() });
        list.push(Pin { name, target, id });
        self.save_pins();
        self.refresh();
    }

    /// Pins an entry of the applications folder.
    fn pin_app(&mut self, name: &str, target: &str) {
        let Some(id) = target.strip_prefix("shell:AppsFolder\\") else { return };
        let id = track::app_id(id, target);
        if self.pins.iter().any(|p| p.target.eq_ignore_ascii_case(target) || p.id.same(&id)) {
            return;
        }
        self.pins.push(Pin { name: name.into(), target: target.into(), id });
        self.save_pins();
        self.refresh();
    }

    /// A dragged file left the dock: towards its preview, the dock stays a moment; anywhere else, it rests.
    fn drag_left(&mut self) {
        if self.preview.as_ref().is_some_and(Preview::visible) {
            // SAFETY: own window.
            unsafe {
                let _ = SetTimer(Some(self.hwnd), T_LEAVE, 250, None);
            }
        } else {
            self.leave();
        }
    }

    /// Shows the item under a dragged file as the target and says what a drop would do.
    fn drag_over(&mut self, x: i32, y: i32, files: &[std::path::PathBuf]) -> drop::Plan {
        if !self.file_drag {
            self.file_drag = true;
        }
        let mut p = POINT { x, y };
        // SAFETY: own window.
        unsafe {
            let _ = ScreenToClient(self.hwnd, &mut p);
        }
        self.mouse(p.x, p.y);
        let over = self.hover.and_then(|i| self.items.get(i)).map(|i| drop::Over {
            target: &i.target,
            trash: i.target == track::TRASH,
            exe: &i.id.exe,
            aumid: &i.id.aumid,
        });
        drop::plan(files, over)
    }

    /// Looks at the Recycle Bin off the UI thread; the answer arrives as WM_TRASH.
    fn check_trash(&self) {
        if !self.look.ap.dock_trash {
            return;
        }
        let h = self.hwnd.0 as isize;
        let _ = std::thread::Builder::new().name("trash".into()).spawn(move || {
            let mut q = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
            // SAFETY: sized struct; posting to a dead window only fails.
            unsafe {
                if SHQueryRecycleBinW(PCWSTR::null(), &mut q).is_ok() {
                    let _ = PostMessageW(Some(HWND(h as _)), WM_TRASH, WPARAM(0), LPARAM(q.i64NumItems as isize));
                }
            }
        });
    }

    fn save_pins(&self) {
        let c = Config { pins: Some(self.pins.clone()), folders: Some(self.folders.clone()) };
        if let Ok(b) = serde_json::to_vec_pretty(&c) {
            let d = ui::appearance::data_dir();
            let tmp = d.join("dock.tmp");
            if std::fs::write(&tmp, b).is_ok() {
                let _ = std::fs::rename(tmp, d.join("dock.json"));
            }
        }
    }

    fn restyle(&mut self) {
        self.look = Look::current();
        // A held frame first lets go, so that a new background starts live.
        self.panel.expose(false);
        self.animated = animated_wallpaper();
        self.panel.restyle(glass(&self.look, self.animated), self.look.palette);
        self.panel.set_shape(self.look.ap.radius, if self.fixed() { 0.0 } else { 8.0 });
        let h = HWND(self.foreground as _);
        self.follow(h);
        self.sync_taskbar();
        let _ = self.place();
        self.corners.apply(self.hwnd, &self.look.ap);
        self.refresh();
    }
}

/// The dock's glass. The fixed bar keeps its screen space, so only the wallpaper is ever behind it: its glass is made
/// from the wallpaper itself. It looks the same as live glass, costs less, and needs no exclusion from capture, so it
/// shows in screenshots, recordings, screen sharing and Remote Desktop.
///
/// An animated wallpaper is not the picture Windows knows: there the bar takes one frame of the screen behind it
/// (live glass) and holds it, which makes it visible to captures again (see `Dock::hold_frame`).
fn glass(look: &Look, animated: bool) -> theme::GlassParams {
    let p = look.params(Role::Icons);
    if look.ap.dock_fixed() && p.backend != theme::Backend::Flat && !animated {
        theme::GlassParams { backend: theme::Backend::Wallpaper, ..p }
    } else {
        p
    }
}

/// An animated wallpaper (Wallpaper Engine, Lively and the like) draws in a window of its own behind the desktop
/// icons: a child of the WorkerW that holds no icons, or of Progman beside its icon view. On a plain desktop those
/// have no other visible children. `VITRINE_TEST_ANIMATED_WALLPAPER` pretends there is one, for tests.
fn animated_wallpaper() -> bool {
    if std::env::var_os("VITRINE_TEST_ANIMATED_WALLPAPER").is_some() {
        return true;
    }
    // SAFETY: plain window queries.
    unsafe {
        let drawn_in = |parent: HWND| {
            let mut c = GetWindow(parent, GW_CHILD).ok();
            while let Some(h) = c {
                let mut b = [0u16; 32];
                let n = GetClassNameW(h, &mut b);
                if IsWindowVisible(h).as_bool()
                    && platform_windows::from_wide(&b[..n.max(0) as usize]) != "SHELLDLL_DefView"
                {
                    return true;
                }
                c = GetWindow(h, GW_HWNDNEXT).ok();
            }
            false
        };
        let mut w = FindWindowExW(None, None, w!("WorkerW"), None).ok();
        while let Some(h) = w {
            if FindWindowExW(Some(h), None, w!("SHELLDLL_DefView"), None).is_err() && drawn_in(h) {
                return true;
            }
            w = FindWindowExW(None, Some(h), w!("WorkerW"), None).ok();
        }
        FindWindowW(w!("Progman"), None).is_ok_and(drawn_in)
    }
}

/// Broadcast by Explorer when its taskbar is created.
fn restarted() -> u32 {
    static M: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    // SAFETY: literal name.
    *M.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) })
}

fn settled(s: &Spring) -> bool {
    (s.x - s.target).abs() < 0.002 && s.v.abs() < 0.02
}

/// The top-level window a dialog or popup belongs to.
fn root(h: HWND) -> HWND {
    // SAFETY: plain query; a null or dead window gives null.
    unsafe { GetAncestor(h, GA_ROOTOWNER) }
}

/// Brings a window of another process to the front; returns whether it got there.
///
/// The focus comes first and the restore second: a minimised window that restores itself while it is not in front
/// comes back behind the others. When Windows refuses the focus, the switch Alt+Tab makes takes over.
pub(crate) unsafe fn activate(h: HWND) -> bool {
    // SAFETY: foreign window; the only synchronous call has a short timeout and gives up on a hung program.
    unsafe {
        let popup = GetLastActivePopup(h);
        let target = if IsWindowVisible(popup).as_bool() { popup } else { h };
        let _ = SetForegroundWindow(target);
        if IsIconic(h).as_bool() {
            let mut r = 0usize;
            let restore = WPARAM(SC_RESTORE as usize);
            let _ = SendMessageTimeoutW(h, WM_SYSCOMMAND, restore, LPARAM(0), SMTO_ABORTIFHUNG, 300, Some(&mut r));
            if IsIconic(h).as_bool() {
                let _ = ShowWindowAsync(h, SW_RESTORE);
            }
        }
        if root(GetForegroundWindow()) != root(target) {
            SwitchToThisWindow(target, true);
        }
        let ok = root(GetForegroundWindow()) == root(target);
        if !ok {
            platform_windows::log::write("dock: Windows did not let a window come to the front");
        }
        ok
    }
}

/// Modal context menu; no borrow may be held.
fn menu(h: HWND, i: Option<usize>) {
    const NEW: usize = 1;
    const PIN: usize = 2;
    const CLOSE: usize = 3;
    const SETTINGS: usize = 4;
    const QUIT: usize = 5;
    const START: usize = 6;
    const EMPTY: usize = 8;
    const REVEAL: usize = 9;
    const TASKBAR: usize = 7;
    const LOCK: usize = 10;
    const FIXED: usize = 11;
    const FIRST: usize = 100;
    let Some(it) = with(|d| i.and_then(|i| d.items.get(i).cloned())) else { return };
    let replaced = with(|d| d.replaced).unwrap_or(false);
    let locked = with(|d| d.look.ap.dock_locked()).unwrap_or(false);
    let fixed = with(|d| d.fixed()).unwrap_or(false);
    with(|d| d.menu_open = true);
    // Released on every way out, the early ones included.
    struct Held;
    impl Drop for Held {
        fn drop(&mut self) {
            with(|d| {
                d.menu_open = false;
                d.recheck();
            });
        }
    }
    let held = Held;
    // SAFETY: menu destroyed; owner window is ours.
    let id = unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let add = |id: usize, s: &str| {
            let w = wide(&s.replace('&', "&&"));
            let _ = AppendMenuW(m, MF_STRING, id, PCWSTR(w.as_ptr()));
        };
        let line = || {
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        };
        if let Some(it) = &it {
            for (k, w) in it.windows.iter().take(12).enumerate() {
                add(FIRST + k, &track::title(HWND(*w as _)));
            }
            if !it.windows.is_empty() {
                line();
            }
            if it.target == track::TRASH {
                add(EMPTY, t("Empty Recycle Bin…"));
            } else if it.tail {
                add(REVEAL, t("Show in folder"));
            }
            add(NEW, if it.windows.is_empty() { t("Open") } else { t("New window") });
            let keep = !(it.target == track::TRASH);
            if keep {
                add(PIN, if it.pinned || it.tail { t("Remove from Dock") } else { t("Keep in Dock") });
            }
            if !it.windows.is_empty() {
                add(CLOSE, if it.windows.len() == 1 { t("Close window") } else { t("Close all windows") });
            }
            line();
        }
        if replaced {
            add(START, t("Start menu"));
        }
        if !ui::appearance::safe_mode() {
            add(TASKBAR, if replaced { t("Show Windows taskbar") } else { t("Hide Windows taskbar") });
        }
        let check = |id: usize, s: &str, on: bool| {
            let w = wide(s);
            let f = if on { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(m, f, id, PCWSTR(w.as_ptr()));
        };
        // A bar along the whole bottom edge, like the Windows taskbar.
        check(FIXED, t("Fixed bar"), fixed);
        // Locked: the dock stays in sight, it never hides. The fixed bar always is.
        if !fixed {
            check(LOCK, t("Lock Dock"), locked);
        }
        add(SETTINGS, t("Appearance settings…"));
        add(QUIT, t("Quit Dock"));
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let _ = SetForegroundWindow(h);
        let r = ui::menu::track(h, m, p.x, p.y);
        let _ = DestroyMenu(m);
        r.0 as usize
    };
    drop(held);
    match (id, it, i) {
        (SETTINGS, ..) => ui::appearance::launch("settings.exe", &[]),
        (FIXED, ..) => {
            let _ = ui::appearance::update(|a| {
                a.dock_style = if fixed { theme::DockStyle::Floating } else { theme::DockStyle::Fixed }
            });
        }
        (LOCK, ..) => {
            let _ = ui::appearance::update(|a| a.lock_dock(!locked));
        }
        (TASKBAR, ..) => {
            let _ = ui::appearance::update(|a| a.replace_taskbar = !replaced);
        }
        (START, ..) => {
            let key = |f| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_LWIN, dwFlags: f, ..Default::default() } },
            };
            // SAFETY: well-formed INPUT array.
            unsafe {
                SendInput(&[key(Default::default()), key(KEYEVENTF_KEYUP)], size_of::<INPUT>() as i32);
            }
        }
        // SAFETY: ends our loop.
        (QUIT, ..) => unsafe { PostQuitMessage(0) },
        (EMPTY, ..) => {
            // SAFETY: the shell asks for confirmation itself.
            unsafe {
                let _ = SHEmptyRecycleBinW(Some(h), PCWSTR::null(), 0);
            }
            with(|d| d.check_trash());
        }
        (REVEAL, Some(it), _) => shell::run(Action::Reveal, it.target),
        (NEW, Some(it), _) if it.tail => shell::run(Action::Open, it.target),
        (NEW, Some(_), Some(i)) => {
            with(|d| d.click(i, true));
        }
        (PIN, Some(it), Some(i)) => {
            with(|d| {
                if it.pinned || it.tail {
                    return d.remove(i);
                } else {
                    d.pins.push(Pin { name: it.name, target: it.target, id: it.id });
                }
                d.save_pins();
                d.refresh();
            });
        }
        (CLOSE, Some(it), _) => {
            for w in it.windows {
                // SAFETY: polite close request, the app may still ask to save.
                unsafe {
                    let _ = PostMessageW(Some(HWND(w as _)), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
        (n, Some(it), _) if n >= FIRST => {
            if let Some(w) = it.windows.get(n - FIRST) {
                // SAFETY: see activate.
                unsafe { activate(HWND(*w as _)) };
            }
        }
        _ => {}
    }
    with(|d| {
        if d.inside {
            d.leave()
        }
    });
}

fn xy(l: LPARAM) -> (i32, i32) {
    ((l.0 & 0xFFFF) as i16 as i32, (l.0 >> 16 & 0xFFFF) as i16 as i32)
}

/// The fixed dock under the integrated menu bar's corners: whatever would raise one of its windows (a click, an
/// app coming forward, an animation), it goes just below the left corner instead.
fn stay_below_corners(l: LPARAM) {
    // SAFETY: WM_WINDOWPOSCHANGING's lParam is a WINDOWPOS the system lets us change.
    let p = unsafe { &mut *(l.0 as *mut WINDOWPOS) };
    if p.flags.contains(SWP_NOZORDER) {
        return;
    }
    // Not from the dock's state: a click raises the dock while that state is busy with the click.
    if !BELOW_CORNERS.get() {
        return;
    }
    // SAFETY: plain queries.
    let after =
        unsafe { FindWindowW(w!("VitrineMenuBarCorner"), None).or_else(|_| FindWindowW(w!("VitrineMenuBar"), None)) };
    if let Ok(a) = after
        && a != p.hwnd
    {
        p.hwndInsertAfter = a;
    }
}

thread_local!(static BELOW_CORNERS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_WINDOWPOSCHANGING {
        stay_below_corners(l);
    }
    match m {
        WM_PAINT => {
            with(Dock::paint);
            let moving = with(|d| d.animating()).unwrap_or(false);
            let main = HWND(HWND_.with_borrow(|h| *h) as _);
            pacing::run(main, moving);
        }
        WM_FRAME => {
            pacing::arrived();
            with(|d| {
                if d.animating() {
                    d.dirty();
                }
            });
        }
        WM_BG => {
            with(|d| {
                if d.panel.on_background(w.0).unwrap_or(true) && !d.animating() {
                    d.dirty()
                }
                d.hold_frame();
            });
        }
        WM_ICON => {
            with(|d| {
                while let Ok(i) = d.icon_rx.try_recv() {
                    if let Ok(b) = ui::bitmap(d.panel.d2d(), &i.px, i.size, i.size) {
                        d.bitmaps.insert(i.target, Some(b));
                    }
                }
                d.dirty();
            });
        }
        WM_EVENT => {
            let (e, src) = (w.0 as u32, HWND(l.0 as _));
            with(|d| {
                if e == EVENT_OBJECT_LOCATIONCHANGE {
                    // Throttled, not debounced: a long drag must not starve the check.
                    if !std::mem::replace(&mut d.checking, true) {
                        // SAFETY: own window.
                        unsafe {
                            let _ = SetTimer(Some(h), T_VISIBLE, 100, None);
                        }
                    }
                    return;
                }
                if e == EVENT_OBJECT_SHOW && d.replaced && d.peeking.is_none() && taskbar::tray() == Some(src) {
                    taskbar::conceal(src);
                    return;
                }
                if e == EVENT_SYSTEM_FOREGROUND {
                    d.foreground = l.0;
                    d.attention.remove(&l.0);
                    d.tracker.activated(src);
                    d.follow(src);
                }
                // SAFETY: own window; restarting the timer debounces event bursts.
                unsafe {
                    let _ = SetTimer(Some(h), T_REFRESH, 60, None);
                }
            });
        }
        WM_TIMER if w.0 == T_TRAY => {
            with(|d| {
                let Some(t0) = d.peeking else { return };
                if taskbar::in_use() {
                    d.tray_seen = std::time::Instant::now();
                }
                // A short look is allowed to start; then it stays while it is used.
                if t0.elapsed().as_millis() > 1500 && d.tray_seen.elapsed().as_millis() > 1200 {
                    d.peeking = None;
                    taskbar::peek(false);
                    // SAFETY: own timer.
                    unsafe {
                        let _ = KillTimer(Some(h), T_TRAY);
                    }
                }
            });
        }
        WM_TIMER => {
            // SAFETY: one-shot timers of this window.
            unsafe {
                let _ = KillTimer(Some(h), w.0);
            }
            let mut changed = false;
            with(|d| match w.0 {
                T_REFRESH => {
                    let n = d.items.len();
                    d.refresh();
                    changed = n != d.items.len();
                }
                T_SNIP => {
                    if ui::snip::active() && d.exposed.is_some_and(|t| qpc() - t < 120.0) {
                        // SAFETY: own window; the overlay is still open.
                        unsafe {
                            let _ = SetTimer(Some(h), T_SNIP, 400, None);
                        }
                    } else if d.exposed.take().is_some() {
                        d.panel.expose(false);
                    }
                }
                T_VISIBLE => {
                    d.checking = false;
                    d.update_visibility();
                }
                T_WALL => {
                    if d.fixed() && animated_wallpaper() != d.animated {
                        d.restyle();
                    }
                }
                T_SPRING => {
                    if d.file_drag
                        && let Some(it) = d.hover.and_then(|i| d.items.get(i))
                        && it.windows.len() == 1
                    {
                        // One window: it comes forward, and the file can be dropped exactly where it belongs in it.
                        // Several: the preview is open, and resting on one of them brings that one.
                        // SAFETY: see activate.
                        unsafe { activate(HWND(it.windows[0] as _)) };
                        if let Some(p) = &d.preview {
                            p.hide();
                        }
                    }
                }
                T_HOVER => {
                    if let (Some(i), true, None, None) = (d.hover, d.inside, d.dragging, d.press)
                        && let Some(it) = d.items.get(i)
                        && !it.windows.is_empty()
                    {
                        let (p, wins, e) = (d.anchor(i, 10.0), it.windows.clone(), d.edge());
                        if d.preview.is_none() {
                            d.preview = Preview::new(h).ok();
                        }
                        if let Some(v) = &d.preview {
                            v.show(h, &wins, p, e, &d.look, d.scale);
                            d.previewed = Some(qpc());
                        }
                        d.dirty();
                    }
                }
                T_LEAVE => {
                    let mut p = POINT::default();
                    // SAFETY: pointer query.
                    let over = unsafe {
                        let _ = GetCursorPos(&mut p);
                        WindowFromPoint(p)
                    };
                    let kept = over == d.sensor
                        || d.preview.as_ref().is_some_and(|v| v.visible() && v.owns(over))
                        || stack::is_open();
                    // Between the icon and its preview, on any path: look again shortly instead of leaving.
                    let near = d.hover.is_some_and(|i| d.on_way(i, p));
                    if near && !kept && d.inside {
                        // SAFETY: own window.
                        unsafe {
                            let _ = SetTimer(Some(h), T_LEAVE, 60, None);
                        }
                    } else if !kept && d.inside && d.press.is_none() {
                        d.leave();
                    }
                }
                _ => {}
            });
            // Outside the borrow: UI Automation may call straight back.
            if changed && let Some(a) = with(|d| d.access.clone()) {
                a.changed();
            }
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(l);
            with(|d| d.mouse(x, y));
        }
        // WM_MOUSELEAVE: grace period so the pointer can reach the preview.
        0x02A3 => {
            with(|d| {
                // SAFETY: own window; tracking is one-shot and re-armed on the next enter.
                unsafe {
                    let _ = SetTimer(
                        Some(h),
                        T_LEAVE,
                        if d.preview.as_ref().is_some_and(Preview::visible) { 250 } else { 15 },
                        None,
                    );
                }
            });
        }
        WM_PREVIEW_LEFT => unsafe {
            // SAFETY: own window.
            let _ = SetTimer(Some(h), T_LEAVE, 120, None);
        },
        WM_PREVIEW_CLICK => {
            // SAFETY: see activate.
            unsafe { activate(HWND(w.0 as _)) };
            with(Dock::leave);
        }
        WM_LBUTTONDOWN => {
            let (x, y) = xy(l);
            with(|d| {
                d.mouse(x, y);
                d.press = d.hover.map(|i| (x, y, i));
                // SAFETY: own window.
                unsafe { SetCapture(d.sensor) };
            });
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(l);
            with(|d| {
                if let Some(i) = d.dragging.take() {
                    d.save_pins();
                    // Dropped well away from the dock: unpin.
                    if d.axes(x, y).1 > d.thickness() + 2.0 * d.base() {
                        d.remove(i);
                    }
                } else if let Some((.., i)) = d.press
                    && d.hover == Some(i)
                {
                    // SAFETY: key state query.
                    let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                    d.click(i, shift);
                }
                d.press = None;
                if let Some(p) = &d.preview {
                    p.hide();
                }
                // Released outside: capture kept the dock enlarged until now.
                d.mouse(x, y);
                d.dirty();
            });
            // SAFETY: own window.
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        // Capture lost without a button-up (another window took it).
        WM_CAPTURECHANGED => {
            with(|d| {
                if d.press.is_some() {
                    d.leave()
                }
            });
        }
        WM_MOUSEWHEEL => {
            let up = (w.0 >> 16) as i16 > 0;
            with(|d| {
                let Some(it) = d.hover.and_then(|i| d.items.get(i)) else { return };
                if it.windows.is_empty() {
                    return;
                }
                // Stable order, so the wheel walks instead of toggling between the two newest.
                let mut v = it.windows.clone();
                v.sort_unstable();
                let k = v.iter().position(|w| *w == d.foreground);
                let n = v.len();
                let to = k.map_or(0, |k| if up { (k + n - 1) % n } else { (k + 1) % n });
                // SAFETY: foreign window, documented calls.
                unsafe { activate(HWND(v[to] as _)) };
            });
        }
        WM_SNIP => {
            with(|d| {
                if d.exposed.replace(qpc()).is_none() && !d.fullscreen {
                    d.panel.expose(true);
                }
                // SAFETY: own window.
                unsafe {
                    let _ = SetTimer(Some(h), T_SNIP, 1500, None);
                }
            });
        }
        WM_TRASH => {
            with(|d| {
                let n = l.0 as i64;
                let changed = (d.trash > 0) != (n > 0);
                // The icon was loaded by the shell in its current state; drop it only on a change.
                if std::mem::replace(&mut d.trash, n) >= 0 && changed {
                    d.bitmaps.remove(track::TRASH);
                    d.dirty();
                }
            });
        }
        WM_MBUTTONUP => {
            with(|d| {
                if let Some(i) = d.hover {
                    d.click(i, true)
                }
            });
        }
        WM_RBUTTONUP => {
            let (x, y) = xy(l);
            let i = with(|d| {
                d.mouse(x, y);
                if let Some(p) = &d.preview {
                    p.hide();
                }
                d.hover
            });
            menu(h, i.flatten());
        }
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LOCATE => {
            let p = with(|d| (w.0 < d.items.len()).then(|| d.anchor(w.0, -20.0))).flatten();
            return LRESULT(p.map_or(0, |p| (p.x as isize & 0xFFFF) | (p.y as isize & 0xFFFF) << 16));
        }
        // Harness: first window of an item, so it never clicks foreign applications.
        _ if m == WM_LOCATE + 1 => {
            let k = with(|d| d.items.get(w.0).and_then(|i| i.windows.first().copied())).flatten();
            return LRESULT(k.unwrap_or(0));
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            with(|d| {
                d.corners.reset();
                d.scale = ui::dpi(h) as f32 / 96.0;
                d.panel.reset_background();
                d.restyle();
            });
        }
        WM_POWERBROADCAST => {
            with(|d| {
                if w.0 as u32 == PBT_APMPOWERSTATUSCHANGE && Look::current().economical != d.look.economical {
                    d.restyle();
                }
            });
            return LRESULT(1);
        }
        WM_GETOBJECT => {
            let a = with(|d| d.access.clone());
            match a.and_then(|a| a.get_object(w, l)) {
                Some(r) => return r,
                // SAFETY: forwarding.
                None => return unsafe { DefWindowProcW(h, m, w, l) },
            }
        }
        WM_HOTKEY => corners::hotkey(w.0),
        WM_STACK_CLOSED => {
            with(|d| d.recheck());
        }
        WM_TRAY => {
            with(|d| {
                if d.replaced {
                    d.peeking = Some(std::time::Instant::now());
                    d.tray_seen = std::time::Instant::now();
                    taskbar::peek(true);
                    // SAFETY: own window; repeating until the taskbar is no longer used.
                    unsafe {
                        let _ = SetTimer(Some(h), T_TRAY, 250, None);
                    }
                }
            });
        }
        WM_COPYDATA => {
            // SAFETY: COPYDATASTRUCT from the sender, valid during the message; length checked.
            let s = unsafe {
                let c = &*(l.0 as *const windows::Win32::System::DataExchange::COPYDATASTRUCT);
                if c.dwData != 0x50494E || c.lpData.is_null() || c.cbData > 65_536 {
                    return LRESULT(0);
                }
                platform_windows::from_wide(std::slice::from_raw_parts(c.lpData as *const u16, c.cbData as usize / 2))
            };
            if let Some((name, target)) = s.split_once('\n') {
                with(|d| d.pin_app(name, target));
            }
            return LRESULT(1);
        }
        WM_INVOKE => {
            with(|d| {
                if let Some(i) = d.items.iter().position(|i| item_id(i) == l.0 as u64) {
                    d.click(i, false);
                }
            });
        }
        WM_BAR => {
            // ABN_POSCHANGED
            if w.0 == 1 {
                with(|d| {
                    d.reserve();
                    let _ = d.place();
                    d.dirty();
                });
            }
        }
        // Explorer restarted and brought a fresh taskbar.
        _ if m == restarted() => {
            with(|d| {
                d.reserved = None;
                d.sync_taskbar();
                let _ = d.place();
            });
        }
        // The work area changed (taskbar, menu bar).
        WM_SETTINGCHANGE if w.0 == SPI_SETWORKAREA.0 as usize => {
            with(|d| {
                let _ = d.place();
                d.refresh();
            });
        }
        WM_SETTINGCHANGE if w.0 == SPI_SETDESKWALLPAPER.0 as usize => {
            with(|d| {
                d.panel.expose(false);
                d.panel.reset_background();
            });
        }
        WM_WTSSESSION_CHANGE => {
            with(|d| match w.0 {
                // A remote session took over or ended: everything chooses its glass again.
                1..=4 => ui::appearance::announce(),
                7 | 8 => {
                    d.locked = w.0 == 7;
                    d.doze();
                }
                _ => {}
            });
        }
        // SAFETY: ends our loop.
        WM_CLOSE => unsafe { PostQuitMessage(0) },
        WM_ENDSESSION => {
            // The process may be gone right after this returns.
            if w.0 != 0 {
                taskbar::restore();
                // SAFETY: ends our loop.
                unsafe { PostQuitMessage(0) }
            }
        }
        _ if m == ui::appearance::changed() => {
            with(Dock::restyle);
        }
        _ => {
            let flash = with(|d| {
                // HSHELL_FLASH
                if m == d.shell_msg && w.0 == 0x8006 {
                    d.attention.insert(l.0);
                    d.dirty();
                    return true;
                }
                false
            });
            if flash != Some(true) {
                // SAFETY: forwarding.
                return unsafe { DefWindowProcW(h, m, w, l) };
            }
        }
    }
    LRESULT(0)
}

/// Passes input on to the dock in its own coordinates.
unsafe extern "system" fn viewproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: forwarding; painting is the sensor's business.
    unsafe { if m == WM_PAINT { DefWindowProcW(h, m, w, l) } else { wndproc(h, m, w, l) } }
}
unsafe extern "system" fn sensorproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let dock = HWND(HWND_.with_borrow(|h| *h) as _);
    match m {
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MBUTTONUP | WM_RBUTTONUP => {
            let (x, y) = xy(l);
            let mut p = [POINT { x, y }];
            // SAFETY: own windows, same thread.
            unsafe {
                MapWindowPoints(Some(h), Some(dock), &mut p);
                let l = (p[0].x as isize & 0xFFFF) | (p[0].y as isize & 0xFFFF) << 16;
                wndproc(dock, m, w, LPARAM(l))
            }
        }
        WM_PAINT => {
            // SAFETY: validated first, so the next frame asked for while painting is not lost.
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                BeginPaint(h, &mut ps);
                let _ = EndPaint(h, &ps);
                wndproc(dock, m, w, l)
            }
        }
        // 0x02A3 = WM_MOUSELEAVE
        // SAFETY: same thread, same state.
        WM_MOUSEWHEEL | WM_CAPTURECHANGED | 0x02A3 | WM_GETOBJECT => unsafe { wndproc(dock, m, w, l) },
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_WINDOWPOSCHANGING => {
            stay_below_corners(l);
            // SAFETY: forwarding.
            unsafe { DefWindowProcW(h, m, w, l) }
        }
        WM_DESTROY => {
            uia::List::release(h);
            LRESULT(0)
        }
        // SAFETY: forwarding.
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}

struct Ole;
impl Drop for Ole {
    fn drop(&mut self) {
        // SAFETY: balances OleInitialize on this thread.
        unsafe { windows::Win32::System::Ole::OleUninitialize() }
    }
}

fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let opt = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    if let Some(pid) = opt("--guard").and_then(|p| p.parse().ok()) {
        taskbar::guard(pid);
        return Ok(());
    }
    if args.iter().any(|a| a == "--restore-taskbar") {
        taskbar::restore();
        return Ok(());
    }
    // SAFETY: window, hooks and COM objects live on this thread.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _mutex = Handle(CreateMutexW(None, false, w!("Local\\VitrineDock"))?);
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        if args.iter().any(|a| a == "--quit") {
            if let Some(o) = ui::appearance::find("VitrineDock") {
                PostMessageW(Some(o), WM_CLOSE, WPARAM(0), LPARAM(0))?;
            }
            return Ok(());
        }
        if exists {
            return Ok(());
        }
        // The graphics device takes longest to make: it starts now, alongside the rest.
        glass_engine::Gpu::prewarm();
        // Drag and drop needs OLE on this thread.
        OleInitialize(None)?;
        let _ole = Ole;
        let dir = ui::appearance::data_dir();
        std::fs::create_dir_all(&dir)?;
        let cfg: Config =
            std::fs::read(dir.join("dock.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let first = cfg.pins.is_none();
        let mut pins = cfg.pins.unwrap_or_else(track::import_pins);
        // Pins made before programs were looked up: windows of e.g. VS Code carry no app ID, only their program.
        for p in pins.iter_mut().filter(|p| p.id.exe.is_empty()) {
            if let Some(id) = p.target.strip_prefix("shell:AppsFolder\\") {
                p.id = track::app_id(id, &p.target);
            }
        }
        // Vitrine's own programs always mean the copy that is running: after an install, a move or a switch
        // between a build and the installed copy, the pins still light up for their windows and open the right one.
        let moved = track::follow_own_programs(&mut pins);
        let folders = cfg.folders.unwrap_or_else(track::default_folders);
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(viewproc),
            hInstance: inst,
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let sc = WNDCLASSW { lpfnWndProc: Some(sensorproc), lpszClassName: SENSOR, ..wc };
        RegisterClassW(&sc);
        let base = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let ex = base | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TRANSPARENT;
        let hwnd =
            CreateWindowExW(ex, CLASS, w!("Vitrine Dock"), WS_POPUP, 0, 0, 100, 100, None, None, Some(inst), None)?;
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
        HWND_.set(hwnd.0 as isize);
        let sensor =
            CreateWindowExW(base, SENSOR, w!("Dock"), WS_POPUP, 0, 0, 1, 1, Some(hwnd), None, Some(inst), None)?;
        // Invisible, but alpha 0 would let the pointer through.
        SetLayeredWindowAttributes(sensor, COLORREF(0), 1, LWA_ALPHA)?;
        platform_windows::log::mark("dock: windows");
        let scale = ui::dpi(hwnd) as f32 / 96.0;
        let look = Look::current();
        let animated = animated_wallpaper();
        let mut panel = Panel::new(hwnd, 100, 100, glass(&look, animated), look.palette, WM_BG)?;
        panel.set_shape(look.ap.radius, if look.ap.dock_fixed() { 0.0 } else { 8.0 });
        panel.prepare();
        let (itx, icon_rx) = channel();
        let raw = hwnd.0 as isize;
        let icons = Icons::start((128.0 * scale) as i32, move |i| {
            if itx.send(i).is_ok() {
                let _ = PostMessageW(Some(HWND(raw as _)), WM_ICON, WPARAM(0), LPARAM(0));
            }
        });
        let shell_msg = RegisterWindowMessageW(w!("SHELLHOOK"));
        let _ = RegisterShellHookWindow(hwnd);
        let hidden = look.ap.dock_hide == Hide::Always && !look.ap.dock_fixed();
        DOCK.set(Some(Dock {
            hwnd,
            sensor,
            wins: vec![],
            panel,
            look,
            text: Text::new()?,
            scale,
            pins,
            folders,
            trash: -1,
            items: vec![],
            tracker: Tracker::default(),
            icons,
            icon_rx,
            bitmaps: HashMap::new(),
            preview: None,
            previewed: None,
            file_drag: false,
            menu_open: false,
            peeking: None,
            tray_seen: std::time::Instant::now(),
            cursor: 0.0,
            hover: None,
            inside: false,
            zoom: Spring::new(0.0, 22.0),
            slide: Spring::new(if hidden { 1.0 } else { 0.0 }, 14.0),
            asleep: false,
            locked: false,
            last: qpc(),
            big: false,
            region: None,
            checking: false,
            fullscreen: false,
            replaced: false,
            reserved: None,
            animated,
            foreground: GetForegroundWindow().0 as isize,
            attention: HashSet::new(),
            press: None,
            dragging: None,
            frames: vec![],
            was_animating: false,
            shell_msg,
            launching: HashMap::new(),
            fg_hook: None,
            access: uia::List::new(sensor, Access(hwnd)),
            corners: corners::Corners::default(),
            exposed: None,
            _snip: ui::snip::Watch::new(hwnd, WM_SNIP),
        }));
        with(|d| {
            d.refresh();
            d.sync_taskbar();
            d.corners.apply(hwnd, &d.look.ap);
            let _ = d.place();
            if first || moved {
                d.save_pins();
            }
        });
        platform_windows::log::mark("dock: items");
        let _ = RegisterDragDrop(sensor, &drop::target());
        // The first desktop frame arrives asynchronously; give it a moment before showing.
        pump_until(60.0, || false);
        with(|d| {
            if !d.fullscreen {
                let _ = d.place();
                d.panel.resume(std::time::Duration::from_millis(150));
                let _ = d.draw(qpc());
                d.panel.reveal();
                d.doze();
                let _ = ShowWindow(sensor, SW_SHOWNOACTIVATE);
                platform_windows::log::mark("dock: shown");
                let _ = SetTimer(Some(d.hwnd), T_WALL, 30_000, None);
            }
            d.dirty()
        });
        let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        let hooks: Vec<HWINEVENTHOOK> = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE),
            (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ]
        .into_iter()
        .map(|(a, b)| {
            SetWinEventHook(a, b, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)
        })
        .collect();
        with(|d| {
            let h = HWND(d.foreground as _);
            d.follow(h)
        });
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
        let _ = RevokeDragDrop(sensor);
        stack::close();
        with(|d| d.corners.reset());
        taskbar::restore();
        with(|d| {
            d.replaced = false;
            // Gives the screen space back; reserve() would keep it for a dock that wants it.
            d.unreserve();
        });
        for k in hooks {
            let _ = UnhookWinEvent(k);
        }
        if let Some(d) = DOCK.take() {
            if let Some(p) = opt("--stats") {
                let iv = &d.frames;
                std::fs::write(
                    p,
                    serde_json::to_string(
                        &serde_json::json!({"intervals_ms": iv, "items": d.items.len(), "renders": d.panel.renders, "unchanged": d.panel.unchanged}),
                    )?,
                )?;
            }
            std::mem::drop(d);
        }
        let _ = DestroyWindow(sensor);
        let _ = DestroyWindow(hwnd);
        if msg.wParam.0 == 2 { Err("graphics device lost".into()) } else { Ok(()) }
    }
}

fn main() {
    platform_windows::log::start("dock", ui::appearance::data_dir());
    if let Err(e) = run() {
        platform_windows::log::fail(&e);
    }
}
