#![windows_subsystem = "windows"]
//! Every installed app in a full-screen grid with instant filtering. Started on demand, gone when done.
//! launchpad [--show] [--safe]
use glass_engine::panel::Panel;
use platform_windows::{ComApartment, Handle, qpc, wide};
use search_engine::score::{Query, acronym, score};
use search_engine::sources;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, channel};
use theme::{Backend, GlassParams, Role, Spring};
use ui::edit::{Edit, Utf16};
use ui::lang::t;
use ui::shell::{self, Action, Icons};
use ui::uia;
use ui::{Canvas, Font, Look, Text, rect};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("VitrineLaunchpad");
const WM_BG: u32 = WM_APP + 1;
const WM_UIA: u32 = WM_APP + 60;
const WM_ICON: u32 = WM_APP + 2;
const WM_APPS: u32 = WM_APP + 3;
const ICON: f32 = 76.0;
const CELL: (f32, f32) = (150.0, 138.0);

struct App {
    hwnd: HWND,
    panel: Panel,
    look: Look,
    text: Text,
    scale: f32,
    size: (f32, f32),
    apps: Vec<sources::App>,
    loaded: bool,
    rx: Receiver<Vec<sources::App>>,
    /// Indices into `apps`, best first while filtering.
    shown: Vec<usize>,
    edit: Edit,
    utf16: Utf16,
    page: usize,
    slide: Spring,
    last: f64,
    sel: Option<usize>,
    icons: Icons,
    icon_rx: Receiver<shell::Icon>,
    bitmaps: HashMap<String, Option<ID2D1Bitmap1>>,
    armed: bool,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });
fn with<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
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
        tint: 0.10,
        legibility: 0.6,
        ..p
    }
}

fn inside(r: &D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// Uninstallers and documentation clutter the grid; search still finds them.
fn clutter(folded: &str) -> bool {
    ["uninstall", "readme", "release notes", "user guide", "documentation", "go bo "].iter().any(|w| folded.contains(w))
}

/// Order of apps for a query.
fn filter(apps: &[sources::App], text: &str) -> Vec<usize> {
    let q = Query::new(text);
    if q.is_empty() {
        let mut v: Vec<usize> = (0..apps.len()).filter(|i| !clutter(&apps[*i].folded)).collect();
        v.sort_by(|a, b| apps[*a].folded.cmp(&apps[*b].folded));
        return v;
    }
    let mut v: Vec<(i32, usize)> = apps
        .iter()
        .enumerate()
        .filter_map(|(i, a)| score(&q, &a.folded).max(acronym(&q, &a.folded)).map(|s| (s, i)))
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| apps[a.1].folded.cmp(&apps[b.1].folded)));
    v.into_iter().map(|x| x.1).collect()
}

