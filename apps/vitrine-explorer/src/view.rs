//! Layout, hit testing and painting. Everything is in logical pixels; only visible rows are touched.
use crate::model::{Geo, Mode, Tab};
use crate::work::{self, Image, ImageKey, Images, Place, Wake};
use crate::{WM_BG, Win};
use file_system::{Entry, SortBy, human_size, local_time};
use glass_engine::panel::Panel;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use theme::{Backend, GlassParams, Role, Spring, metrics};
use ui::{Canvas, Font, Look, Text, rect};
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::UI::WindowsAndMessaging::SetPropW;
use windows::core::{Result, w};

const SIDE: f32 = 200.0;
const TABS: f32 = 36.0;
const BAR: f32 = 44.0;
const HEAD: f32 = 26.0;
const STATUS: f32 = 24.0;
const PREVIEW: f32 = 260.0;
const COLUMN: f32 = 190.0;
const IMAGE_BUDGET: usize = 64 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    None,
    Filter,
    Address,
    Rename(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Hot {
    None,
    Item(usize),
    Blank,
    Back,
    Forward,
    Up,
    Mode(Mode),
    Preview,
    Crumb(PathBuf),
    Address,
    Filter,
    Field,
    Sort(SortBy),
    Tab(usize),
    CloseTab(usize),
    NewTab,
    Place(usize),
    Column(PathBuf),
}

pub struct Ui {
    /// Taken out while painting so the rest of the state can be borrowed.
    panel: Option<Panel>,
    look: Look,
    text: Text,
    pub scale: f32,
    px: (u32, u32),
    images: Images,
    cache: HashMap<ImageKey, Option<ID2D1Bitmap1>>,
    /// Insertion order for eviction, with byte sizes.
    lru: std::collections::VecDeque<(ImageKey, usize)>,
    bytes: usize,
    asked: HashSet<ImageKey>,
    pub places: Vec<Place>,
    place_tx: (Sender<Vec<Place>>, Wake),
    pub hot: Hot,
    spring: Spring,
    crumbs: Vec<(f32, f32, PathBuf)>,
}

impl Ui {
    pub fn new(
        hwnd: HWND,
        w: u32,
        h: u32,
        scale: f32,
        images: Images,
        place_tx: (Sender<Vec<Place>>, Wake),
    ) -> Result<Self> {
        let look = Look::current();
        // Glass is limited to the sidebar and uses the cached wallpaper: no capture for a window
        // that stays open all day, and it remains visible in screenshots.
        let panel = Panel::new(hwnd, w.max(1), h.max(1), sidebar(&look), look.palette, WM_BG)?;
        let mut me = Self {
            panel: Some(panel),
            look,
            text: Text::new()?,
            scale,
            px: (w, h),
            images,
            cache: HashMap::new(),
            lru: Default::default(),
            bytes: 0,
            asked: HashSet::new(),
            places: vec![],
            place_tx,
            hot: Hot::None,
            spring: Spring::new(0.0, 22.0),
            crumbs: vec![],
        };
        me.place();
        Ok(me)
    }
    fn place(&mut self) {
        let r = [0.0, 0.0, SIDE * self.scale, self.px.1 as f32];
        if let Some(p) = &mut self.panel {
            p.set_rect(r, 0.0);
        }
    }
    pub fn dark(&self) -> bool {
        self.look.dark
    }
    pub fn resize(&mut self, w: u32, h: u32) {
        if self.px == (w, h) {
            return;
        }
        self.px = (w, h);
        if self.panel.as_mut().is_some_and(|p| p.resize(w, h).is_err()) {
            self.recover();
        }
        self.moved();
        self.place();
    }
    /// Device lost: rebuild and drop every bitmap of the old device.
    fn recover(&mut self) {
        self.cache.clear();
        self.lru.clear();
        self.asked.clear();
        self.bytes = 0;
        if let Some(p) = &mut self.panel {
            let _ = p.recreate(self.px.0.max(1), self.px.1.max(1));
        }
    }
    pub fn moved(&mut self) {
        if let Some(p) = &mut self.panel {
            let _ = p.moved();
        }
    }
    pub fn restyle(&mut self, _: HWND) {
        self.look = Look::current();
        let params = sidebar(&self.look);
        if let Some(p) = &mut self.panel {
            p.restyle(params, self.look.palette);
            p.reset_background();
        }
    }
    pub fn wait_frame(&self) {
        if let Some(p) = &self.panel {
            p.wait_frame();
        }
    }
    pub fn reload_places(&self) {
        let (tx, wake) = (self.place_tx.0.clone(), self.place_tx.1);
        let _ = std::thread::Builder::new().name("places".into()).spawn(move || {
            if tx.send(work::places()).is_ok() {
                wake.post();
            }
        });
    }
    pub fn forget_queued(&mut self) {
        for k in self.images.clear() {
            self.asked.remove(&k);
        }
        self.spring = Spring::new(0.0, 22.0);
    }
    pub fn add_image(&mut self, i: Image) {
        self.asked.remove(&i.key);
        let bmp = i.px.and_then(|(px, w, h)| {
            let dc = self.panel.as_ref()?.d2d();
            ui::bitmap(dc, &px, w, h).ok().map(|b| (b, px.len()))
        });
        let size = bmp.as_ref().map_or(0, |b| b.1);
        self.bytes += size;
        self.lru.push_back((i.key.clone(), size));
        self.cache.insert(i.key, bmp.map(|b| b.0));
        while self.bytes > IMAGE_BUDGET || self.lru.len() > 4000 {
            let Some((k, n)) = self.lru.pop_front() else { break };
            self.bytes -= n;
            self.cache.remove(&k);
        }
    }
    fn size(&self) -> (f32, f32) {
        (self.px.0 as f32 / self.scale, self.px.1 as f32 / self.scale)
    }
    /// Left edge and geometry of the list area.
    fn area(&self, mode: Mode, preview: bool) -> (f32, f32, Geo) {
        let (w, h) = self.size();
        let left = SIDE + if mode == Mode::Columns { 2.0 * COLUMN } else { 0.0 };
        let top = TABS + BAR + if mode == Mode::List { HEAD } else { 0.0 };
        let lw = (w - left - if preview { PREVIEW } else { 0.0 }).max(80.0);
        (left, top, Geo::new(mode, lw, (h - top - STATUS).max(20.0)))
    }
    pub fn geo(&self, mode: Mode, preview: bool) -> Geo {
        self.area(mode, preview).2
    }
    pub fn scroll_by(&mut self, t: &mut Tab, d: f32, max: f32) {
        if self.spring.settled() {
            self.spring = Spring { x: t.scroll, v: 0.0, target: t.scroll, omega: 22.0 };
        }
        self.spring.target = (self.spring.target + d).clamp(0.0, max);
    }
    pub fn animating(&self) -> bool {
        !self.spring.settled()
    }

    pub fn hit(&self, s: &Win, x: i32, y: i32) -> Hot {
        let (x, y) = (x as f32 / self.scale, y as f32 / self.scale);
        let (w, h) = self.size();
        if x < SIDE {
            let i = ((y - 12.0) / 28.0).floor();
            return if i >= 0.0 && (i as usize) < self.places.len() { Hot::Place(i as usize) } else { Hot::None };
        }
        if y < TABS {
            let tw = tab_width(s.tabs.len(), w);
            let i = ((x - SIDE) / tw) as usize;
            if i < s.tabs.len() {
                return if x - SIDE > (i + 1) as f32 * tw - 26.0 { Hot::CloseTab(i) } else { Hot::Tab(i) };
            }
            return if x - SIDE < s.tabs.len() as f32 * tw + 32.0 { Hot::NewTab } else { Hot::None };
        }
        if y < TABS + BAR {
            let k = x - SIDE;
            let r = w - x;
            return match () {
                _ if k < 36.0 => Hot::Back,
                _ if k < 68.0 => Hot::Forward,
                _ if k < 100.0 => Hot::Up,
                _ if r < 36.0 => Hot::Preview,
                _ if r < 68.0 => Hot::Mode(Mode::Columns),
                _ if r < 100.0 => Hot::Mode(Mode::Grid),
                _ if r < 132.0 => Hot::Mode(Mode::List),
                _ if r < 300.0 => {
                    if s.field == Field::Filter {
                        Hot::Field
                    } else {
                        Hot::Filter
                    }
                }
                _ if s.field == Field::Address => Hot::Field,
                _ => match self.crumbs.iter().find(|c| x >= c.0 && x < c.1) {
                    Some(c) => Hot::Crumb(c.2.clone()),
                    None => Hot::Address,
                },
            };
        }
        if y > h - STATUS {
            return Hot::None;
        }
        let (left, top, g) = self.area(s.mode, s.preview);
        if s.mode == Mode::Columns && x < left {
            let i = ((x - SIDE) / COLUMN) as usize;
            let chain = column_chain(s);
            return chain
                .get(i)
                .and_then(|p| {
                    let (e, o) = s.columns.get(p)?;
                    let row = ((y - top) / g.cell_h + column_first(p, s, e, o, &g) as f32) as usize;
                    let x = &e[*o.get(row)? as usize];
                    x.is_dir().then(|| Hot::Column(p.join(&x.name)))
                })
                .unwrap_or(Hot::None);
        }
        if s.mode == Mode::List && y < top {
            let c = columns(g.w);
            let x = x - left;
            return Hot::Sort(match () {
                _ if x < c[1] => SortBy::Name,
                _ if x < c[2] => SortBy::Modified,
                _ if x < c[3] => SortBy::Kind,
                _ => SortBy::Size,
            });
        }
        if x > left + g.w {
            return Hot::None;
        }
        let t = s.tab();
        match g.hit(t.len(), t.scroll, x - left, y - top) {
            Some(i) if s.field == Field::Rename(i) => Hot::Field,
            Some(i) => Hot::Item(i),
            None => Hot::Blank,
        }
    }

    /// Cached image for an entry, requesting it when missing.
    fn image(&mut self, s: &Tab, e: &Entry, big: bool) -> Option<ID2D1Bitmap1> {
        let size = if big { (96.0 * self.scale) as u32 } else { (20.0 * self.scale).max(32.0) as u32 };
        let ext = e.ext();
        let own = matches!(ext.as_str(), "exe" | "lnk" | "ico" | "url" | "appref-ms");
        let generic = ImageKey::Type(if e.is_dir() { "\\".into() } else { ext.clone() }, size);
        if (big && !e.is_dir()) || own {
            let k = ImageKey::File(s.path.join(&e.name), size);
            if let Some(b) = self.lookup(k) {
                return Some(b);
            }
        }
        if let Some(b) = self.lookup(generic.clone()) {
            return Some(b);
        }
        // Some associations (packaged apps) have no icon by extension alone: ask the file itself.
        if matches!(self.cache.get(&generic), Some(None)) && !e.is_dir() {
            return self.lookup(ImageKey::File(s.path.join(&e.name), size));
        }
        None
    }
    fn lookup(&mut self, k: ImageKey) -> Option<ID2D1Bitmap1> {
        if let Some(b) = self.cache.get(&k) {
            return b.clone();
        }
        if self.asked.insert(k.clone())
            && let Some(dropped) = self.images.request(k)
        {
            self.asked.remove(&dropped);
        }
        None
    }
}

/// Sidebar glass always uses the cached wallpaper, whatever the preset captures elsewhere.
fn sidebar(l: &Look) -> GlassParams {
    let p = l.params(Role::Text);
    GlassParams {
        backend: if p.backend == Backend::Flat { Backend::Flat } else { Backend::Wallpaper },
        refraction_px: 0.0,
        ..p
    }
}

fn tab_width(n: usize, w: f32) -> f32 {
    ((w - SIDE - 40.0) / n.max(1) as f32).clamp(60.0, 220.0)
}

/// Column starts: name, modified, kind, size.
fn columns(w: f32) -> [f32; 4] {
    let size = (w - 110.0).max(0.0);
    let kind = (size - 90.0).max(0.0);
    let modified = (kind - 150.0).max(0.0);
    [0.0, modified, kind, size]
}

fn column_chain(s: &Win) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> =
        s.tab().path.ancestors().skip(1).take(2).filter(|p| !p.as_os_str().is_empty()).map(Into::into).collect();
    v.reverse();
    // Keep the parent adjacent to the list.
    while v.len() < 2 {
        v.insert(0, PathBuf::new());
    }
    v
}

