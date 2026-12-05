#![windows_subsystem = "windows"]
//! Settings. Changes are saved at once and every running app follows live.
mod model;
mod preview;

use glass_engine::Frame;
use glass_engine::panel::Panel;
use model::{Kind, Page, SWATCHES, pages};
use platform_windows::{ComApartment, Handle, wide};
use std::cell::RefCell;
use std::time::Instant;
use theme::Appearance;
use ui::chrome::{self, BAR, CORNER, INSET, Ink};
use ui::edit::{Edit, Utf16};
use ui::lang::t;
use ui::uia::{self, Act, Info};
use ui::{Canvas, Font, Look, Text, rect};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED;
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
const WM_MENU: u32 = WM_APP + 2;
const WM_ACT: u32 = WM_APP + 3;
/// From UI Automation: the slider row lParam (its code) set to wParam percent.
const WM_UIA_SET: u32 = WM_APP + 4;
const SIZE: (f32, f32) = (860.0, 680.0);
const SIDE: f32 = 216.0;
const PLACE: f32 = 36.0;
const PREVIEW: f32 = 150.0;
/// Widest column that stays comfortable to read.
const WIDE: f32 = 620.0;

const WM_SNIP: u32 = WM_APP + 5;
const T_SNIP: usize = 1;

/// A row on screen: page, group, index.
type Id = (usize, usize, usize);

enum Item {
    Preview,
    Title(String),
    /// First and last of its group.
    Row(Id, bool, bool),
    Note(&'static str),
}

struct App {
    /// Rows changed since the last save, with their values.
    changes: Vec<(Id, f32)>,
    hwnd: HWND,
    panel: Option<Panel>,
    look: Look,
    ap: Appearance,
    text: Text,
    scale: f32,
    px: (u32, u32),
    page: usize,
    focus: Option<Id>,
    hot: Option<Id>,
    hot_place: Option<usize>,
    hot_light: bool,
    scroll: f32,
    edit: Edit,
    utf16: Utf16,
    searching: bool,
    drag: Option<Id>,
    /// Row whose menu is to be opened, with the anchor in client pixels.
    menu: Option<(Id, POINT)>,
    saved: Instant,
    unsaved: bool,
    error: String,
    access: uia::List,
    _snip: ui::snip::Watch,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });
fn with<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