impl App {
    fn dirty(&self) {
        // SAFETY: own window.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
    /// Columns, rows and the grid's top-left corner.
    fn grid(&self) -> (usize, usize, f32, f32) {
        let (w, h) = self.size;
        let cols = (((w - 200.0) / CELL.0) as usize).clamp(3, 9);
        let rows = (((h - 240.0) / CELL.1) as usize).clamp(2, 6);
        let (gw, gh) = (cols as f32 * CELL.0, rows as f32 * CELL.1);
        (cols, rows, (w - gw) / 2.0, 120.0 + (h - 220.0 - gh).max(0.0) / 2.0)
    }
    fn per_page(&self) -> usize {
        let (c, r, ..) = self.grid();
        c * r
    }
    fn pages(&self) -> usize {
        self.shown.len().div_ceil(self.per_page()).max(1)
    }
    fn go(&mut self, page: usize) {
        self.page = page.min(self.pages() - 1);
        self.slide.target = self.page as f32;
        self.last = qpc();
        self.dirty();
    }
    fn refilter(&mut self) {
        self.shown = filter(&self.apps, &self.edit.text);
        self.sel = (!self.edit.text.is_empty() && !self.shown.is_empty()).then_some(0);
        self.page = 0;
        (self.slide.x, self.slide.v, self.slide.target) = (0.0, 0.0, 0.0);
        self.dirty();
    }
    fn select(&mut self, d: isize) {
        let n = self.shown.len();
        if n == 0 {
            return;
        }
        let to = self.sel.map_or(self.page * self.per_page(), |s| (s as isize + d).clamp(0, n as isize - 1) as usize);
        self.sel = Some(to);
        self.go(to / self.per_page());
    }
    fn open(&self, pos: usize) {
        if let Some(a) = self.shown.get(pos).and_then(|i| self.apps.get(*i)) {
            shell::run(Action::Open, a.target.clone());
            // The launch thread needs a moment to hand over before the process ends.
            quit(400);
        }
    }
    fn at(&self, l: LPARAM) -> Option<usize> {
        let x = (l.0 & 0xFFFF) as i16 as f32 / self.scale;
        let y = (l.0 >> 16 & 0xFFFF) as i16 as f32 / self.scale;
        let (c, r, gx, gy) = self.grid();
        if x < gx || y < gy {
            return None;
        }
        let (i, j) = (((x - gx) / CELL.0) as usize, ((y - gy) / CELL.1) as usize);
        let p = self.page * c * r + j * c + i;
        (i < c && j < r && p < self.shown.len()).then_some(p)
    }

    /// The search field, logical.
    fn field(&self) -> D2D_RECT_F {
        rect((self.size.0 - 280.0) / 2.0, 52.0, 280.0, 34.0)
    }
    /// Page whose dot is under the pointer. Larger than the dot, to be easy to hit.
    fn dot(&self, x: f32, y: f32) -> Option<usize> {
        let (n, (w, h)) = (self.pages(), self.size);
        let i = (x - (w - n as f32 * 18.0) / 2.0) / 18.0;
        (n > 1 && (y - (h - 68.0)).abs() < 14.0 && i >= 0.0 && (i as usize) < n).then_some(i as usize)
    }
    fn logical(&self, l: LPARAM) -> (f32, f32) {
        ((l.0 & 0xFFFF) as i16 as f32 / self.scale, (l.0 >> 16 & 0xFFFF) as i16 as f32 / self.scale)
    }

    fn draw(&mut self) -> Result<()> {
        let pal = self.look.on_glass(self.panel.backdrop_dark());
        self.panel.set_palette(pal);
        let (pw, ph) = self.panel.size();
        self.panel.set_rect([0.0, 0.0, pw as f32, ph as f32], 0.0);
        let (cols, rows, gx, gy) = self.grid();
        let per = cols * rows;
        let x = self.slide.x;
        let mut cells = vec![];
        for (pos, i) in self.shown.iter().enumerate() {
            let off = (pos / per) as f32 - x;
            if off.abs() >= 1.0 {
                continue;
            }
            let a = &self.apps[*i];
            let k = pos % per;
            cells.push((
                pos,
                gx + off * self.size.0 + (k % cols) as f32 * CELL.0,
                gy + (k / cols) as f32 * CELL.1,
                a.name.clone(),
                a.target.clone(),
            ));
        }
        for c in &cells {
            if !self.bitmaps.contains_key(&c.4) && self.icons.request(&c.4) {
                self.bitmaps.insert(c.4.clone(), None);
            }
        }
        let (s, (w, h), fg, accent) = (self.scale, self.size, pal.text, self.look.accent);
        let (sel, pages, page, loaded) = (self.sel, self.pages(), self.page, self.loaded);
        let f = self.field();
        let (edit, bitmaps, text) = (&self.edit, &self.bitmaps, &mut self.text);
        self.panel.render(|dc| {
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::scale(s, s)) };
            let mut c = Canvas { dc, text };
            c.rrect(f, 17.0, fg, 0.12)?;
            c.label(1, Font::Icon, "\u{E721}", rect(f.left + 12.0, f.top, 20.0, 34.0), fg)?;
            let inner = rect(f.left + 38.0, f.top, 228.0, 34.0);
            if edit.text.is_empty() && edit.composing().is_none() {
                c.label(2, Font::Body, t("Search apps"), inner, fg)?;
                // Typing always goes here, so the field always shows where.
                c.rrect(rect(inner.left - 3.0, f.top + 8.0, 1.5, 18.0), 0.0, accent, 1.0)?;
            } else {
                ui::field(&mut c, 3, edit, inner, fg, accent)?;
            }
            if cells.is_empty() {
                let t = if loaded { t("No apps found") } else { t("Loading…") };
                let tw = c.measure(4, Font::Search, t)?;
                c.label(5, Font::Search, t, rect((w - tw) / 2.0, h / 2.0 - 20.0, tw + 4.0, 40.0), fg)?;
            }
            for (pos, x, y, name, target) in &cells {
                if sel == Some(*pos) {
                    c.rrect(rect(x + 10.0, y + 2.0, CELL.0 - 20.0, CELL.1 - 8.0), 18.0, fg, 0.13)?;
                }
                let r = rect(x + (CELL.0 - ICON) / 2.0, y + 12.0, ICON, ICON);
                match bitmaps.get(target).and_then(Option::as_ref) {
                    // SAFETY: inside BeginDraw/EndDraw.
                    Some(b) => unsafe {
                        dc.DrawBitmap(b, Some(&r), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None)
                    },
                    None => c.rrect(r, 17.0, fg, 0.10)?,
                }
                let tw = c.measure(3000 + *pos as u64, Font::Body, name)?.min(CELL.0 - 14.0);
                let r = rect(x + (CELL.0 - tw) / 2.0, y + ICON + 18.0, CELL.0 - 14.0, 24.0);
                c.label(100 + *pos as u64, Font::Body, name, r, fg)?;
            }
            if pages > 1 {
                let x0 = (w - pages as f32 * 18.0) / 2.0;
                for p in 0..pages {
                    let a = if p == page { 0.95 } else { 0.35 };
                    c.rrect(rect(x0 + p as f32 * 18.0 + 5.0, h - 72.0, 8.0, 8.0), 4.0, fg, a)?;
                }
            }
            // SAFETY: as above.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::identity()) };
            Ok(())
        })
    }

    fn paint(&mut self) {
        let now = qpc();
        if self.moving() {
            self.slide.step((now - self.last).clamp(0.0, 0.05) as f32);
        }
        self.last = now;
        if self.draw().is_err() {
            let (w, h) = self.panel.size();
            self.bitmaps.clear();
            if self.panel.recreate(w, h).and_then(|()| self.draw()).is_err() {
                // SAFETY: nothing to show; leave.
                unsafe { PostQuitMessage(2) };
            }
        }
    }
    fn moving(&self) -> bool {
        (self.slide.x - self.slide.target).abs() > 0.001 || self.slide.v.abs() > 0.01
    }

    fn key(&mut self, w: WPARAM) {
        let (k, ctrl, shift, _) = ui::key(w);
        let cols = self.grid().0 as isize;
        let per = self.per_page() as isize;
        let k = VIRTUAL_KEY(k);
        match k {
            VK_ESCAPE if !self.edit.text.is_empty() => {
                self.edit = Edit::default();
                self.refilter();
            }
            VK_ESCAPE => quit(0),
            VK_RETURN => {
                if let Some(s) = self.sel {
                    self.open(s)
                }
            }
            VK_LEFT => self.select(-1),
            VK_RIGHT | VK_TAB => self.select(1),
            VK_UP => self.select(-cols),
            VK_DOWN => self.select(cols),
            VK_PRIOR => self.select(-per),
            VK_NEXT => self.select(per),
            VK_BACK => {
                self.edit.backspace(ctrl);
                self.refilter();
            }
            VK_V if ctrl => {
                if let Some(s) = ui::clip::paste(self.hwnd) {
                    self.edit.insert(&s);
                    self.refilter();
                }
            }
            VK_A if ctrl && !shift => {
                self.edit.select_all();
                self.dirty();
            }
            _ => {}
        }
    }
}