/// First row shown in an ancestor column so the current child is visible.
fn column_first(p: &std::path::Path, s: &Win, e: &[Entry], o: &[u32], g: &Geo) -> usize {
    let rows = (g.h / g.cell_h) as usize;
    let name =
        s.tab().path.strip_prefix(p).ok().and_then(|r| r.iter().next()).map(|n| n.to_string_lossy().into_owned());
    let at = name.and_then(|n| o.iter().position(|i| e[*i as usize].name == n)).unwrap_or(0);
    (at + 1).saturating_sub(rows)
}

fn kind(e: &Entry) -> String {
    match (e.is_dir(), e.is_link()) {
        (true, true) => "Link".into(),
        (true, false) => "Folder".into(),
        _ => {
            let x = e.ext();
            if x.is_empty() { "File".into() } else { x.to_uppercase() }
        }
    }
}

pub fn paint(s: &mut Win) {
    if s.ui.animating() {
        s.ui.spring.step(1.0 / 60.0);
        let x = if s.ui.spring.settled() { s.ui.spring.target } else { s.ui.spring.x };
        s.tabs[s.cur].scroll = x;
    }
    let r = draw(s);
    if r.is_err() {
        s.ui.recover();
        if draw(s).is_err() {
            return;
        }
    }
    let t = s.tab();
    if !t.entries.is_empty() || !t.loading {
        // SAFETY: integer property read by the benchmark harness: content has been presented.
        unsafe {
            let _ = SetPropW(s.hwnd, w!("Vitrine.First"), Some(HANDLE((t.entries.len() + 1) as _)));
        }
    }
}

