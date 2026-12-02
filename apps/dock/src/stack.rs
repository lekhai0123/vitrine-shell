//! Contents of a pinned folder, newest first, in a panel above its icon.
use file_system::{Entry, enumerate};
use glass_engine::panel::Panel;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, channel};
use theme::{Backend, Edge, GlassParams, Role, metrics};
use ui::lang::{fill, t};
use ui::shell::{self, Action, Icons};
use ui::{Canvas, Font, Look, Text, rect};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("VitrineDockStack");
const WM_BG: u32 = WM_APP + 1;
const WM_ICON: u32 = WM_APP + 2;
const WM_LIST: u32 = WM_APP + 3;
const COLS: usize = 4;
const CELL: (f32, f32) = (98.0, 100.0);
const MAX: usize = 16;
const PAD: f32 = 14.0;
const FOOT: f32 = 40.0;

struct State {
    hwnd: HWND,
    panel: Panel,
    look: Look,
    text: Text,
    scale: f32,
    dir: PathBuf,
    name: String,
    anchor: POINT,
    edge: Edge,
    /// `None` until listed.
    items: Option<Vec<Entry>>,
    total: usize,
    error: Option<String>,
    rx: Receiver<std::result::Result<(Vec<Entry>, usize), String>>,
    icons: Icons,
    icon_rx: Receiver<shell::Icon>,
    bitmaps: HashMap<String, Option<ID2D1Bitmap1>>,
    hot: Option<usize>,
    stop: Arc<AtomicBool>,
}

thread_local!(static STATE: RefCell<Option<State>> = const { RefCell::new(None) });
fn with<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
}

/// The dock's own capture is the only one this process may have; plain transparency needs none.
fn params(l: &Look) -> GlassParams {
    let p = l.params(Role::Text);
    GlassParams { backend: if p.backend == Backend::Flat { Backend::Flat } else { Backend::Clear }, ..p }
}

/// Opens the stack, or closes it when it already shows this folder.
pub fn toggle(dir: PathBuf, name: String, anchor: POINT, edge: Edge, look: &Look, scale: f32) {
    let same = with(|s| s.dir == dir).unwrap_or(false);
    close();
    if !same {
        let _ = open(dir, name, anchor, edge, look, scale);
    }
}

pub fn is_open() -> bool {
    with(|_| ()).is_some()
}

pub fn close() {
    // Taken out first: destroying the window re-enters this module.
    if let Some(s) = STATE.take() {
        s.stop.store(true, Relaxed);
        let h = s.hwnd;
        drop(s);
        // SAFETY: own window.
        unsafe {
            let _ = DestroyWindow(h);
        }
    }
    // The dock waited for us; let it look again where the pointer is.
    if let Some(d) = ui::appearance::find("VitrineDock") {
        // SAFETY: posting to our own dock window.
        unsafe {
            let _ = PostMessageW(Some(d), crate::WM_STACK_CLOSED, WPARAM(0), LPARAM(0));
        }
    }
}

fn open(dir: PathBuf, name: String, anchor: POINT, edge: Edge, look: &Look, scale: f32) -> Result<()> {
    // SAFETY: window owned by this thread; state registered before it becomes visible.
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
        let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
        let hwnd = CreateWindowExW(ex, CLASS, w!("Stack"), WS_POPUP, 0, 0, 200, 200, None, None, Some(inst), None)?;
        let mut panel = match Panel::new(hwnd, 200, 200, params(look), look.palette, WM_BG) {
            Ok(p) => p,
            Err(e) => {
                let _ = DestroyWindow(hwnd);
                return Err(e);
            }
        };
        panel.set_shape(look.ap.radius * scale, metrics::SHADOW_SIGMA);
        let raw = hwnd.0 as isize;
        let post = move |m: u32| {
            let _ = PostMessageW(Some(HWND(raw as _)), m, WPARAM(0), LPARAM(0));
        };
        let (tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (s2, d2) = (stop.clone(), dir.clone());
        let _ = std::thread::Builder::new().name("stack".into()).spawn(move || {
            let mut all: Vec<Entry> = vec![];
            let r = enumerate(&d2, 4096, &s2, |b| {
                all.extend(b);
                true
            });
            let out = r.map_err(|e| e.message()).map(|()| {
                all.retain(|e| !e.is_hidden() && !e.is_system());
                all.sort_by_key(|e| std::cmp::Reverse(e.modified));
                let n = all.len();
                all.truncate(MAX);
                (all, n)
            });
            if tx.send(out).is_ok() {
                post(WM_LIST);
            }
        });
        let (itx, icon_rx) = channel();
        let icons = Icons::start((64.0 * scale) as i32, move |i| {
            if itx.send(i).is_ok() {
                post(WM_ICON);
            }
        });
        STATE.set(Some(State {
            hwnd,
            panel,
            look: look.clone(),
            text: Text::new()?,
            scale,
            dir,
            name,
            anchor,
            edge,
            items: None,
            total: 0,
            error: None,
            rx,
            icons,
            icon_rx,
            bitmaps: HashMap::new(),
            hot: None,
            stop,
        }));
        with(|s| {
            s.place();
            s.paint();
        });
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        Ok(())
    }
}

