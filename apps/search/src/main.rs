#![windows_subsystem = "windows"]
//! Spotlight-inspired search. Runs hidden and is toggled by a global hotkey.
//! search [--safe] [--show] [--quit] [--stats FILE] [--data DIR]
mod a11y;

use glass_engine::panel::Panel;
use platform_windows::{ComApartment, Handle, ms_since, qpc};
use search_engine::{Config, Engine, Hit, Kind, Part, Reply};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use theme::{Role, metrics};
use ui::clip::{copy, paste};
use ui::edit::{Edit, Utf16};
use ui::lang::{fill, t};
use ui::shell::{self, Action};
use ui::{Canvas, Font, Look, Text, rect};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("VitrineSearch");
const WM_BG: u32 = WM_APP + 1;
const WM_REPLY: u32 = WM_APP + 2;
const WM_ICON: u32 = WM_APP + 3;
const WM_TOGGLE: u32 = WM_APP + 4;
const WM_SNIP: u32 = WM_APP + 5;
/// WM_COPYDATA: opens with this text.
const QUERY: usize = 0x5145;
/// WM_COPYDATA from the file manager: files and folders for this text, answered with `FOUND`.
const FILES: usize = 0x4649;
const FOUND: usize = 0x4648;
const WIDTH: f32 = 680.0;
const FIELD: f32 = 64.0;
const ROW: f32 = 48.0;
const ROWS: usize = 8;
const FOOT: f32 = 32.0;
/// Watches for clicks elsewhere while the panel is open: it may never have received the focus.
const T_OUTSIDE: usize = 7;

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    /// Tried in order until one can be registered.
    hotkeys: Vec<String>,
    engine: Config,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            hotkeys: ["Alt+Space", "Ctrl+Space", "Ctrl+Alt+Space"].map(String::from).to_vec(),
            engine: Config::default(),
        }
    }
}

fn parse_hotkey(s: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut m = HOT_KEY_MODIFIERS(0);
    let mut key = None;
    for p in s.split('+').map(|p| p.trim().to_lowercase()) {
        match p.as_str() {
            "alt" => m |= MOD_ALT,
            "ctrl" => m |= MOD_CONTROL,
            "shift" => m |= MOD_SHIFT,
            "win" => m |= MOD_WIN,
            "space" => key = Some(VK_SPACE.0 as u32),
            k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => {
                key = Some(k.as_bytes()[0].to_ascii_uppercase() as u32)
            }
            k => {
                let n: u32 = k.strip_prefix('f')?.parse().ok()?;
                key = (1..=24).contains(&n).then(|| VK_F1.0 as u32 + n - 1);
            }
        }
    }
    // A bare key would swallow normal typing system-wide.
    (m.0 != 0).then_some(())?;
    Some((m | MOD_NOREPEAT, key?))
}

struct Remote {
    generation: u64,
    to: isize,
    text: String,
    parts: [Vec<Hit>; 2],
    arrived: [bool; 2],
}

struct App {
    /// A file search asked for by the file manager.
    remote: Option<Remote>,
    /// Query generation the hits on screen belong to.
    shown: u64,
    /// Action asked for before the hits of the current text arrived.
    pending: Option<Action>,
    hwnd: HWND,
    panel: Panel,
    look: Look,
    text: Text,
    scale: f32,
    edit: Edit,
    utf16: Utf16,
    engine: Engine,
    replies: Receiver<Reply>,
    icons: shell::Icons,
    icon_rx: Receiver<shell::Icon>,
    bitmaps: HashMap<String, Option<ID2D1Bitmap1>>,
    generation: u64,
    parts: [Vec<Hit>; 2],
    arrived: [bool; 2],
    waiting_first: bool,
    hits: Vec<Hit>,
    sel: usize,
    visible: bool,
    a11y: a11y::A11y,
    hotkey: String,
    stats: Stats,
    shown_at: f64,
    hidden_at: f64,
    /// Gets the focus back when the panel closes by itself.
    before: isize,
    /// Only while open.
    snip: Option<ui::snip::Watch>,
}

#[derive(Default, Serialize)]
struct Stats {
    /// Hotkey message handled -> first frame with the panel visible composed by DWM (software-estimated).
    activation_ms: Vec<f64>,
    /// Keystroke -> first local reply / complete reply handled on the UI thread.
    first_result_ms: Vec<f64>,
    complete_ms: Vec<f64>,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

fn with<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    // Re-entrant messages (for example WM_ACTIVATE while hiding) are dropped.
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

impl App {
    fn height(&self) -> f32 {
        if self.edit.text.trim().is_empty() {
            return FIELD;
        }
        FIELD + self.hits.len().clamp(1, ROWS) as f32 * ROW + FOOT + 8.0
    }