fn draw(s: &mut Win) -> Result<()> {
    let (lw, lh) = s.ui.size();
    let (left, top, g) = s.ui.area(s.mode, s.preview);
    let range = g.visible(s.tab().len(), s.tab().scroll);
    // Images are resolved before drawing because requests need `&mut Ui`.
    let big = s.mode == Mode::Grid;
    let mut imgs: Vec<Option<ID2D1Bitmap1>> = vec![];
    for i in range.clone() {
        let t = &s.tabs[s.cur];
        imgs.push(t.at(i).cloned().and_then(|e| s.ui.image(t, &e, big)));
    }
    let focus = s.tab().focus.and_then(|f| s.tab().at(f).cloned());
    let preview = match (&focus, s.preview) {
        (Some(e), true) => {
            let k = ImageKey::File(s.tab().path.join(&e.name), (220.0 * s.ui.scale) as u32);
            s.ui.lookup(k)
        }
        _ => None,
    };
    let mut crumbs = vec![];
    let (scale, look, hot) = (s.ui.scale, s.ui.look.clone(), s.ui.hot.clone());
    let dark = s.ui.dark();
    let bg = if dark { [0.12, 0.12, 0.13] } else { [1.0, 1.0, 1.0] };
    let chrome = if dark { [0.16, 0.16, 0.17] } else { [0.965, 0.965, 0.97] };
    let fg = look.palette.text;
    // Secondary text keeps at least 4.5:1 on both backgrounds.
    let dim = if dark { [0.68, 0.68, 0.70] } else { [0.36, 0.36, 0.39] };
    let mut text = std::mem::replace(&mut s.ui.text, Text::new()?);
    let Some(mut panel) = s.ui.panel.take() else { return Ok(()) };
    let panel_result;
    {
        let (tabs, cur, mode, field, edit) = (&s.tabs, s.cur, s.mode, s.field, &s.edit);
        let t = &tabs[cur];
        let places = &s.ui.places;
        let win = &*s;
        panel_result = panel.render(|dc| {
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::scale(scale, scale)) };
            let mut c = Canvas { dc, text: &mut text };
            c.rrect(rect(SIDE, 0.0, lw - SIDE, lh), 0.0, bg, 1.0)?;
            c.rrect(rect(SIDE, 0.0, lw - SIDE, TABS + BAR), 0.0, chrome, 1.0)?;
            // Sidebar
            for (i, p) in places.iter().enumerate() {
                let y = 12.0 + i as f32 * 28.0;
                if p.header {
                    c.label(1000 + i as u64, Font::Small, &p.label, rect(16.0, y + 4.0, SIDE - 24.0, 24.0), fg)?;
                    continue;
                }
                if p.path == t.path {
                    c.rrect(rect(8.0, y, SIDE - 16.0, 26.0), 6.0, look.accent, 1.0)?;
                } else if hot == Hot::Place(i) {
                    c.rrect(rect(8.0, y, SIDE - 16.0, 26.0), 6.0, fg, 0.08)?;
                }
                let col = if p.path == t.path { look.on_accent } else { fg };
                c.label(1100 + i as u64, Font::Glyph, p.glyph, rect(16.0, y, 24.0, 26.0), col)?;
                c.label(1000 + i as u64, Font::Body, &p.label, rect(46.0, y, SIDE - 60.0, 26.0), col)?;
            }
            // Tabs
            let tw = tab_width(tabs.len(), lw);
            for (i, tab) in tabs.iter().enumerate() {
                let x = SIDE + i as f32 * tw;
                if i == cur {
                    c.rrect(rect(x + 4.0, 5.0, tw - 8.0, TABS - 7.0), 8.0, bg, 1.0)?;
                } else if matches!(&hot, Hot::Tab(h) | Hot::CloseTab(h) if *h == i) {
                    c.rrect(rect(x + 4.0, 5.0, tw - 8.0, TABS - 7.0), 8.0, fg, 0.06)?;
                }
                c.label(1300 + i as u64, Font::Body, &tab.title(), rect(x + 16.0, 4.0, tw - 46.0, TABS - 5.0), fg)?;
                c.label(1400 + i as u64, Font::Small, "✕", rect(x + tw - 24.0, 4.0, 16.0, TABS - 5.0), dim)?;
            }
            c.label(1299, Font::Title, "+", rect(SIDE + tabs.len() as f32 * tw + 10.0, 4.0, 20.0, TABS - 5.0), fg)?;
            // Toolbar
            let by = TABS;
            let buttons = [
                (SIDE + 8.0, "\u{E72B}", t.can_back(), Hot::Back, false),
                (SIDE + 40.0, "\u{E72A}", t.can_forward(), Hot::Forward, false),
                (SIDE + 72.0, "\u{E74A}", t.up().is_some(), Hot::Up, false),
                (lw - 130.0, "\u{EA37}", true, Hot::Mode(Mode::List), mode == Mode::List),
                (lw - 98.0, "\u{E80A}", true, Hot::Mode(Mode::Grid), mode == Mode::Grid),
                (lw - 66.0, "\u{E89F}", true, Hot::Mode(Mode::Columns), mode == Mode::Columns),
                (lw - 34.0, "\u{E8A1}", true, Hot::Preview, win.preview),
            ];
            for (i, (x, glyph, on, id, sel)) in buttons.into_iter().enumerate() {
                if sel || (hot == id && on) {
                    c.rrect(rect(x - 4.0, by + 8.0, 28.0, 28.0), 6.0, fg, if sel { 0.14 } else { 0.07 })?;
                }
                c.label(
                    1500 + i as u64,
                    Font::Glyph,
                    glyph,
                    rect(x + 1.0, by + 8.0, 24.0, 28.0),
                    if on { fg } else { dim },
                )?;
            }
            let addr = rect(SIDE + 108.0, by + 8.0, (lw - SIDE - 108.0 - 306.0).max(40.0), 28.0);
            c.rrect(addr, 8.0, fg, 0.06)?;
            // SAFETY: balanced clip.
            unsafe { dc.PushAxisAlignedClip(&addr, D2D1_ANTIALIAS_MODE_ALIASED) };
            if field == Field::Address {
                ui::field(
                    &mut c,
                    1600,
                    edit,
                    rect(addr.left + 10.0, addr.top, addr.right - addr.left - 20.0, 28.0),
                    fg,
                    look.accent,
                )?;
            } else {
                // Widths first, so long paths keep their tail visible.
                let parts = file_system::crumbs(&t.path);
                let mut widths = vec![];
                for (i, p) in parts.iter().enumerate() {
                    let s = if i + 1 < parts.len() { format!("{}  ›", p.0) } else { p.0.clone() };
                    let l = c.text.layout(1610 + i as u64, Font::Body, &s, 2000.0, 28.0)?;
                    let mut m = Default::default();
                    // SAFETY: out param.
                    unsafe { l.GetMetrics(&mut m)? };
                    widths.push((m.width, s));
                }
                let total: f32 = widths.iter().map(|w| w.0 + 8.0).sum();
                let room = addr.right - addr.left - 20.0;
                let mut x = addr.left + 10.0 + (room - total).min(0.0);
                for (i, (cw, s)) in widths.iter().enumerate() {
                    let r = rect(x, addr.top, 2000.0, 28.0);
                    if hot == Hot::Crumb(parts[i].1.clone()) {
                        c.rrect(rect(x - 4.0, addr.top + 3.0, cw + 8.0, 22.0), 5.0, fg, 0.08)?;
                    }
                    c.label(1610 + i as u64, Font::Body, s, r, fg)?;
                    crumbs.push((x.max(addr.left), (x + cw + 8.0).min(addr.right), parts[i].1.clone()));
                    x += cw + 8.0;
                }
            }
            // SAFETY: balanced clip.
            unsafe { dc.PopAxisAlignedClip() };
            let fr = rect(lw - 300.0, by + 8.0, 160.0, 28.0);
            c.rrect(fr, 8.0, fg, 0.06)?;
            c.label(1700, Font::Small, "\u{1F50D}", rect(fr.left + 8.0, fr.top, 20.0, 28.0), dim)?;
            let fi = rect(fr.left + 30.0, fr.top, 124.0, 28.0);
            if field == Field::Filter {
                ui::field(&mut c, 1701, edit, fi, fg, look.accent)?;
            } else {
                let f = if t.view.filter.is_empty() { "Filter" } else { &t.view.filter };
                c.label(1702, Font::Body, f, fi, dim)?;
            }
            // Column headers
            let cols = columns(g.w);
            if mode == Mode::List {
                for (i, (n, by)) in [
                    ("Name", SortBy::Name),
                    ("Modified", SortBy::Modified),
                    ("Kind", SortBy::Kind),
                    ("Size", SortBy::Size),
                ]
                .into_iter()
                .enumerate()
                {
                    let arrow = match (t.view.by == by, t.view.descending) {
                        (true, true) => " ▾",
                        (true, false) => " ▴",
                        _ => "",
                    };
                    let x = left + cols[i] + if i == 0 { 14.0 } else { 4.0 };
                    c.label(
                        1800 + i as u64,
                        Font::Small,
                        &format!("{n}{arrow}"),
                        rect(x, top - HEAD, 120.0, HEAD),
                        dim,
                    )?;
                }
                c.rrect(rect(left, top - 1.0, g.w, 1.0), 0.0, fg, 0.12)?;
            }
            // Ancestor columns
            if mode == Mode::Columns {
                for (k, p) in column_chain(win).iter().enumerate() {
                    let x = SIDE + k as f32 * COLUMN;
                    c.rrect(rect(x + COLUMN - 1.0, top, 1.0, g.h), 0.0, fg, 0.12)?;
                    let Some((e, o)) = win.columns.get(p) else { continue };
                    let first = column_first(p, win, e, o, &g);
                    let rows = (g.h / g.cell_h) as usize;
                    for (r, i) in o.iter().skip(first).take(rows).enumerate() {
                        let en = &e[*i as usize];
                        let y = top + r as f32 * g.cell_h;
                        let on = t.path.starts_with(p.join(&en.name));
                        if on {
                            c.rrect(rect(x + 4.0, y + 1.0, COLUMN - 10.0, g.cell_h - 2.0), 5.0, fg, 0.12)?;
                        }
                        let slot = 3000 + (k * 200 + r) as u64;
                        c.label(
                            slot,
                            Font::Body,
                            &en.name,
                            rect(x + 14.0, y, COLUMN - 30.0, g.cell_h),
                            if en.is_dir() { fg } else { dim },
                        )?;
                    }
                }
            }
            // Items
            let clip = rect(left, top, g.w, g.h);
            // SAFETY: balanced clip.
            unsafe { dc.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED) };
            let mut r = Ok(());
            for (k, i) in range.clone().enumerate() {
                let Some(e) = t.at(i) else { continue };
                let (x, y) = g.cell(i, t.scroll);
                let (x, y) = (left + x, top + y);
                let on = t.selected.contains(&i);
                let ink = if on { look.on_accent } else { fg };
                let alpha = if e.is_hidden() { 0.55 } else { 1.0 };
                let slot = 4000 + (k * 4) as u64;
                let img = imgs[k].as_ref();
                r = r.and_then(|()| {
                    if mode == Mode::Grid {
                        if on {
                            c.rrect(rect(x + 4.0, y + 4.0, g.cell_w - 8.0, g.cell_h - 8.0), 10.0, look.accent, 1.0)?;
                        } else if hot == Hot::Item(i) {
                            c.rrect(rect(x + 4.0, y + 4.0, g.cell_w - 8.0, g.cell_h - 8.0), 10.0, fg, 0.06)?;
                        }
                        fit(&c, img, rect(x + g.cell_w / 2.0 - 40.0, y + 12.0, 80.0, 76.0), alpha);
                        let nr = rect(x + 8.0, y + 94.0, g.cell_w - 16.0, 28.0);
                        if field == Field::Rename(i) {
                            return ui::field_box(&mut c, 1650, edit, nr, bg, fg, look.accent);
                        }
                        let l = c.text.layout(slot, Font::Small, &e.name, nr.right - nr.left, 28.0)?;
                        let mut m = Default::default();
                        // SAFETY: out param.
                        unsafe { l.GetMetrics(&mut m)? };
                        let off = ((nr.right - nr.left - m.width) / 2.0).max(0.0);
                        c.label(
                            slot,
                            Font::Small,
                            &e.name,
                            rect(nr.left + off, nr.top, nr.right - nr.left, 28.0),
                            ink,
                        )?;
                        return Ok(());
                    }
                    if on {
                        c.rrect(rect(x + 4.0, y + 1.0, g.cell_w - 8.0, g.cell_h - 2.0), 5.0, look.accent, 1.0)?;
                    } else if hot == Hot::Item(i) {
                        c.rrect(rect(x + 4.0, y + 1.0, g.cell_w - 8.0, g.cell_h - 2.0), 5.0, fg, 0.06)?;
                    }
                    fit(&c, img, rect(x + 12.0, y + 4.0, 20.0, 20.0), alpha);
                    let end = if mode == Mode::List { cols[1] } else { g.cell_w };
                    let nr = rect(x + 40.0, y, (end - 48.0).max(20.0), g.cell_h);
                    if field == Field::Rename(i) {
                        return ui::field_box(&mut c, 1650, edit, nr, bg, fg, look.accent);
                    }
                    c.label(slot, Font::Body, &e.name, nr, ink)?;
                    if mode == Mode::List {
                        let sub = if on { look.on_accent } else { dim };
                        let cell = |a: usize, w: f32| rect(x + cols[a] + 4.0, y, w, g.cell_h);
                        c.label(slot + 1, Font::Small, &local_time(e.modified), cell(1, 140.0), sub)?;
                        c.label(slot + 2, Font::Small, &kind(e), cell(2, 80.0), sub)?;
                        if !e.is_dir() {
                            c.label(slot + 3, Font::Small, &human_size(e.size), cell(3, 96.0), sub)?;
                        }
                    }
                    Ok(())
                });
            }
            // SAFETY: balanced clip, popped even after an error.
            unsafe { dc.PopAxisAlignedClip() };
            r?;
            if t.len() == 0 {
                let m = match (&t.error, t.loading, t.view.filter.is_empty()) {
                    (Some(e), ..) => e.as_str(),
                    (_, true, _) => "Loading…",
                    (_, _, false) => "No matching items",
                    _ => "This folder is empty",
                };
                c.label(1900, Font::Body, m, rect(left + 20.0, top + 10.0, g.w - 40.0, 28.0), dim)?;
            }
            let max = g.max_scroll(t.len());
            if max > 0.0 {
                let bh = (g.h * g.h / (g.h + max)).max(28.0);
                let y = top + (g.h - bh) * (t.scroll / max).clamp(0.0, 1.0);
                c.rrect(rect(left + g.w - 8.0, y, 5.0, bh), 2.5, fg, 0.35)?;
            }
            if win.preview {
                let x = lw - PREVIEW;
                c.rrect(rect(x, TABS + BAR, 1.0, lh), 0.0, fg, 0.12)?;
                if let Some(e) = &focus {
                    fit(&c, preview.as_ref(), rect(x + 20.0, TABS + BAR + 16.0, 220.0, 200.0), 1.0);
                    let y = TABS + BAR + 228.0;
                    c.label(1910, Font::Title, &e.name, rect(x + 20.0, y, 220.0, 24.0), fg)?;
                    let size = if e.is_dir() { String::new() } else { human_size(e.size) };
                    for (i, v) in [kind(e), size, local_time(e.modified)].iter().enumerate() {
                        let r = rect(x + 20.0, y + 28.0 + i as f32 * 20.0, 220.0, 20.0);
                        c.label(1911 + i as u64, Font::Small, v, r, dim)?;
                    }
                }
            }
            // Status
            let msg = if !win.status.is_empty() {
                win.status.clone()
            } else {
                let mut m = format!("{} items", t.len());
                if !t.selected.is_empty() {
                    m += &format!(", {} selected ({})", t.selected.len(), human_size(t.selected_bytes()));
                }
                if t.loading {
                    m += "  •  Loading…";
                }
                if win.running > 0 {
                    m += "  •  File operation running";
                }
                m
            };
            c.rrect(rect(SIDE, lh - STATUS, lw - SIDE, STATUS), 0.0, chrome, 1.0)?;
            c.label(1950, Font::Small, &msg, rect(SIDE + 14.0, lh - STATUS, lw - SIDE - 28.0, STATUS), dim)?;
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::identity()) };
            Ok(())
        });
    }
    s.ui.panel = Some(panel);
    s.ui.text = text;
    s.ui.crumbs = crumbs;
    panel_result
}

/// Draws `b` centred and scaled to fit.
fn fit(c: &Canvas, b: Option<&ID2D1Bitmap1>, r: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F, a: f32) {
    let Some(b) = b else { return };
    // SAFETY: inside BeginDraw/EndDraw.
    unsafe {
        let s = b.GetSize();
        let k = ((r.right - r.left) / s.width).min((r.bottom - r.top) / s.height);
        let (w, h) = (s.width * k, s.height * k);
        let d = rect((r.left + r.right - w) / 2.0, (r.top + r.bottom - h) / 2.0, w, h);
        c.dc.DrawBitmap(b, Some(&d), a, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None);
    }
}

const _: () = assert!(metrics::SHADOW_MARGIN > 0);