impl State {
    fn count(&self) -> usize {
        self.items.as_ref().map_or(0, Vec::len)
    }
    fn extent(&self) -> (f32, f32) {
        let rows = self.count().div_ceil(COLS).max(1);
        (2.0 * PAD + COLS as f32 * CELL.0, 2.0 * PAD + rows as f32 * CELL.1 + FOOT)
    }
    fn place(&mut self) {
        let m = metrics::SHADOW_MARGIN;
        let (w, h) = self.extent();
        let (cw, ch) = ((w * self.scale) as i32, (h * self.scale) as i32);
        // A full shadow on every side; the part over the dock lets clicks through (see WM_NCHITTEST).
        let (w, h) = (cw + 2 * m, ch + 2 * m);
        let left = self.margin().0 as i32;
        self.panel.set_rect([left as f32, m as f32, cw as f32, ch as f32], self.look.ap.radius * self.scale);
        if self.panel.size() != (w as u32, h as u32) {
            let _ = self.panel.resize(w as u32, h as u32);
        }
        let a = self.anchor;
        let (x, y) = match self.edge {
            Edge::Bottom => (a.x - w / 2, a.y - h + m),
            Edge::Left => (a.x - m, a.y - h / 2),
            Edge::Right => (a.x - w + m, a.y - h / 2),
        };
        // SAFETY: own window; sized struct.
        unsafe {
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromPoint(a, MONITOR_DEFAULTTOPRIMARY), &mut mi);
            let r = mi.rcMonitor;
            let x = x.clamp(r.left - m, (r.right - w + m).max(r.left - m));
            let y = y.clamp(r.top - m, (r.bottom - h + m).max(r.top - m));
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
        }
        let _ = self.panel.moved();
    }
    /// Distance from the window's top-left to the panel, physical.
    fn margin(&self) -> (f32, f32) {
        let m = metrics::SHADOW_MARGIN as f32;
        (m, m)
    }
    fn dirty(&self) {
        // SAFETY: own window.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
    /// Index of the item, or `count` for the footer.
    fn at(&self, l: LPARAM) -> Option<usize> {
        let (mx, my) = self.margin();
        let x = ((l.0 & 0xFFFF) as i16 as f32 - mx) / self.scale - PAD;
        let y = ((l.0 >> 16 & 0xFFFF) as i16 as f32 - my) / self.scale - PAD;
        let h = self.extent().1 - 2.0 * PAD;
        if x < 0.0 || y < 0.0 || x >= COLS as f32 * CELL.0 || y >= h {
            return None;
        }
        if y >= h - FOOT {
            return Some(self.count());
        }
        let i = (y / CELL.1) as usize * COLS + (x / CELL.0) as usize;
        (i < self.count()).then_some(i)
    }
    fn path(&self, i: usize) -> Option<PathBuf> {
        match &self.items {
            Some(v) if i < v.len() => Some(self.dir.join(&v[i].name)),
            _ => Some(self.dir.clone()),
        }
    }
    fn paint(&mut self) {
        if self.draw().is_err() {
            let (w, h) = self.panel.size();
            self.bitmaps.clear();
            let _ = self.panel.recreate(w, h).and_then(|()| self.draw());
        }
    }
    fn draw(&mut self) -> Result<()> {
        let pal = self.look.on_glass(self.panel.backdrop_dark());
        self.panel.set_palette(pal);
        let (s, fg) = (self.scale, pal.text);
        let (mx, my) = self.margin();
        let (w, h) = self.extent();
        let mut cells = vec![];
        for e in self.items.iter().flatten() {
            let p = self.dir.join(&e.name).to_string_lossy().into_owned();
            if !self.bitmaps.contains_key(&p) && self.icons.request(&p) {
                self.bitmaps.insert(p.clone(), None);
            }
            cells.push((e.name.clone(), self.bitmaps.get(&p).cloned().flatten()));
        }
        let state = match (&self.items, &self.error) {
            (_, Some(e)) => e.clone(),
            (None, _) => t("Loading…").into(),
            (Some(v), _) if v.is_empty() => t("Empty folder").into(),
            _ => String::new(),
        };
        let more = if self.total > cells.len() {
            fill("Open {} ({} items)", &[&self.name, &self.total])
        } else {
            fill("Open {}", &[&self.name])
        };
        let (hot, n, text) = (self.hot, cells.len(), &mut self.text);
        self.panel.render(|dc| {
            let t = windows_numerics::Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: mx, M32: my };
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { dc.SetTransform(&t) };
            let mut c = Canvas { dc, text };
            for (i, (name, bmp)) in cells.iter().enumerate() {
                let (x, y) = (PAD + (i % COLS) as f32 * CELL.0, PAD + (i / COLS) as f32 * CELL.1);
                if hot == Some(i) {
                    c.rrect(rect(x + 2.0, y + 2.0, CELL.0 - 4.0, CELL.1 - 4.0), 12.0, fg, 0.12)?;
                }
                let r = rect(x + (CELL.0 - 52.0) / 2.0, y + 10.0, 52.0, 52.0);
                match bmp {
                    // SAFETY: inside BeginDraw/EndDraw.
                    Some(b) => unsafe {
                        dc.DrawBitmap(b, Some(&r), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None)
                    },
                    None => c.rrect(r, 10.0, fg, 0.10)?,
                }
                let tw = c.measure(2000 + i as u64, Font::Small, name)?.min(CELL.0 - 12.0);
                let tx = x + (CELL.0 - tw) / 2.0;
                c.label(100 + i as u64, Font::Small, name, rect(tx, y + 68.0, CELL.0 - 12.0, 22.0), fg)?;
            }
            if !state.is_empty() {
                c.label(1, Font::Body, &state, rect(PAD + 12.0, PAD + 30.0, w - 50.0, 30.0), fg)?;
            }
            let r = rect(PAD, h - PAD - FOOT + 6.0, w - 2.0 * PAD, FOOT - 6.0);
            c.rrect(r, 12.0, fg, if hot == Some(n) { 0.16 } else { 0.08 })?;
            let tw = c.measure(3, Font::SmallBold, &more)?.min(w - 60.0);
            c.label(2, Font::SmallBold, &more, rect((w - tw) / 2.0, r.top, w - 60.0, FOOT - 6.0), fg)?;
            // SAFETY: as above.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::identity()) };
            Ok(())
        })
    }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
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
        WM_LIST => {
            with(|s| {
                match s.rx.try_recv() {
                    Ok(Ok((v, n))) => (s.items, s.total) = (Some(v), n),
                    Ok(Err(e)) => s.error = Some(e),
                    Err(_) => {}
                }
                s.place();
                s.dirty();
            });
        }
        WM_ICON => {
            with(|s| {
                while let Ok(i) = s.icon_rx.try_recv() {
                    if let Ok(b) = ui::bitmap(s.panel.d2d(), &i.px, i.size, i.size) {
                        s.bitmaps.insert(i.target, Some(b));
                    }
                }
                s.dirty();
            });
        }
        WM_MOUSEMOVE => {
            with(|s| {
                let hot = s.at(l);
                if hot != s.hot {
                    s.hot = hot;
                    s.dirty();
                }
            });
        }
        WM_LBUTTONUP => {
            if let Some(Some(p)) = with(|s| s.at(l).and_then(|i| s.path(i))) {
                close();
                if p.is_dir() {
                    ui::appearance::launch("vitrine-explorer.exe", &[&p.to_string_lossy()]);
                } else {
                    shell::run(Action::Open, p.to_string_lossy().into_owned());
                }
            }
        }
        WM_RBUTTONUP => {
            if let Some(Some(p)) = with(|s| s.at(l).and_then(|i| s.path(i))) {
                close();
                shell::run(Action::Reveal, p.to_string_lossy().into_owned());
            }
        }
        WM_KEYDOWN if w.0 == VK_ESCAPE.0 as usize => close(),
        // The shadow belongs to whatever is below it, the dock's icons included.
        WM_NCHITTEST => {
            let inside = with(|s| {
                let mut p = POINT { x: (l.0 & 0xFFFF) as i16 as i32, y: (l.0 >> 16 & 0xFFFF) as i16 as i32 };
                // SAFETY: own window.
                unsafe {
                    let _ = ScreenToClient(h, &mut p);
                }
                let (mx, my) = s.margin();
                let (w, hh) = s.extent();
                let (x, y) = ((p.x as f32 - mx) / s.scale, (p.y as f32 - my) / s.scale);
                x >= 0.0 && y >= 0.0 && x < w && y < hh
            });
            return LRESULT(if inside == Some(false) { HTTRANSPARENT as isize } else { HTCLIENT as isize });
        }
        WM_ACTIVATE if w.0 & 0xFFFF == WA_INACTIVE as usize => {
            // Posted, so a click on the dock icon can still see that the stack was open.
            // SAFETY: own window.
            unsafe {
                let _ = SetTimer(Some(h), 1, 160, None);
            }
        }
        WM_TIMER => close(),
        // SAFETY: forwarding.
        _ => return unsafe { DefWindowProcW(h, m, w, l) },
    }
    LRESULT(0)
}