    fn px(&self) -> (i32, i32) {
        let m = 2 * metrics::SHADOW_MARGIN;
        ((WIDTH * self.scale) as i32 + m, (self.height() * self.scale) as i32 + m)
    }

    /// Resizes window and swap chain to the current content.
    fn fit(&mut self) -> Result<()> {
        let (w, h) = self.px();
        if self.panel.size() != (w as u32, h as u32) {
            self.panel.resize(w as u32, h as u32)?;
            // SAFETY: own window.
            unsafe { SetWindowPos(self.hwnd, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE)? };
            self.panel.moved()?;
        }
        Ok(())
    }

    fn draw(&mut self) {
        if !self.visible {
            return;
        }
        if self.fit().and_then(|()| self.paint()).is_err() {
            // Device removed: rebuild once, otherwise give up cleanly.
            if self.rebuild().and_then(|()| self.paint()).is_err() {
                // SAFETY: ends our loop.
                unsafe { PostQuitMessage(2) };
            }
        }
    }

    fn rebuild(&mut self) -> Result<()> {
        let (w, h) = self.px();
        self.bitmaps.clear();
        self.panel.recreate(w as u32, h as u32)
    }

    fn paint(&mut self) -> Result<()> {
        let pal = self.look.on_glass(self.panel.backdrop_dark());
        self.panel.set_palette(pal);
        let (look, scale) = (self.look.clone(), self.scale);
        let m = metrics::SHADOW_MARGIN as f32 / scale;
        let (hits, sel, edit) = (&self.hits, self.sel, &self.edit);
        let (text, bitmaps, icons) = (&mut self.text, &mut self.bitmaps, &self.icons);
        let blank = edit.text.trim().is_empty();
        let pending = !self.arrived.iter().all(|a| *a);
        let foot = footer(hits.get(sel), &self.engine, &self.hotkey);
        self.panel.render(|dc| {
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::scale(scale, scale)) };
            let mut c = Canvas { dc, text };
            c.label(1, Font::Glyph, "\u{E721}", rect(m + 20.0, m, 30.0, FIELD), pal.text)?;
            let area = rect(m + 56.0, m, WIDTH - 76.0, FIELD);
            // SAFETY: balanced clip.
            unsafe { dc.PushAxisAlignedClip(&area, D2D1_ANTIALIAS_MODE_ALIASED) };
            let l = c.text.layout(2, Font::Search, &edit.text, 10_000.0, FIELD)?;
            let caret = ui::hit_x(&l, &edit.text, edit.caret)?;
            let scroll = (caret - (WIDTH - 90.0)).max(0.0);
            let (a, b) = edit.selection();
            if a != b {
                let (xa, xb) = (ui::hit_x(&l, &edit.text, a)?, ui::hit_x(&l, &edit.text, b)?);
                c.rrect(rect(area.left + xa - scroll, m + 16.0, xb - xa, 32.0), 3.0, look.accent, 0.35)?;
            }
            if let Some((a, b)) = edit.composing() {
                let (xa, xb) = (ui::hit_x(&l, &edit.text, a)?, ui::hit_x(&l, &edit.text, b)?);
                c.rrect(rect(area.left + xa - scroll, m + 46.0, xb - xa, 1.0), 0.0, pal.text, 1.0)?;
            }
            if edit.text.is_empty() {
                c.label(3, Font::Search, t("Search"), area, pal.text)?;
            }
            let br = c.brush(pal.text, 1.0)?;
            // SAFETY: as above.
            unsafe {
                dc.DrawTextLayout(ui::point(area.left - scroll, m), &l, &br, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT);
                dc.PopAxisAlignedClip();
            }
            c.rrect(rect(area.left + caret - scroll, m + 18.0, 1.5, 28.0), 0.0, look.accent, 1.0)?;
            if blank {
                return reset(dc);
            }
            let mut y = m + FIELD;
            c.rrect(rect(m + 16.0, y - 1.0, WIDTH - 32.0, 1.0), 0.0, pal.text, 0.15)?;
            y += 4.0;
            if hits.is_empty() {
                let s = if pending { t("Searching…") } else { t("No results") };
                c.label(4, Font::Body, s, rect(m + 20.0, y, WIDTH - 40.0, ROW), pal.text)?;
            }
            let first = (sel + 1).saturating_sub(ROWS);
            for (i, h) in hits.iter().enumerate().skip(first).take(ROWS) {
                let on = i == sel;
                let fg = if on { look.on_accent } else { pal.text };
                if on {
                    let r = rect(m + 8.0, y + 2.0, WIDTH - 16.0, ROW - 4.0);
                    c.rrect(r, metrics::RADIUS_CONTROL, look.accent, 1.0)?;
                }
                icon(&mut c, bitmaps, icons, h, i, rect(m + 20.0, y + 8.0, 32.0, 32.0), fg)?;
                let slot = 100 + (i - first) as u64 * 2;
                c.label(slot, Font::Title, &h.title, rect(m + 64.0, y + 5.0, WIDTH - 90.0, 20.0), fg)?;
                c.label(slot + 1, Font::Small, &h.subtitle, rect(m + 64.0, y + 24.0, WIDTH - 90.0, 18.0), fg)?;
                y += ROW;
            }
            if hits.is_empty() {
                y += ROW;
            }
            c.label(5, Font::Small, &foot, rect(m + 20.0, y + 2.0, WIDTH - 40.0, FOOT), pal.text)?;
            reset(dc)
        })
    }

    /// Opens with a text, as if it had been typed.
    fn ask(&mut self, q: &str) {
        if !self.visible {
            self.show(qpc());
        }
        self.edit.select_all();
        self.edit.insert(q);
        self.changed();
    }
    fn changed(&mut self) {
        self.pending = None;
        self.generation = self.engine.query(&self.edit.text);
        self.waiting_first = true;
        self.arrived = [false, !self.system_enabled()];
        self.parts = Default::default();
        if self.edit.text.trim().is_empty() {
            self.hits.clear();
            self.sel = 0;
            self.engine.cancel();
            self.generation = 0;
        }
        self.a11y.set_value(&self.edit.text);
        self.draw();
    }

    fn system_enabled(&self) -> bool {
        self.engine.windows_search_enabled()
    }

    /// Starts a file search for another window, which gets the results with WM_COPYDATA.
    fn find_files(&mut self, q: &str, to: isize) {
        let g = self.engine.query_files(q);
        self.remote = Some(Remote {
            generation: g,
            to,
            text: q.into(),
            parts: Default::default(),
            arrived: [false, !self.system_enabled()],
        });
    }
    fn answer(&self, r: &Remote) {
        let all = search_engine::merge(&r.parts, 300);
        let hits: Vec<(bool, &str)> = all
            .iter()
            .filter(|h| matches!(h.kind, Kind::File | Kind::Folder))
            .map(|h| (h.kind == Kind::Folder, h.target.as_str()))
            .collect();
        let body = serde_json::json!({ "q": r.text, "done": r.arrived.iter().all(|x| *x), "hits": hits }).to_string();
        let b = body.as_bytes();
        let c = COPYDATASTRUCT { dwData: FOUND, cbData: b.len() as u32, lpData: b.as_ptr() as *mut _ };
        // SAFETY: data lives for the synchronous call; a hung receiver times out.
        unsafe {
            SendMessageTimeoutW(
                HWND(r.to as _),
                WM_COPYDATA,
                WPARAM(self.hwnd.0 as usize),
                LPARAM(&raw const c as isize),
                SMTO_ABORTIFHUNG,
                1000,
                None,
            );
        }
    }

    fn on_replies(&mut self) {
        let mut dirty = false;
        while let Ok(r) = self.replies.try_recv() {
            if let Some(rm) = &mut self.remote
                && rm.generation == r.generation
            {
                let k = usize::from(r.part == Part::System);
                rm.parts[k] = r.hits;
                rm.arrived[k] = true;
                if let Some(rm) = self.remote.take() {
                    self.answer(&rm);
                    if !rm.arrived.iter().all(|x| *x) {
                        self.remote = Some(rm);
                    }
                }
                continue;
            }
            if r.generation != self.generation {
                continue;
            }
            let k = usize::from(r.part == Part::System);
            if self.waiting_first {
                self.waiting_first = false;
                self.stats.first_result_ms.push(r.latency_ms);
            }
            self.parts[k] = r.hits;
            self.arrived[k] = true;
            if self.arrived.iter().all(|x| *x) {
                self.stats.complete_ms.push(r.latency_ms);
            }
            dirty = true;
        }
        if !dirty {
            return;
        }
        // Keep the selected item selected when late results are merged in.
        let keep = (self.sel > 0).then(|| self.hits.get(self.sel).map(|h| h.target.clone())).flatten();
        self.hits = search_engine::merge(&self.parts, 40);
        self.shown = self.generation;
        self.sel = keep.and_then(|t| self.hits.iter().position(|h| h.target == t)).unwrap_or(0);
        self.announce();
        self.draw();
        // Enter pressed while this query was still on its way.
        let done = self.arrived.iter().all(|x| *x);
        if let Some(a) = self.pending.take() {
            if !self.hits.is_empty() {
                self.act(a);
            } else if !done {
                self.pending = Some(a);
            }
        }
    }

    fn announce(&self) {
        match self.hits.get(self.sel) {
            Some(h) => {
                self.a11y.announce(&format!("{}, {}, {} of {}", h.title, h.subtitle, self.sel + 1, self.hits.len()))
            }
            None if !self.edit.text.trim().is_empty() => self.a11y.announce(t("No results")),
            None => {}
        }
    }

    fn select(&mut self, d: isize) {
        if !self.hits.is_empty() {
            self.sel = (self.sel as isize + d).clamp(0, self.hits.len() as isize - 1) as usize;
            self.announce();
            self.draw();
        }
    }

    fn act(&mut self, a: Action) {
        // The list on screen belongs to an older text: wait for the answer to this one.
        if self.shown != self.generation && !self.edit.text.trim().is_empty() {
            self.pending = Some(a);
            return;
        }
        let Some(h) = self.hits.get(self.sel).cloned() else { return };
        let is_file = matches!(h.kind, Kind::File | Kind::Folder);
        match h.kind {
            Kind::Calc => copy(self.hwnd, &h.target),
            _ if a != Action::Open && !is_file => return,
            _ => shell::run(a, h.target.clone()),
        }
        if h.kind != Kind::Calc {
            self.engine.used(&h.target);
        }
        self.hide();
    }

    fn show(&mut self, t0: f64) {
        self.restyle();
        self.edit = Edit::default();
        self.hits.clear();
        self.sel = 0;
        self.a11y.set_value("");
        self.visible = true;
        // SAFETY: plain query.
        self.before = unsafe { GetForegroundWindow() }.0 as isize;
        self.snip = Some(ui::snip::Watch::new(self.hwnd, WM_SNIP));
        // SAFETY: own window; monitor of the foreground window.
        unsafe {
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY), &mut mi);
            let r = mi.rcWork;
            let (w, h) = self.px();
            let (x, y) = ((r.left + r.right - w) / 2, r.top + (r.bottom - r.top) / 5);
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
            let _ = self.panel.moved();
            self.panel.resume(std::time::Duration::from_millis(150));
            self.draw();
            self.panel.reveal();
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.hwnd));
            // Forget clicks from before; the low bit reports "since the last call".
            for k in [VK_LBUTTON, VK_RBUTTON] {
                let _ = GetAsyncKeyState(k.0 as i32);
            }
            let _ = SetTimer(Some(self.hwnd), T_OUTSIDE, 60, None);
        }
        self.panel.wait_frame();
        self.stats.activation_ms.push(ms_since(t0));
        self.shown_at = qpc();
        self.a11y.announce("Vitrine Search");
    }

    fn restyle(&mut self) {
        self.look = Look::current();
        self.panel.restyle(self.look.params(Role::Text), self.look.palette);
        self.panel.set_shape(self.look.ap.radius.clamp(12.0, FIELD / 2.0) * self.scale, metrics::SHADOW_SIGMA);
        self.panel.set_paused(!self.visible);
    }

    /// Closes when a mouse button went down outside the panel.
    fn outside(&mut self) {
        // SAFETY: plain queries.
        let away = unsafe {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let clicked = [VK_LBUTTON, VK_RBUTTON].iter().any(|k| GetAsyncKeyState(k.0 as i32) as u16 & 0x8001 != 0);
            let at = WindowFromPoint(p);
            (clicked && at != self.hwnd).then(|| GetWindowLongPtrW(GetAncestor(at, GA_ROOT), GWL_EXSTYLE) as u32)
        };
        match away {
            // A click on the Dock or the menu bar takes no focus, so it goes back to where it was.
            Some(ex) if ex & WS_EX_NOACTIVATE.0 != 0 => self.hide(),
            Some(_) => self.close(),
            None => {}
        }
    }

    /// Closes and returns the focus to where it was.
    fn hide(&mut self) {
        self.close();
        // SAFETY: plain queries; a vanished window only fails.
        unsafe {
            if GetForegroundWindow() == self.hwnd {
                let _ = SetForegroundWindow(HWND(self.before as _));
            }
        }
    }
    /// Closes without touching the focus: another window is just taking it.
    fn close(&mut self) {
        self.visible = false;
        self.hidden_at = qpc();
        self.snip = None;
        self.engine.cancel();
        self.generation = 0;
        self.panel.set_paused(true);
        self.bitmaps.retain(|_, b| b.is_some());
        if self.bitmaps.len() > 200 {
            self.bitmaps.clear();
        }
        // SAFETY: own window.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_OUTSIDE);
            self.panel.park();
            self.panel.expose(false);
            self.panel.set_paused(true);
        }
    }

    fn key(&mut self, w: WPARAM) -> bool {
        let (k, ctrl, shift, alt) = ui::key(w);
        let before = self.edit.text.clone();
        match VIRTUAL_KEY(k) {
            VK_ESCAPE if !self.edit.text.is_empty() => {
                self.edit = Edit::default();
            }
            VK_ESCAPE => self.hide(),
            VK_RETURN if alt => self.act(Action::Properties),
            VK_RETURN if ctrl => self.act(Action::Reveal),
            VK_RETURN => self.act(Action::Open),
            VK_DOWN => self.select(1),
            VK_UP => self.select(-1),
            VK_NEXT => self.select(ROWS as isize),
            VK_PRIOR => self.select(-(ROWS as isize)),
            VK_LEFT => self.edit.left(shift),
            VK_RIGHT => self.edit.right(shift),
            VK_HOME => self.edit.home(shift),
            VK_END => self.edit.end(shift),
            VK_BACK => self.edit.backspace(ctrl),
            VK_DELETE => self.edit.delete(),
            VK_A if ctrl => self.edit.select_all(),
            VK_V if ctrl => {
                if let Some(t) = paste(self.hwnd) {
                    self.edit.insert(&t);
                }
            }
            VK_X if ctrl => {
                copy(self.hwnd, self.edit.selected());
                if !self.edit.selected().is_empty() {
                    self.edit.delete();
                }
            }
            VK_C if ctrl => {
                let s = self.edit.selected();
                let t = if s.is_empty() { self.hits.get(self.sel).map(|h| h.target.as_str()) } else { Some(s) };
                if let Some(t) = t {
                    copy(self.hwnd, t);
                }
            }
            // SAFETY: ends our loop.
            VK_Q if ctrl => unsafe { PostQuitMessage(0) },
            _ => return false,
        }
        if self.edit.text != before {
            self.changed()
        } else {
            self.draw()
        }
        true
    }

    fn row_at(&self, l: LPARAM) -> Option<usize> {
        let y = ((l.0 >> 16) as i16 as f32 - metrics::SHADOW_MARGIN as f32) / self.scale - FIELD - 4.0;
        let first = (self.sel + 1).saturating_sub(ROWS);
        let i = first + (y / ROW).floor().max(0.0) as usize;
        (y >= 0.0 && (y / ROW) < ROWS as f32 && i < self.hits.len()).then_some(i)
    }
}