struct Access(HWND);
impl uia::Source for Access {
    fn name(&self) -> String {
        "Launchpad".into()
    }
    fn is_list(&self) -> bool {
        true
    }
    fn ids(&self) -> Vec<u64> {
        with(|a| (1..=a.shown.len() as u64).collect()).unwrap_or_default()
    }
    fn info(&self, id: u64) -> Option<uia::Info> {
        with(|a| {
            let k = (id as usize).checked_sub(1)?;
            let app = a.apps.get(*a.shown.get(k)?)?;
            let (c, r, gx, gy) = a.grid();
            let per = c * r;
            let (x, y) = (gx + (k % per % c) as f32 * CELL.0, gy + (k % per / c) as f32 * CELL.1);
            let mut o = POINT::default();
            // SAFETY: own window.
            unsafe {
                let _ = ClientToScreen(a.hwnd, &mut o);
            }
            let px = |v: f32, d: i32| (v * a.scale) as i32 + d;
            let on = a.sel == Some(k);
            Some(uia::Info {
                name: app.name.clone(),
                rect: RECT {
                    left: px(x, o.x),
                    top: px(y, o.y),
                    right: px(x + CELL.0, o.x),
                    bottom: px(y + CELL.1, o.y),
                },
                selected: on,
                focused: on,
                offscreen: k / per != a.page,
                place: (k + 1, a.shown.len()),
                help: String::new(),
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
        with(|a| a.at(l)).flatten().map(|i| i as u64 + 1)
    }
    fn focus(&self) -> Option<u64> {
        with(|a| a.sel).flatten().map(|i| i as u64 + 1)
    }
    fn act(&self, id: u64, act: uia::Act) {
        // SAFETY: own window.
        unsafe {
            let w = WPARAM((act == uia::Act::Invoke) as usize);
            let _ = PostMessageW(Some(self.0), WM_UIA, w, LPARAM(id as isize));
        }
    }
}

/// Hides at once and ends the process after `ms`.
fn quit(ms: u32) {
    // SAFETY: own window; posted so it also works from inside `with`.
    unsafe {
        if let Some(h) = ui::appearance::find("VitrineLaunchpad") {
            let _ = ShowWindowAsync(h, SW_HIDE);
            let _ = SetTimer(Some(h), 1, ms.max(10), None);
        }
    }
}

/// Asks the dock to pin an app.
fn pin(h: HWND, a: &sources::App) {
    let Some(dock) = ui::appearance::find("VitrineDock") else { return };
    let s = wide(&format!("{}\n{}", a.name, a.target));
    let c = COPYDATASTRUCT { dwData: 0x50494E, cbData: (s.len() * 2) as u32, lpData: s.as_ptr() as *mut _ };
    // SAFETY: data lives for the synchronous call; a hung dock times out.
    unsafe {
        SendMessageTimeoutW(
            dock,
            WM_COPYDATA,
            WPARAM(h.0 as usize),
            LPARAM(&raw const c as isize),
            SMTO_ABORTIFHUNG,
            1000,
            None,
        );
    }
}

fn menu(h: HWND, pos: usize) {
    // SAFETY: menu destroyed; owner is ours.
    let id = unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(m, MF_STRING, 1, &HSTRING::from(t("Open")));
        let f = if ui::appearance::find("VitrineDock").is_some() { MF_STRING } else { MF_STRING | MF_GRAYED };
        let _ = AppendMenuW(m, f, 2, &HSTRING::from(t("Keep in Dock")));
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let r = TrackPopupMenuEx(m, TPM_RETURNCMD.0, p.x, p.y, h, None);
        let _ = DestroyMenu(m);
        r.0
    };
    match id {
        1 => {
            with(|a| a.open(pos));
        }
        2 => {
            let a = with(|a| {
                let a = a.shown.get(pos).map(|i| &a.apps[*i])?;
                Some(sources::App { name: a.name.clone(), folded: String::new(), target: a.target.clone() })
            });
            if let Some(Some(a)) = a {
                pin(h, &a);
            }
        }
        _ => {}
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
                if a.moving() {
                    a.panel.wait_frame();
                    a.dirty();
                }
            });
        }
        WM_BG => {
            with(|a| a.dirty());
        }
        WM_APPS => {
            with(|a| {
                if let Ok(v) = a.rx.try_recv() {
                    (a.apps, a.loaded) = (v, true);
                    a.refilter();
                }
            });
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
        // SAFETY: the goodbye timer.
        WM_TIMER => unsafe { PostQuitMessage(0) },
        WM_MOUSEMOVE => {
            with(|a| {
                let i = a.at(l);
                if i.is_some() && i != a.sel {
                    a.sel = i;
                    a.dirty();
                }
            });
        }
        WM_SETCURSOR if l.0 as u16 == HTCLIENT as u16 => {
            let mut p = POINT::default();
            // SAFETY: own window; system cursors.
            unsafe {
                let _ = GetCursorPos(&mut p);
                let _ = ScreenToClient(h, &mut p);
                let over = with(|a| inside(&a.field(), p.x as f32 / a.scale, p.y as f32 / a.scale));
                if let Ok(c) = LoadCursorW(None, if over == Some(true) { IDC_IBEAM } else { IDC_ARROW }) {
                    SetCursor(Some(c));
                }
            }
            return LRESULT(1);
        }
        WM_MOUSEWHEEL => {
            with(|a| {
                let p = if (w.0 >> 16) as i16 > 0 { a.page.saturating_sub(1) } else { a.page + 1 };
                a.go(p);
            });
        }
        WM_LBUTTONUP => {
            with(|a| {
                let (x, y) = a.logical(l);
                if inside(&a.field(), x, y) {
                    // Always ready for typing; a click there must not leave.
                    a.edit.end(false);
                    a.dirty();
                } else if let Some(p) = a.dot(x, y) {
                    a.go(p);
                } else if let Some(i) = a.at(l) {
                    a.open(i);
                } else {
                    quit(0);
                }
            });
        }
        WM_RBUTTONUP => {
            if let Some(i) = with(|a| a.at(l)).flatten() {
                menu(h, i);
            }
        }
        WM_IME_SETCONTEXT => {
            // SAFETY: forwarding with the composition-window bit cleared.
            return unsafe { DefWindowProcW(h, m, w, LPARAM(l.0 & !0x8000_0000)) };
        }
        WM_IME_STARTCOMPOSITION => {}
        WM_IME_COMPOSITION | WM_IME_ENDCOMPOSITION => {
            with(|a| if ui::ime::apply(h, m, l, &mut a.edit) { a.refilter() } else { a.dirty() });
        }
        WM_CHAR => {
            with(|a| {
                if let Some(c) = a.utf16.push(w.0 as u16)
                    && !c.is_control()
                {
                    a.edit.insert(c.encode_utf8(&mut [0; 4]));
                    a.refilter();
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
                let k = (l.0 as usize).wrapping_sub(1);
                if k < a.shown.len() {
                    a.sel = Some(k);
                    a.go(k / a.per_page());
                    if w.0 == 1 {
                        a.open(k);
                    }
                }
            });
        }
        WM_KEYDOWN => {
            let before = with(|a| a.sel).flatten();
            with(|a| a.key(w));
            if with(|a| a.sel).flatten() != before {
                uia::List::new(h, Access(h)).focus_changed();
            }
        }
        WM_ACTIVATE if w.0 & 0xFFFF == WA_INACTIVE as usize => {
            if with(|a| a.armed) == Some(true) {
                quit(400);
            }
        }
        WM_CLOSE => quit(0),
        // SAFETY: the layout belongs to another screen now.
        WM_DISPLAYCHANGE => unsafe { PostQuitMessage(0) },
        // SAFETY: forwarding.
        _ => return unsafe { DefWindowProcW(h, m, w, l) },
    }
    LRESULT(0)
}

fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    // SAFETY: window and COM objects live on this thread.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _mutex = Handle(CreateMutexW(None, false, w!("Local\\VitrineLaunchpad"))?);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Some(o) = ui::appearance::find("VitrineLaunchpad") {
                let _ = PostMessageW(Some(o), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            return Ok(());
        }
        let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY), &mut mi);
        let mon = mi.rcMonitor;
        let (pw, ph) = (mon.right - mon.left, mon.bottom - mon.top);
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CLASS,
            w!("Launchpad"),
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
        let raw = hwnd.0 as isize;
        let post = move |m: u32| {
            let _ = PostMessageW(Some(HWND(raw as _)), m, WPARAM(0), LPARAM(0));
        };
        // The shell needs the longest, so it starts first.
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new().name("apps".into()).spawn(move || {
            let Ok(_com) = ComApartment::new(COINIT_APARTMENTTHREADED) else { return };
            if tx.send(sources::apps().unwrap_or_default()).is_ok() {
                post(WM_APPS);
            }
        });
        let scale = ui::dpi(hwnd) as f32 / 96.0;
        let look = Look::current();
        let mut panel = Panel::new(hwnd, pw as u32, ph as u32, params(&look), look.palette, WM_BG)?;
        panel.set_shape(0.0, 0.0);
        let (itx, icon_rx) = channel();
        let icons = Icons::start((96.0 * scale) as i32, move |i| {
            if itx.send(i).is_ok() {
                post(WM_ICON);
            }
        });
        APP.set(Some(App {
            hwnd,
            panel,
            look,
            text: Text::new()?,
            scale,
            size: (pw as f32 / scale, ph as f32 / scale),
            apps: vec![],
            loaded: false,
            rx,
            shown: vec![],
            edit: Edit::default(),
            utf16: Utf16::default(),
            page: 0,
            slide: Spring::new(0.0, 16.0),
            last: qpc(),
            sel: None,
            icons,
            icon_rx,
            bitmaps: HashMap::new(),
            armed: false,
        }));
        // The list is usually ready by now; avoids a flash of "Loading".
        platform_windows::window::pump_until(120.0, || with(|a| a.loaded) == Some(true));
        with(App::paint);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        with(|a| a.armed = true);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        std::mem::drop(APP.take());
        let _ = DestroyWindow(hwnd);
    }
    Ok(())
}

fn main() {
    platform_windows::log::start("launchpad", ui::appearance::data_dir());
    if let Err(e) = run() {
        platform_windows::log::fail(&e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn app(n: &str) -> sources::App {
        sources::App { name: n.into(), folded: search_engine::fold::fold(n), target: n.into() }
    }
    #[test]
    fn order_and_filter() {
        let a = [app("Zoom"), app("Uninstall Zoom"), app("Máy tính"), app("Visual Studio Code")];
        let names = |q: &str| filter(&a, q).into_iter().map(|i| a[i].name.as_str()).collect::<Vec<_>>();
        assert_eq!(names(""), ["Máy tính", "Visual Studio Code", "Zoom"]);
        assert_eq!(names("may tinh"), ["Máy tính"]);
        assert_eq!(names("vsc"), ["Visual Studio Code"]);
        assert_eq!(names("zoom")[0], "Zoom");
        assert!(names("zoom").contains(&"Uninstall Zoom"));
        assert!(names("qqq").is_empty());
    }
}