fn inside(r: &D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// Width of a row's control.
fn width(k: &Kind) -> f32 {
    match k {
        Kind::Slider { .. } => 250.0,
        Kind::Segments(o) => {
            (o.iter().map(|s| s.chars().count()).max().unwrap_or(4) as f32 * 6.4 + 22.0).max(64.0) * o.len() as f32
        }
        Kind::Menu(_) => 190.0,
        Kind::Toggle => 42.0,
        Kind::Swatches => SWATCHES.len() as f32 * 32.0 - 8.0,
        Kind::Button(_) => 116.0,
        Kind::Keys(_) | Kind::Text(_) => 170.0,
    }
}

fn remembered() -> usize {
    let f = std::fs::read_to_string(ui::appearance::data_dir().join("settings.page")).unwrap_or_default();
    pages().iter().position(|p| p.name == f.trim()).unwrap_or(0)
}

impl App {
    fn dirty(&self) {
        // SAFETY: own window.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
    /// Visible window, without the shadow border.
    fn size(&self) -> (f32, f32) {
        (self.px.0 as f32 / self.scale - 2.0 * INSET, self.px.1 as f32 / self.scale - INSET)
    }
    fn local(&self, l: LPARAM) -> (f32, f32) {
        let (x, y) = ((l.0 & 0xFFFF) as i16 as f32, (l.0 >> 16 & 0xFFFF) as i16 as f32);
        (x / self.scale - INSET, y / self.scale)
    }
    fn place(&mut self) {
        let k = self.scale;
        let (w, h) = self.size();
        let bg = chrome::background(self.look.dark);
        if let Some(p) = &mut self.panel {
            let far = 60.0;
            p.set_rect([(INSET - far) * k, -far * k, (SIDE + far) * k, (h + 2.0 * far) * k], 0.0);
            p.set_shape(0.0, 0.8);
            p.set_solid(Some(bg));
            p.set_frame(Some(Frame {
                rect: [INSET * k, 0.0, w * k, h * k],
                radius: CORNER * k,
                sigma: 4.0 * k,
                alpha: 0.30,
            }));
        }
    }
    fn restyle(&mut self) {
        self.look = Look::current();
        let p = chrome::sidebar(&self.look);
        if let Some(panel) = &mut self.panel {
            panel.restyle(p, self.look.palette);
        }
        self.place();
        self.dirty();
    }

    /// What the content column shows, top to bottom: (item, y, height).
    fn items(&self, all: &[Page]) -> Vec<(Item, f32, f32)> {
        let mut out = vec![];
        let mut y = 8.0;
        let mut put = |i: Item, h: f32, gap: f32| {
            out.push((i, y, h));
            y += h + gap;
        };
        let q = search_key(&self.edit.text);
        for (pi, p) in all.iter().enumerate() {
            if q.is_empty() && pi != self.page {
                continue;
            }
            if q.is_empty() && p.preview {
                put(Item::Preview, PREVIEW, 18.0);
            }
            for (gi, g) in p.groups.iter().enumerate() {
                let rows: Vec<usize> = (0..g.rows.len())
                    .filter(|i| {
                        let r = &g.rows[*i];
                        q.is_empty()
                            || [p.name, g.title, r.label, r.help]
                                .iter()
                                .any(|s| search_key(s).contains(&q) || search_key(t(s)).contains(&q))
                    })
                    .collect();
                if rows.is_empty() {
                    continue;
                }
                let title = match (q.is_empty(), g.title.is_empty()) {
                    (true, _) => t(g.title).to_string(),
                    (_, true) => t(p.name).to_string(),
                    _ => format!("{}  ›  {}", t(p.name), t(g.title)),
                };
                if !title.is_empty() {
                    put(Item::Title(title), 26.0, 2.0);
                }
                let n = rows.len();
                for (k, ri) in rows.into_iter().enumerate() {
                    let tall = !g.rows[ri].help.is_empty();
                    put(Item::Row((pi, gi, ri), k == 0, k + 1 == n), if tall { 56.0 } else { 46.0 }, 0.0);
                }
                put(Item::Title(String::new()), 0.0, 18.0);
            }
        }
        if out.is_empty() {
            out.push((Item::Note(t("No settings found")), 60.0, 40.0));
        }
        out
    }
    /// Left edge and width of the content column.
    fn column(&self) -> (f32, f32) {
        let w = self.size().0 - SIDE;
        let cw = (w - 48.0).min(WIDE);
        (SIDE + (w - cw) / 2.0, cw)
    }
    fn max_scroll(&self, all: &[Page]) -> f32 {
        let end = self.items(all).last().map_or(0.0, |i| i.1 + i.2 + 10.0);
        (end - (self.size().1 - BAR)).max(0.0)
    }
    fn scroll_by(&mut self, d: f32) {
        let m = self.max_scroll(&pages());
        self.scroll = (self.scroll + d).clamp(0.0, m);
        self.dirty();
    }
    /// Screen rectangles of the visible rows.
    fn rows(&self, all: &[Page]) -> Vec<(Id, D2D_RECT_F)> {
        let (x, w) = self.column();
        self.items(all)
            .into_iter()
            .filter_map(|(i, y, h)| match i {
                Item::Row(id, ..) => Some((id, rect(x, BAR + y - self.scroll, w, h))),
                _ => None,
            })
            .collect()
    }
    fn row_at(&self, all: &[Page], x: f32, y: f32) -> Option<(Id, D2D_RECT_F)> {
        if y < BAR || x < SIDE {
            return None;
        }
        self.rows(all).into_iter().find(|r| inside(&r.1, x, y))
    }
    fn control(r: &D2D_RECT_F, k: &Kind) -> D2D_RECT_F {
        let w = width(k);
        rect(r.right - 16.0 - w, r.top, w, r.bottom - r.top)
    }
    fn place_at(&self, x: f32, y: f32) -> Option<usize> {
        let i = ((y - BAR - 48.0) / PLACE).floor();
        (x < SIDE && i >= 0.0 && (i as usize) < pages().len()).then_some(i as usize)
    }
    fn search_box(&self) -> D2D_RECT_F {
        rect(12.0, BAR, SIDE - 24.0, 32.0)
    }

    fn change(&mut self, id: Id, v: f32, last: bool) {
        let all = pages();
        let Some(r) = all.get(id.0).and_then(|p| p.groups.get(id.1)).and_then(|g| g.rows.get(id.2)) else { return };
        if (r.blocked)(&self.ap).is_some() {
            return;
        }
        (r.set)(&mut self.ap, v);
        self.ap = std::mem::take(&mut self.ap).sanitized();
        // Only what was changed here is written, over whatever another program changed meanwhile.
        self.changes.retain(|c| c.0 != id);
        self.changes.push((id, v));
        self.unsaved = true;
        // Live, but at most ten times per second while dragging.
        if last || self.saved.elapsed().as_millis() > 100 {
            self.save();
            self.restyle();
        }
        self.dirty();
    }
    fn save(&mut self) {
        let changes = std::mem::take(&mut self.changes);
        let all = pages();
        let r = ui::appearance::update(|a| {
            for (id, v) in &changes {
                if let Some(r) = all.get(id.0).and_then(|p| p.groups.get(id.1)).and_then(|g| g.rows.get(id.2)) {
                    (r.set)(a, *v);
                }
            }
        });
        match r {
            Ok(a) => {
                self.ap = a;
                self.error.clear();
            }
            Err(e) => self.error = e.to_string(),
        }
        self.saved = Instant::now();
        self.unsaved = false;
    }
    fn go(&mut self, page: usize) {
        self.page = page;
        self.scroll = 0.0;
        self.focus = None;
        self.searching = false;
        self.edit = Edit::default();
        // Restored the next time the window opens.
        let name = pages()[page].name;
        let _ = std::fs::write(ui::appearance::data_dir().join("settings.page"), name);
        let t = wide(&format!("{} - Vitrine Settings", t(name)));
        // SAFETY: own window.
        unsafe {
            let _ = SetWindowTextW(self.hwnd, PCWSTR(t.as_ptr()));
        }
        ui::ime::enable(self.hwnd, false);
        self.dirty();
    }

    /// What activating a row does. `x`: pointer position, when there is one.
    fn activate(&mut self, id: Id, r: &D2D_RECT_F, x: Option<f32>) {
        let all = pages();
        let row = &all[id.0].groups[id.1].rows[id.2];
        if (row.blocked)(&self.ap).is_some() {
            return;
        }
        let c = Self::control(r, &row.kind);
        let v = (row.get)(&self.ap);
        match row.kind {
            Kind::Toggle => self.change(id, 1.0 - v, true),
            Kind::Button("Reset…") => {
                self.menu = Some((id, POINT::default()));
                self.post(WM_MENU);
            }
            Kind::Button(_) if x.is_none_or(|x| x >= c.left) => self.change(id, 1.0, true),
            Kind::Segments(o) => match x {
                Some(x) if x >= c.left => {
                    let k = ((x - c.left) / ((c.right - c.left) / o.len() as f32)) as usize;
                    self.change(id, k.min(o.len() - 1) as f32, true);
                }
                Some(_) => {}
                None => self.change(id, (v + 1.0) % o.len() as f32, true),
            },
            Kind::Menu(_) => {
                let s = self.scale;
                let p = POINT { x: ((c.left + INSET) * s) as i32, y: ((c.top + c.bottom) / 2.0 * s) as i32 + 14 };
                self.menu = Some((id, p));
                self.post(WM_MENU);
            }
            Kind::Swatches => match x {
                Some(x) if x >= c.left => {
                    let k = ((x - c.left) / 32.0) as usize;
                    self.change(id, k.min(SWATCHES.len() - 1) as f32, true);
                }
                _ => {}
            },
            _ => {}
        }
    }
    fn post(&self, m: u32) {
        // SAFETY: own window; handled after the current borrow ends.
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), m, WPARAM(0), LPARAM(0));
        }
    }

    fn press(&mut self, x: f32, y: f32) {
        if let Some(b) = chrome::button_at(x, y) {
            if b != chrome::Button::Maximize {
                chrome::press(self.hwnd, b);
            }
            return;
        }
        let on_search = inside(&self.search_box(), x, y);
        if on_search != self.searching {
            self.searching = on_search;
            ui::ime::enable(self.hwnd, on_search);
        }
        if let Some(i) = self.place_at(x, y) {
            return self.go(i);
        }
        let all = pages();
        if let Some((id, r)) = self.row_at(&all, x, y) {
            self.focus = Some(id);
            let row = &all[id.0].groups[id.1].rows[id.2];
            let c = Self::control(&r, &row.kind);
            if matches!(row.kind, Kind::Slider { .. }) {
                if x >= c.left - 8.0 && (row.blocked)(&self.ap).is_none() {
                    self.drag = Some(id);
                    // SAFETY: own window.
                    unsafe { SetCapture(self.hwnd) };
                    self.slide(id, x, false);
                }
            } else {
                self.activate(id, &r, Some(x));
            }
        }
        self.dirty();
    }
    fn slide(&mut self, id: Id, x: f32, last: bool) {
        let all = pages();
        let Some((_, r)) = self.rows(&all).into_iter().find(|r| r.0 == id) else { return };
        let k = &all[id.0].groups[id.1].rows[id.2].kind;
        if let Kind::Slider { min, max, .. } = k {
            let c = Self::control(&r, k);
            let t = ((x - c.left - 8.0) / (c.right - c.left - 70.0)).clamp(0.0, 1.0);
            self.change(id, min + t * (max - min), last);
        }
    }

    fn key(&mut self, w: WPARAM) -> bool {
        let (k, ctrl, shift, alt) = ui::key(w);
        let k = VIRTUAL_KEY(k);
        if alt {
            return false;
        }
        if k == VK_F && ctrl {
            self.searching = true;
            ui::ime::enable(self.hwnd, true);
            self.dirty();
            return true;
        }
        if self.searching {
            match k {
                VK_ESCAPE => {
                    self.searching = false;
                    self.edit = Edit::default();
                    ui::ime::enable(self.hwnd, false);
                }
                VK_BACK => self.edit.backspace(ctrl),
                VK_DELETE => self.edit.delete(),
                VK_LEFT => self.edit.left(shift),
                VK_RIGHT => self.edit.right(shift),
                VK_HOME => self.edit.home(shift),
                VK_END => self.edit.end(shift),
                VK_A if ctrl => self.edit.select_all(),
                VK_DOWN | VK_TAB | VK_RETURN => {
                    self.searching = false;
                    ui::ime::enable(self.hwnd, false);
                    self.step(1);
                }
                _ => return false,
            }
            self.scroll = 0.0;
            self.dirty();
            return true;
        }
        let all = pages();
        match k {
            VK_TAB if ctrl => {
                let n = all.len();
                self.go((self.page + if shift { n - 1 } else { 1 }) % n);
            }
            VK_TAB => self.step(if shift { -1 } else { 1 }),
            VK_DOWN => self.step(1),
            VK_UP => self.step(-1),
            VK_NEXT => self.scroll_by(300.0),
            VK_PRIOR => self.scroll_by(-300.0),
            VK_ESCAPE => {
                self.edit = Edit::default();
                self.focus = None;
            }
            VK_SPACE | VK_RETURN => {
                if let Some(id) = self.focus
                    && let Some((_, r)) = self.rows(&all).into_iter().find(|r| r.0 == id)
                {
                    self.activate(id, &r, None);
                }
            }
            VK_LEFT | VK_RIGHT => {
                let Some(id) = self.focus else { return false };
                let d = if k == VK_RIGHT { 1.0 } else { -1.0 };
                let row = &all[id.0].groups[id.1].rows[id.2];
                let v = (row.get)(&self.ap);
                match row.kind {
                    Kind::Slider { min, max, .. } => {
                        self.change(id, (v + d * (max - min) / 20.0).clamp(min, max), true)
                    }
                    Kind::Segments(o) | Kind::Menu(o) => {
                        self.change(id, (v + d).clamp(0.0, o.len() as f32 - 1.0), true)
                    }
                    Kind::Toggle => self.change(id, if d > 0.0 { 1.0 } else { 0.0 }, true),
                    Kind::Swatches => self.change(id, (v + d).clamp(0.0, SWATCHES.len() as f32 - 1.0), true),
                    _ => {}
                }
            }
            _ => return false,
        }
        self.dirty();
        true
    }
    /// Moves the keyboard focus and keeps it in view.
    fn step(&mut self, d: isize) {
        let all = pages();
        let rows = self.rows(&all);
        if rows.is_empty() {
            return;
        }
        let at = self.focus.and_then(|f| rows.iter().position(|r| r.0 == f));
        let to = match at {
            Some(i) => (i as isize + d).clamp(0, rows.len() as isize - 1) as usize,
            None if d > 0 => 0,
            None => rows.len() - 1,
        };
        let (id, r) = rows[to];
        self.focus = Some(id);
        let bottom = self.size().1 - 12.0;
        if r.top < BAR + 8.0 {
            self.scroll_by(r.top - BAR - 8.0);
        } else if r.bottom > bottom {
            self.scroll_by(r.bottom - bottom);
        }
    }

    fn paint(&mut self) {
        let Some(mut panel) = self.panel.take() else { return };
        if self.draw(&mut panel).is_err() {
            let (w, h) = panel.size();
            if panel.recreate(w, h).is_ok() {
                let _ = self.draw(&mut panel);
            }
        }
        self.panel = Some(panel);
    }

    fn draw(&mut self, panel: &mut Panel) -> Result<()> {
        let all = pages();
        let ink = Ink::new(&self.look);
        panel.set_palette(self.look.palette);
        let items = self.items(&all);
        let (s, (w, h), (cx, cw)) = (self.scale, self.size(), self.column());
        let max = self.max_scroll(&all);
        self.scroll = self.scroll.clamp(0.0, max);
        // SAFETY: own window query.
        let active = unsafe { GetForegroundWindow() } == self.hwnd;
        let sb = self.search_box();
        let mut text = std::mem::replace(&mut self.text, Text::new()?);
        let me = &*self;
        let r = panel.render(|dc| {
            let m = windows_numerics::Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: INSET * s, M32: 0.0 };
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { dc.SetTransform(&m) };
            let mut c = Canvas { dc, text: &mut text };
            c.line(SIDE, 0.0, SIDE + 1.0, h, ink.fg, if ink.dark { 0.18 } else { 0.10 })?;
            chrome::lights(&mut c, me.hot_light, active, false, false, ink.dark)?;
            // Sidebar
            c.rrect(sb, 10.0, ink.fg, if me.searching { 0.10 } else { 0.06 })?;
            c.label(1, Font::Icon, "\u{E721}", rect(sb.left + 10.0, sb.top, 20.0, 32.0), ink.dim)?;
            let field = rect(sb.left + 34.0, sb.top, sb.right - sb.left - 44.0, 32.0);
            if me.searching || !me.edit.text.is_empty() {
                ui::field(&mut c, 2, &me.edit, field, ink.fg, ink.accent)?;
            } else {
                c.label(3, Font::Body, t("Search"), field, ink.dim)?;
            }
            for (i, p) in all.iter().enumerate() {
                let y = BAR + 48.0 + i as f32 * PLACE;
                let r = rect(8.0, y, SIDE - 16.0, PLACE - 4.0);
                let on = i == me.page && me.edit.text.is_empty();
                if on {
                    c.rrect(r, 8.0, ink.fg, 0.11)?;
                } else if me.hot_place == Some(i) {
                    c.rrect(r, 8.0, ink.fg, 0.055)?;
                }
                let col = p.color;
                let up = col.map(|x| x + (1.0 - x) * 0.2);
                c.tile(10 + i as u64, rect(16.0, y + 5.0, 22.0, 22.0), p.glyph, up, col)?;
                let f = if on { Font::Title } else { Font::Body };
                c.label(30 + i as u64, f, t(p.name), rect(48.0, y, SIDE - 70.0, PLACE - 4.0), ink.fg)?;
            }
            // Title
            let title = if me.edit.text.is_empty() { t(all[me.page].name) } else { t("Results") };
            c.label(50, Font::Heading, title, rect(cx, 0.0, cw, BAR), ink.fg)?;
            if !me.error.is_empty() {
                c.label(51, Font::Small, &me.error, rect(cx + 150.0, 0.0, cw - 150.0, BAR), [0.85, 0.2, 0.2])?;
            }
            // Content
            let clip = rect(SIDE + 1.0, BAR, w - SIDE - 1.0, h - BAR);
            // SAFETY: balanced clip.
            unsafe { c.dc.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED) };
            let mut r = Ok(());
            for (n, (item, y, ih)) in items.iter().enumerate() {
                let y = BAR + y - me.scroll;
                if y > h || y + ih < BAR {
                    continue;
                }
                r = r.and_then(|()| me.item(&mut c, &ink, &all, n, item, rect(cx, y, cw, *ih)));
            }
            // SAFETY: balanced even after an error.
            unsafe { c.dc.PopAxisAlignedClip() };
            r?;
            if me.scroll > 0.5 {
                c.line(SIDE + 1.0, BAR, w, BAR + 1.0, ink.fg, 0.08)?;
            }
            if max > 0.0 {
                let view = h - BAR - 12.0;
                let bh = (view * view / (view + max)).max(32.0);
                let y = BAR + 4.0 + (view - bh) * me.scroll / max;
                c.rrect(rect(w - 9.0, y, 6.0, bh), 3.0, ink.fg, 0.25)?;
            }
            // SAFETY: as above.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::identity()) };
            Ok(())
        });
        self.text = text;
        r
    }

    fn item(&self, c: &mut Canvas, ink: &Ink, all: &[Page], n: usize, item: &Item, r: D2D_RECT_F) -> Result<()> {
        let slot = 200 + n as u64 * 20;
        match item {
            Item::Preview => preview::draw(c, ink, &self.look, &self.ap, r),
            Item::Title(t) if t.is_empty() => Ok(()),
            Item::Title(t) => {
                c.label(slot, Font::SmallBold, t, rect(r.left + 4.0, r.top, r.right - r.left, 24.0), ink.dim)?;
                Ok(())
            }
            Item::Note(t) => {
                let w = c.measure(slot, Font::Heading, t)?;
                let x = (r.left + r.right - w) / 2.0;
                c.label(slot + 1, Font::Heading, t, rect(x, r.top, w + 4.0, 40.0), ink.dim)?;
                Ok(())
            }
            Item::Row(id, first, last) => self.row(c, ink, all, slot, *id, (*first, *last), r),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn row(
        &self,
        c: &mut Canvas,
        ink: &Ink,
        all: &[Page],
        slot: u64,
        id: Id,
        (first, last): (bool, bool),
        r: D2D_RECT_F,
    ) -> Result<()> {
        let row = &all[id.0].groups[id.1].rows[id.2];
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        // One card per group: only its outer corners are round.
        let card = ink.card();
        c.rrect(r, if first || last { 12.0 } else { 0.0 }, card, 1.0)?;
        if first != last {
            let (t, b) = if first { (r.bottom - 14.0, 14.0) } else { (r.top, 14.0) };
            c.rrect(rect(r.left, t, w, b), 0.0, card, 1.0)?;
        }
        if !first {
            c.line(r.left + 16.0, r.top, r.right - 16.0, r.top + 1.0, ink.fg, 0.07)?;
        }
        if self.focus == Some(id) {
            c.rrect(rect(r.left + 4.0, r.top + 4.0, w - 8.0, h - 8.0), 9.0, ink.accent, 0.10)?;
        } else if self.hot == Some(id) && !matches!(row.kind, Kind::Keys(_) | Kind::Text(_)) {
            c.rrect(rect(r.left + 4.0, r.top + 4.0, w - 8.0, h - 8.0), 9.0, ink.fg, 0.035)?;
        }
        let blocked = (row.blocked)(&self.ap);
        let (fg, a) = if blocked.is_some() { (ink.dim, 0.45) } else { (ink.fg, 1.0) };
        let cr = Self::control(&r, &row.kind);
        let lw = cr.left - r.left - 28.0;
        // A setting without effect says why instead of what it would do.
        let help = t(blocked.unwrap_or(row.help));
        let x = r.left + 16.0;
        if help.is_empty() {
            c.label(slot, Font::Body, t(row.label), rect(x, r.top, lw, h), fg)?;
        } else {
            let mid = (r.top + r.bottom) / 2.0;
            c.label(slot, Font::Body, t(row.label), rect(x, mid - 20.0, lw, 22.0), fg)?;
            c.label(slot + 1, Font::Small, help, rect(x, mid + 1.0, lw, 18.0), ink.dim)?;
        }
        self.draw_control(c, ink, slot + 2, row, cr, a, fg)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_control(
        &self,
        c: &mut Canvas,
        ink: &Ink,
        slot: u64,
        row: &model::Row,
        r: D2D_RECT_F,
        a: f32,
        fg: ui::Rgb,
    ) -> Result<()> {
        let v = (row.get)(&self.ap);
        let (w, mid) = (r.right - r.left, (r.top + r.bottom) / 2.0);
        let soft = if ink.dark { 0.14 } else { 0.08 };
        match row.kind {
            Kind::Slider { min, max, unit } => {
                let (x, sw) = (r.left + 8.0, w - 70.0);
                let k = (v - min) / (max - min);
                c.rrect(rect(x, mid - 2.5, sw, 5.0), 2.5, ink.fg, 0.16 * a)?;
                c.rrect(rect(x, mid - 2.5, (sw * k).max(5.0), 5.0), 2.5, ink.accent, a)?;
                c.rrect(rect(x + sw * k - 9.0, mid - 9.0, 18.0, 18.0), 9.0, [0.0; 3], 0.16 * a)?;
                c.rrect(rect(x + sw * k - 8.5, mid - 8.7, 17.0, 17.0), 8.5, [1.0; 3], a.max(0.75))?;
                let t = match unit {
                    "%" => format!("{:.0}%", v * 100.0),
                    "×" => format!("{v:.1}×"),
                    u => format!("{v:.0} {u}"),
                };
                let tw = c.measure(slot, Font::Small, &t)?;
                c.label(slot + 1, Font::Small, &t, rect(r.right - tw, r.top, tw + 2.0, r.bottom - r.top), ink.dim)?;
            }
            Kind::Segments(o) => {
                let sw = w / o.len() as f32;
                c.rrect(rect(r.left, mid - 15.0, w, 30.0), 9.0, ink.fg, soft * a)?;
                for (k, n) in o.iter().enumerate() {
                    let n = t(n);
                    let x = r.left + k as f32 * sw;
                    let on = v as usize == k;
                    if on {
                        let col = if ink.dark { [0.42; 3] } else { [1.0; 3] };
                        c.rrect(rect(x + 2.0, mid - 13.0, sw - 4.0, 26.0), 7.0, [0.0; 3], 0.10 * a)?;
                        c.rrect(rect(x + 2.5, mid - 13.0, sw - 5.0, 25.0), 7.0, col, a)?;
                    }
                    let f = if on { Font::SmallBold } else { Font::Small };
                    let tw = c.measure(slot + k as u64 * 2, f, n)?;
                    let tr = rect(x + (sw - tw) / 2.0, mid - 15.0, tw + 2.0, 30.0);
                    c.label(slot + 1 + k as u64 * 2, f, n, tr, fg)?;
                }
            }
            Kind::Menu(o) => {
                c.rrect(rect(r.left, mid - 15.0, w, 30.0), 9.0, ink.fg, soft * a)?;
                let t = t(o.get(v as usize).copied().unwrap_or(""));
                c.label(slot, Font::Body, t, rect(r.left + 12.0, mid - 15.0, w - 44.0, 30.0), fg)?;
                c.glyph(slot + 1, rect(r.right - 26.0, mid - 8.0, 16.0, 16.0), 0.66, "\u{E70D}", ink.dim, a)?;
            }
            Kind::Toggle => {
                let on = v > 0.5;
                let (col, k) = if on { (ink.accent, 1.0) } else { (ink.fg, 0.20) };
                c.rrect(rect(r.left, mid - 12.0, 42.0, 24.0), 12.0, col, k * a)?;
                let x = r.left + if on { 20.0 } else { 2.0 };
                c.rrect(rect(x, mid - 10.0, 20.0, 20.0), 10.0, [1.0; 3], a.max(0.8))?;
                // Not by colour alone.
                if on {
                    c.glyph(slot, rect(r.left + 5.0, mid - 6.0, 12.0, 12.0), 0.8, "\u{E73E}", ink.on_accent, a)?;
                }
            }
            Kind::Swatches => {
                for (k, sw) in SWATCHES.iter().enumerate() {
                    let x = r.left + k as f32 * 32.0;
                    let col = sw.map_or([0.5; 3], |s| s.map(|b| b as f32 / 255.0));
                    if v as i32 == k as i32 {
                        c.rrect(rect(x - 3.0, mid - 15.0, 30.0, 30.0), 15.0, ink.fg, 0.35)?;
                        c.rrect(rect(x - 1.5, mid - 13.5, 27.0, 27.0), 13.5, ink.card(), 1.0)?;
                    }
                    c.rrect(rect(x, mid - 12.0, 24.0, 24.0), 12.0, col, 1.0)?;
                    if sw.is_none() {
                        c.label(slot, Font::SmallBold, "A", rect(x + 7.5, mid - 12.0, 20.0, 24.0), [1.0; 3])?;
                    }
                }
            }
            Kind::Button(n) => {
                let n = t(n);
                c.rrect(rect(r.left, mid - 15.0, w, 30.0), 9.0, ink.fg, soft)?;
                let tw = c.measure(slot, Font::Body, n)?;
                c.label(slot + 1, Font::Body, n, rect(r.left + (w - tw) / 2.0, mid - 15.0, tw + 2.0, 30.0), fg)?;
            }
            Kind::Keys(k) => self.keys(c, ink, slot, k, &r)?,
            Kind::Text(f) => {
                let t = f();
                let tw = c.measure(slot, Font::Body, &t)?;
                let tr = rect(r.right - tw, r.top, tw + 2.0, r.bottom - r.top);
                c.label(slot + 1, Font::Body, &t, tr, ink.dim)?;
            }
        }
        Ok(())
    }

    /// Key caps, right aligned.
    fn keys(&self, c: &mut Canvas, ink: &Ink, slot: u64, k: &str, r: &D2D_RECT_F) -> Result<()> {
        let mid = (r.top + r.bottom) / 2.0;
        let mut x = r.right;
        for (i, part) in k.split('+').rev().enumerate() {
            let tw = c.measure(slot + i as u64 * 2, Font::Small, part)?;
            let w = (tw + 16.0).max(26.0);
            x -= w;
            c.rrect(rect(x, mid - 12.0, w, 24.0), 6.0, ink.fg, 0.10)?;
            c.rrect(rect(x + 1.0, mid - 11.0, w - 2.0, 21.0), 5.0, ink.bg, 1.0)?;
            let tr = rect(x + (w - tw) / 2.0, mid - 12.0, tw + 2.0, 23.0);
            c.label(slot + 1 + i as u64 * 2, Font::Small, part, tr, ink.fg)?;
            x -= 5.0;
        }
        Ok(())
    }
}

fn search_key(s: &str) -> String {
    s.trim().to_lowercase()
}

/// Pop-up for a row with many options, or the reset question. No borrow may be held.
fn menu(h: HWND) {
    let Some(Some((id, p))) = with(|a| a.menu.take()) else { return };
    let all = pages();
    let row = &all[id.0].groups[id.1].rows[id.2];
    if let Kind::Button(_) = row.kind {
        let ok = ui::menu::ask(
            h,
            "Vitrine",
            t("Set every Vitrine setting back to its default?"),
            t("Reset…").trim_end_matches('…'),
            t("Cancel"),
        );
        if ok {
            with(|a| a.change(id, 1.0, true));
        }
        return;
    }
    let Kind::Menu(o) = row.kind else { return };
    let now = with(|a| (row.get)(&a.ap) as usize).unwrap_or(0);
    // SAFETY: menu destroyed; owner is ours.
    let pick = unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        for (i, n) in o.iter().enumerate() {
            let z = wide(n);
            let f = if i == now { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(m, f, i + 1, PCWSTR(z.as_ptr()));
        }
        let mut p = p;
        let _ = ClientToScreen(h, &mut p);
        let r = ui::menu::track(h, m, p.x, p.y);
        let _ = DestroyMenu(m);
        r.0 as usize
    };
    if let Some(i) = pick.checked_sub(1) {
        with(|a| a.change(id, i as f32, true));
    }
}

/// What screen readers see: the settings of the page.
struct Access(HWND);

fn code(i: Id) -> u64 {
    ((1 + i.0 as u64) << 32) | ((i.1 as u64) << 16) | i.2 as u64
}

impl uia::Source for Access {
    fn name(&self) -> String {
        with(|a| t(pages()[a.page].name).to_string()).unwrap_or_default()
    }
    fn is_list(&self) -> bool {
        true
    }
    fn ids(&self) -> Vec<u64> {
        with(|a| a.rows(&pages()).iter().map(|r| code(r.0)).collect()).unwrap_or_default()
    }
    fn info(&self, id: u64) -> Option<Info> {
        with(|a| {
            let all = pages();
            let rows = a.rows(&all);
            let k = rows.iter().position(|r| code(r.0) == id)?;
            let (i, r) = rows[k];
            let row = &all[i.0].groups[i.1].rows[i.2];
            let v = (row.get)(&a.ap);
            let value = match row.kind {
                Kind::Slider { unit: "%", .. } => format!("{:.0}%", v * 100.0),
                Kind::Slider { unit, .. } => format!("{v:.1} {unit}"),
                Kind::Segments(o) | Kind::Menu(o) => t(o.get(v as usize).copied().unwrap_or("")).into(),
                Kind::Toggle => t(if v > 0.5 { "on" } else { "off" }).into(),
                Kind::Keys(k) => k.into(),
                Kind::Text(f) => f(),
                _ => String::new(),
            };
            let s = a.scale;
            let mut o = POINT::default();
            // SAFETY: own window.
            unsafe {
                let _ = ClientToScreen(a.hwnd, &mut o);
            }
            let px = |x: f32, d: i32| (x * s) as i32 + d;
            Some(Info {
                name: if value.is_empty() { t(row.label).into() } else { format!("{}, {value}", t(row.label)) },
                rect: RECT {
                    left: px(r.left + INSET, o.x),
                    top: px(r.top, o.y),
                    right: px(r.right + INSET, o.x),
                    bottom: px(r.bottom, o.y),
                },
                selected: a.focus == Some(i),
                focused: a.focus == Some(i),
                offscreen: r.bottom < BAR || r.top > a.size().1,
                place: (k + 1, rows.len()),
                help: t((row.blocked)(&a.ap).unwrap_or(row.help)).into(),
                range: match row.kind {
                    Kind::Slider { min, max, .. } if max > min => {
                        Some((((v - min) / (max - min)).clamp(0.0, 1.0) * 100.0) as f64)
                    }
                    _ => None,
                },
            })
        })
        .flatten()
    }
    fn at(&self, x: i32, y: i32) -> Option<u64> {
        with(|a| {
            let mut p = POINT { x, y };
            // SAFETY: own window.
            unsafe {
                let _ = ScreenToClient(a.hwnd, &mut p);
            }
            let (x, y) = (p.x as f32 / a.scale - INSET, p.y as f32 / a.scale);
            a.row_at(&pages(), x, y).map(|r| code(r.0))
        })
        .flatten()
    }
    fn focus(&self) -> Option<u64> {
        with(|a| a.focus.map(code)).flatten()
    }
    fn act(&self, id: u64, a: Act) {
        // SAFETY: own window.
        unsafe {
            let _ = PostMessageW(Some(self.0), WM_ACT, WPARAM(a as usize), LPARAM(id as isize));
        }
    }
    fn set(&self, id: u64, v: u8) {
        // SAFETY: own window.
        unsafe {
            let _ = PostMessageW(Some(self.0), WM_UIA_SET, WPARAM(v as usize), LPARAM(id as isize));
        }
    }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: forwarding.
    let def = || unsafe { DefWindowProcW(h, m, w, l) };
    match m {
        WM_PAINT => {
            with(App::paint);
            // SAFETY: own window.
            unsafe {
                let _ = ValidateRect(Some(h), None);
            }
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCCALCSIZE | WM_NCACTIVATE | WM_NCPAINT | WM_NCHITTEST => {
            let drag = |x: i32, y: i32| {
                with(|a| {
                    let (x, y) = (x as f32 / a.scale - INSET, y as f32 / a.scale);
                    y < BAR && chrome::button_at(x, y).is_none()
                }) == Some(true)
            };
            return chrome::message(h, m, w, l, drag).unwrap_or_else(def);
        }
        WM_BG => {
            with(|a| a.dirty());
        }
        WM_SIZE => {
            with(|a| {
                let (cw, ch) = ((l.0 & 0xFFFF) as u32, (l.0 >> 16 & 0xFFFF) as u32);
                if cw > 0 && ch > 0 && a.px != (cw, ch) {
                    a.px = (cw, ch);
                    if let Some(p) = &mut a.panel {
                        let _ = p.resize(cw, ch);
                        let _ = p.moved();
                    }
                    a.place();
                    a.scroll_by(0.0);
                    a.paint();
                }
            });
        }
        WM_MOVE => {
            with(|a| {
                if let Some(p) = &mut a.panel {
                    let _ = p.moved();
                }
                a.dirty();
            });
        }
        WM_GETMINMAXINFO => {
            // SAFETY: valid MINMAXINFO for this message.
            unsafe {
                let k = ui::dpi(h) as f32 / 96.0;
                (*(l.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: (760.0 * k) as i32, y: (440.0 * k) as i32 };
            }
        }
        WM_ACTIVATE => {
            with(|a| a.dirty());
            return def();
        }
        WM_LBUTTONDOWN => {
            with(|a| {
                let (x, y) = a.local(l);
                a.press(x, y);
            });
            if let Some(a) = with(|a| a.access.clone()) {
                a.focus_changed();
            }
        }
        WM_MOUSEMOVE => {
            with(|a| {
                let (x, y) = a.local(l);
                if let Some(id) = a.drag {
                    return a.slide(id, x, false);
                }
                let now = (a.row_at(&pages(), x, y).map(|r| r.0), a.place_at(x, y), chrome::button_at(x, y).is_some());
                if now != (a.hot, a.hot_place, a.hot_light) {
                    (a.hot, a.hot_place, a.hot_light) = now;
                    a.dirty();
                }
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
            });
        }
        // WM_MOUSELEAVE
        0x02A3 => {
            with(|a| {
                (a.hot, a.hot_place, a.hot_light) = (None, None, false);
                a.dirty();
            });
        }
        WM_LBUTTONUP => {
            with(|a| {
                if let Some(id) = a.drag.take() {
                    // SAFETY: own window.
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    let x = a.local(l).0;
                    a.slide(id, x, true);
                }
            });
        }
        WM_MOUSEWHEEL => {
            let d = (w.0 >> 16) as i16 as f32 / 120.0;
            with(|a| a.scroll_by(-d * 72.0));
        }
        WM_KEYDOWN => {
            if with(|a| a.key(w)) != Some(true) {
                return def();
            }
            if let Some(a) = with(|a| a.access.clone()) {
                a.focus_changed();
            }
        }
        WM_IME_SETCONTEXT => {
            // SAFETY: forwarding with the composition-window bit cleared.
            return unsafe { DefWindowProcW(h, m, w, LPARAM(l.0 & !0x8000_0000)) };
        }
        WM_IME_STARTCOMPOSITION => {}
        WM_IME_COMPOSITION | WM_IME_ENDCOMPOSITION => {
            with(|a| {
                ui::ime::apply(h, m, l, &mut a.edit);
                a.scroll = 0.0;
                a.dirty();
            });
        }
        WM_CHAR => {
            with(|a| {
                if let Some(c) = a.utf16.push(w.0 as u16)
                    && a.searching
                    && !c.is_control()
                {
                    a.edit.insert(c.encode_utf8(&mut [0; 4]));
                    a.scroll = 0.0;
                    a.dirty();
                }
            });
        }
        WM_MENU => menu(h),
        WM_UIA_SET => {
            with(|a| {
                let all = pages();
                if let Some((id, _)) = a.rows(&all).into_iter().find(|r| code(r.0) == l.0 as u64) {
                    let row = &all[id.0].groups[id.1].rows[id.2];
                    if let Kind::Slider { min, max, .. } = row.kind
                        && (row.blocked)(&a.ap).is_none()
                    {
                        a.focus = Some(id);
                        a.change(id, min + w.0.min(100) as f32 / 100.0 * (max - min), true);
                        a.dirty();
                    }
                }
            });
        }
        WM_ACT => {
            with(|a| {
                let rows = a.rows(&pages());
                if let Some((id, r)) = rows.into_iter().find(|r| code(r.0) == l.0 as u64) {
                    a.focus = Some(id);
                    if w.0 == Act::Invoke as usize {
                        a.activate(id, &r, None);
                    }
                    a.dirty();
                }
            });
        }
        WM_GETOBJECT => {
            let a = with(|a| a.access.clone());
            return a.and_then(|a| a.get_object(w, l)).unwrap_or_else(def);
        }
        // The dock menu or Control Center changed something: keep it when we save next.
        _ if m == ui::appearance::changed() => {
            with(|a| {
                if a.drag.is_none() && !a.unsaved {
                    a.ap = ui::appearance::load();
                    a.restyle();
                }
            });
        }
        WM_SETTINGCHANGE => {
            with(App::restyle);
        }
        WM_DPICHANGED => {
            // SAFETY: suggested rectangle supplied by the system.
            unsafe {
                let r = &*(l.0 as *const RECT);
                let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER);
            }
            with(|a| {
                a.scale = (w.0 & 0xFFFF) as f32 / 96.0;
                a.place();
                a.dirty();
            });
        }
        WM_DESTROY => {
            uia::List::release(h);
            with(|a| {
                if a.unsaved {
                    a.save()
                }
            });
            // SAFETY: ends our loop.
            unsafe { PostQuitMessage(0) };
        }
        WM_SNIP => {
            with(|a| {
                if let Some(p) = &mut a.panel {
                    p.expose(true);
                }
            });

            // SAFETY: own window.
            unsafe {
                let _ = SetTimer(Some(h), T_SNIP, 1500, None);
            }
        }
        WM_TIMER if w.0 == T_SNIP => {
            if !ui::snip::active() {
                with(|a| {
                    if let Some(p) = &mut a.panel {
                        p.expose(false);
                    }
                });

                // SAFETY: own window.
                unsafe {
                    let _ = KillTimer(Some(h), T_SNIP);
                }
            }
        }
        _ => return def(),
    }
    LRESULT(0)
}

fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    // For the uninstaller: Start with Windows off where it starts this copy, nothing else.
    if std::env::args().any(|a| a == "--startup-off") {
        let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
        model::startup_off_if_ours();
        return Ok(());
    }
    // SAFETY: window and COM objects live on this thread.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _mutex = Handle(CreateMutexW(None, false, w!("Local\\VitrineSettings"))?);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Some(o) = ui::appearance::find("VitrineSettings") {
                let _ = ShowWindow(o, SW_RESTORE);
                let _ = SetForegroundWindow(o);
            }
            return Ok(());
        }
        // The graphics device takes longest to make: it starts now, alongside the rest.
        glass_engine::Gpu::prewarm();
        let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
        std::fs::create_dir_all(ui::appearance::data_dir())?;
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            // The program's own icon (resource 1, see build.rs) in the title bar, taskbar and Alt+Tab.
            hIcon: LoadIconW(Some(inst), PCWSTR(1 as _)).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_THICKFRAME;
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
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
        let scale = ui::dpi(hwnd) as f32 / 96.0;
        let (pw, ph) = (((SIZE.0 + 2.0 * INSET) * scale) as i32, ((SIZE.1 + INSET) * scale) as i32);
        SetWindowPos(hwnd, None, 0, 0, pw, ph, SWP_NOMOVE | SWP_NOZORDER | SWP_FRAMECHANGED)?;
        let mut rc = RECT::default();
        GetClientRect(hwnd, &mut rc)?;
        let px = (rc.right as u32, rc.bottom as u32);
        let look = Look::current();
        let panel = Panel::new(hwnd, px.0, px.1, chrome::sidebar(&look), look.palette, WM_BG)?;
        APP.set(Some(App {
            hwnd,
            panel: Some(panel),
            ap: look.ap.clone(),
            look,
            text: Text::new()?,
            scale,
            px,
            page: 0,
            focus: None,
            hot: None,
            hot_place: None,
            hot_light: false,
            scroll: 0.0,
            edit: Edit::default(),
            utf16: Utf16::default(),
            searching: false,
            drag: None,
            menu: None,
            saved: Instant::now(),
            unsaved: false,
            changes: vec![],
            error: String::new(),
            access: uia::List::new(hwnd, Access(hwnd)),
            _snip: ui::snip::Watch::new(hwnd, WM_SNIP),
        }));
        with(|a| {
            a.place();
            a.go(remembered());
            a.paint();
        });
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        std::mem::drop(APP.take());
    }
    Ok(())
}

fn main() {
    platform_windows::log::start("settings", ui::appearance::data_dir());
    if let Err(e) = run() {
        platform_windows::log::fail(&e);
    }
}