fn reset(dc: &ID2D1DeviceContext) -> Result<()> {
    // SAFETY: inside BeginDraw/EndDraw.
    unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::identity()) };
    Ok(())
}

fn footer(h: Option<&Hit>, e: &Engine, hotkey: &str) -> String {
    let st = e.status();
    let mut s = match h.map(|h| h.kind) {
        Some(Kind::Calc) => t("Enter: copy result").to_string(),
        Some(Kind::File | Kind::Folder) => {
            t("Enter: open   Ctrl+Enter: show in folder   Alt+Enter: properties   Ctrl+C: copy path").into()
        }
        Some(_) => t("Enter: open").into(),
        None => fill("{} to toggle", &[&hotkey]),
    };
    if st.building {
        s += t("   •   Indexing…");
    }
    if st.windows_search_error.is_some() {
        s += t("   •   Windows Search unavailable");
    }
    s
}

#[allow(clippy::too_many_arguments)]
fn icon(
    c: &mut Canvas,
    cache: &mut HashMap<String, Option<ID2D1Bitmap1>>,
    icons: &shell::Icons,
    h: &Hit,
    i: usize,
    r: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F,
    fg: ui::Rgb,
) -> Result<()> {
    let glyph = match h.kind {
        Kind::Calc => "\u{E8EF}",
        Kind::Setting => "\u{E713}",
        Kind::Folder => "\u{E8B7}",
        Kind::App => "\u{E71D}",
        Kind::File => "\u{E8A5}",
    };
    if !matches!(h.kind, Kind::Calc | Kind::Setting) {
        match cache.get(&h.target) {
            Some(Some(b)) => {
                // SAFETY: inside BeginDraw/EndDraw.
                unsafe { c.dc.DrawBitmap(b, Some(&r), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None) };
                return Ok(());
            }
            Some(None) => {}
            None if icons.request(&h.target) => {
                cache.insert(h.target.clone(), None);
            }
            None => {}
        }
    }
    c.label(200 + i as u64, Font::Glyph, glyph, rect(r.left + 7.0, r.top, 30.0, 32.0), fg)?;
    Ok(())
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_HOTKEY | WM_TOGGLE => {
            let t0 = qpc();
            with(|a| {
                if a.visible {
                    a.hide()
                } else if m == WM_HOTKEY || t0 - a.hidden_at > 0.4 {
                    // Otherwise the click on our own button has just closed it; do not reopen.
                    a.show(t0)
                }
            });
        }
        // The overlay closes us right after the picture; showing again sets the exclusion afresh.
        WM_SNIP => {
            with(|a| a.panel.expose(true));
        }
        WM_TIMER if w.0 == T_OUTSIDE => {
            with(App::outside);
        }
        WM_BG => {
            with(|a| {
                if a.panel.on_background(w.0).unwrap_or(true) {
                    a.draw()
                }
            });
        }
        WM_REPLY => {
            with(App::on_replies);
        }
        WM_ICON => {
            with(|a| {
                let mut new = HashSet::new();
                while let Ok(i) = a.icon_rx.try_recv() {
                    if let Ok(b) = ui::bitmap(a.panel.d2d(), &i.px, i.size, i.size) {
                        new.insert(i.target.clone());
                        a.bitmaps.insert(i.target, Some(b));
                    }
                }
                if a.hits.iter().any(|x| new.contains(&x.target)) {
                    a.draw();
                }
            });
        }
        // We draw the composition ourselves, inline.
        WM_IME_SETCONTEXT => {
            // SAFETY: forwarding with the composition-window bit cleared.
            return unsafe { DefWindowProcW(h, m, w, LPARAM(l.0 & !0x8000_0000)) };
        }
        WM_IME_STARTCOMPOSITION => {}
        WM_IME_COMPOSITION | WM_IME_ENDCOMPOSITION => {
            with(|a| if ui::ime::apply(h, m, l, &mut a.edit) { a.changed() } else { a.draw() });
        }
        WM_CHAR => {
            with(|a| {
                if let Some(c) = a.utf16.push(w.0 as u16)
                    && !c.is_control()
                {
                    a.edit.insert(c.encode_utf8(&mut [0; 4]));
                    a.changed();
                }
            });
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let handled = with(|a| a.key(w)).unwrap_or(false);
            if !handled && m == WM_SYSKEYDOWN {
                // SAFETY: keeps Alt+F4 and similar working.
                return unsafe { DefWindowProcW(h, m, w, l) };
            }
        }
        // Releasing Alt after the hotkey must not enter menu mode.
        WM_SYSCOMMAND if w.0 & 0xFFF0 == SC_KEYMENU as usize => {}
        WM_ACTIVATE if w.0 & 0xFFFF == WA_INACTIVE as usize => {
            with(|a| {
                if a.visible {
                    a.close()
                }
            });
        }
        WM_MOUSEMOVE => {
            with(|a| {
                if let Some(i) = a.row_at(l)
                    && i != a.sel
                    && ms_since(a.shown_at) > 300.0
                {
                    a.sel = i;
                    a.draw();
                }
            });
        }
        WM_LBUTTONUP => {
            with(|a| {
                if let Some(i) = a.row_at(l) {
                    a.sel = i;
                    a.act(Action::Open);
                }
            });
        }
        WM_MOUSEWHEEL => {
            with(|a| a.select(if (w.0 >> 16) as i16 > 0 { -1 } else { 1 }));
        }
        WM_GETOBJECT => {
            if let Some(Some(r)) = with(|a| a.a11y.get_object(h, w, l)) {
                return r;
            }
            // SAFETY: forwarding.
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            with(|a| {
                a.scale = ui::dpi(h) as f32 / 96.0;
                a.panel.reset_background();
                a.panel.set_paused(!a.visible);
                a.draw();
            });
        }
        WM_COPYDATA => {
            // SAFETY: the sender's data is valid for the duration of the message; length checked.
            let text = unsafe {
                let c = &*(l.0 as *const COPYDATASTRUCT);
                (c.dwData == QUERY && c.cbData <= 4096 && !c.lpData.is_null()).then(|| {
                    let s = std::slice::from_raw_parts(c.lpData as *const u16, c.cbData as usize / 2);
                    platform_windows::from_wide(s)
                })
            };
            if let Some(q) = text {
                with(|a| a.ask(&q));
                return LRESULT(1);
            }
            // SAFETY: as above.
            let files = unsafe {
                let c = &*(l.0 as *const COPYDATASTRUCT);
                (c.dwData == FILES && c.cbData <= 4096 && !c.lpData.is_null()).then(|| {
                    let s = std::slice::from_raw_parts(c.lpData as *const u16, c.cbData as usize / 2);
                    platform_windows::from_wide(s)
                })
            };
            if let Some(q) = files {
                with(|a| a.find_files(&q, w.0 as isize));
                return LRESULT(1);
            }
        }
        // Lock = 7, unlock = 8.
        WM_WTSSESSION_CHANGE if w.0 == 7 => {
            with(App::hide);
        }
        _ if m == ui::appearance::changed() => {
            with(App::restyle);
        }
        // SAFETY: ends our loop.
        WM_CLOSE => unsafe { PostQuitMessage(0) },
        // SAFETY: ends our loop; FALSE means the shutdown was cancelled.
        WM_ENDSESSION if w.0 != 0 => unsafe { PostQuitMessage(0) },
        // SAFETY: forwarding.
        _ => return unsafe { DefWindowProcW(h, m, w, l) },
    }
    LRESULT(0)
}

fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let opt = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let has = |k: &str| args.iter().any(|a| a == k);
    // SAFETY: window and all COM objects live on this thread.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mutex = Handle(CreateMutexW(None, false, w!("Local\\VitrineSearch"))?);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let other = FindWindowW(CLASS, None)?;
            let mut pid = 0;
            GetWindowThreadProcessId(other, Some(&mut pid));
            let _ = AllowSetForegroundWindow(pid);
            if let Some(q) = opt("--query") {
                let s = platform_windows::wide(&q);
                let c = COPYDATASTRUCT { dwData: QUERY, cbData: (s.len() * 2) as u32, lpData: s.as_ptr() as *mut _ };
                let (f, l) = (SMTO_ABORTIFHUNG, LPARAM(&raw const c as isize));
                SendMessageTimeoutW(other, WM_COPYDATA, WPARAM(0), l, f, 2000, None);
                return Ok(());
            }
            PostMessageW(Some(other), if has("--quit") { WM_CLOSE } else { WM_TOGGLE }, WPARAM(0), LPARAM(0))?;
            return Ok(());
        }
        if has("--quit") {
            return Ok(());
        }
        // The graphics device takes longest to make: it starts now, alongside the rest.
        glass_engine::Gpu::prewarm();
        let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
        let dir: PathBuf = match opt("--data") {
            Some(d) => d.into(),
            None => ui::appearance::data_dir(),
        };
        std::fs::create_dir_all(&dir)?;
        let file = dir.join("search.json");
        // A damaged settings file falls back to defaults; the bad copy is kept for inspection.
        let mut set: Settings = match std::fs::read(&file).map(|b| serde_json::from_slice(&b)) {
            Ok(Ok(s)) => s,
            Ok(Err(_)) => {
                let _ = std::fs::rename(&file, dir.join("search.json.bad"));
                Settings::default()
            }
            Err(_) => Settings::default(),
        };
        if !file.exists() {
            std::fs::write(&file, serde_json::to_string_pretty(&set)?)?;
        }
        if has("--safe") {
            set.engine.use_windows_search = false;
        }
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
        let hwnd =
            CreateWindowExW(ex, CLASS, w!("Vitrine Search"), WS_POPUP, 0, 0, 100, 100, None, None, Some(inst), None)?;
        let scale = ui::dpi(hwnd) as f32 / 96.0;
        let look = Look::current();
        let m = 2 * metrics::SHADOW_MARGIN;
        let (pw, ph) = ((WIDTH * scale) as i32 + m, (FIELD * scale) as i32 + m);
        SetWindowPos(hwnd, None, 0, 0, pw, ph, SWP_NOZORDER | SWP_NOACTIVATE)?;
        let panel = Panel::new(hwnd, pw as u32, ph as u32, look.params(Role::Text), look.palette, WM_BG)?;
        panel.set_paused(true);
        panel.prepare();
        let raw = hwnd.0 as isize;
        let post = move |msg| {
            // SAFETY: posting to a dead window only fails.
            let _ = PostMessageW(Some(HWND(raw as _)), msg, WPARAM(0), LPARAM(0));
        };
        let (tx, replies) = channel();
        let tx = std::sync::Mutex::new(tx);
        let engine = Engine::start(set.engine.clone(), &dir, move |r| {
            if tx.lock().is_ok_and(|t| t.send(r).is_ok()) {
                post(WM_REPLY);
            }
        })?;
        let (itx, icon_rx) = channel();
        let icons = shell::Icons::start((32.0 * scale) as i32, move |i| {
            if itx.send(i).is_ok() {
                post(WM_ICON);
            }
        });
        let hotkey = set
            .hotkeys
            .iter()
            .find(|k| parse_hotkey(k).is_some_and(|(m, v)| RegisterHotKey(Some(hwnd), 1, m, v).is_ok()))
            .cloned();
        // Settings shows the shortcut that really works, which may be a fallback.
        let _ = std::fs::write(dir.join("search.active"), hotkey.clone().unwrap_or_default());
        if hotkey.is_none() {
            MessageBoxW(
                None,
                w!(
                    "None of the configured hotkeys could be registered. Edit search.json, or run search.exe again to open the panel."
                ),
                w!("Vitrine Search"),
                MB_ICONWARNING,
            );
        }
        let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        APP.set(Some(App {
            hwnd,
            panel,
            look,
            text: Text::new()?,
            scale,
            edit: Edit::default(),
            utf16: Utf16::default(),
            engine,
            replies,
            icons,
            icon_rx,
            bitmaps: HashMap::new(),
            generation: 0,
            parts: Default::default(),
            arrived: [true; 2],
            waiting_first: false,
            hits: vec![],
            sel: 0,
            visible: false,
            a11y: a11y::A11y::new(hwnd),
            hotkey: hotkey.unwrap_or_else(|| "search.exe".into()),
            stats: Stats::default(),
            shown_at: 0.0,
            hidden_at: f64::MIN,
            before: 0,
            snip: None,
            shown: 0,
            pending: None,
            remote: None,
        }));
        match opt("--query") {
            Some(q) => {
                with(|a| a.ask(&q));
            }
            None if has("--show") => {
                let _ = PostMessageW(Some(hwnd), WM_TOGGLE, WPARAM(0), LPARAM(0));
            }
            None => {}
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnregisterHotKey(Some(hwnd), 1);
        if let Some(a) = APP.take() {
            if let Some(p) = opt("--stats") {
                std::fs::write(p, serde_json::to_string(&a.stats)?)?;
            }
            drop(a);
        }
        let _ = DestroyWindow(hwnd);
        drop(mutex);
        if msg.wParam.0 == 2 { Err("graphics device lost".into()) } else { Ok(()) }
    }
}

fn main() {
    platform_windows::log::start("search", ui::appearance::data_dir());
    if let Err(e) = run() {
        platform_windows::log::fail(&e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hotkeys() {
        assert_eq!(parse_hotkey("Alt+Space").map(|k| k.1), Some(VK_SPACE.0 as u32));
        assert_eq!(parse_hotkey("ctrl + shift + k").map(|k| k.1), Some('K' as u32));
        assert_eq!(parse_hotkey("win+f12").map(|k| k.1), Some(VK_F12.0 as u32));
        for bad in ["space", "", "alt", "alt+f99", "alt+foo"] {
            assert!(parse_hotkey(bad).is_none(), "{bad}");
        }
    }
    #[test]
    fn settings_tolerate_missing_fields() {
        let s: Settings = serde_json::from_str("{\"hotkeys\":[\"win+f2\"],\"unknown\":1}").unwrap();
        assert!(s.engine.history && s.hotkeys == ["win+f2"]);
    }
}
