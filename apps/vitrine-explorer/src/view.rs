//! Layout, hit testing and painting. Everything is in logical pixels; only visible rows are touched.
use crate::model::{Geo, Mode, Tab};
use crate::tags;
use crate::work::{self, Image, ImageKey, Images, Place, Wake};
use crate::{WM_BG, Win};
use file_system::{Entry, SortBy, human_size, local_time};
use glass_engine::panel::Panel;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use theme::{Backend, GlassParams, Role, Spring};
use ui::{Canvas, Font, Look, Text, rect};
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsZoomed, SetPropW};
use windows::core::{Result, w};

const SIDE: f32 = 228.0;
/// Gap between the window edge and the floating sidebar.
const INSET: f32 = 8.0;
/// Centre line of the window buttons.
const LIGHTS: f32 = 28.0;
const PLACES: f32 = 50.0;
const PLACE: f32 = 32.0;
pub const BAR: f32 = 56.0;
const HEAD: f32 = 28.0;
const STATUS: f32 = 30.0;
const PREVIEW: f32 = 260.0;
const COLUMN: f32 = 200.0;
const IMAGE_BUDGET: usize = 64 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    None,
    Filter,
    Address,
    Rename(usize),
    /// New names for several items.
    Batch,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Hot {
    None,
    Item(usize),
    Blank,
    Back,
    Forward,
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
    /// Colour in the sidebar.
    Tag(usize),
    /// Quick Look overlay.
    Quick,
    Column(PathBuf),
    Close,
    Minimize,
    Maximize,
    /// Title-bar area.
    Drag,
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
        let k = self.scale;
        let r = [INSET * k, INSET * k, (SIDE - 2.0 * INSET) * k, self.px.1 as f32 - 2.0 * INSET * k];
        let radius = self.look.ap.radius.min(18.0) * k;
        let bg = background(self.look.dark);
        if let Some(p) = &mut self.panel {
            p.set_rect(r, radius);
            p.set_shape(radius, 3.5);
            p.set_solid(Some(bg));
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
        self.place();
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
    /// Left edge, top edge and geometry of the list area.
    fn area(&self, mode: Mode, preview: bool, tabs: usize) -> (f32, f32, Geo) {
        let (w, h) = self.size();
        let left = SIDE + if mode == Mode::Columns { 2.0 * COLUMN } else { 0.0 };
        let top = BAR + tabs_height(tabs) + if mode == Mode::List { HEAD } else { 4.0 };
        let lw = (w - left - if preview { PREVIEW } else { 0.0 }).max(80.0);
        (left, top, Geo::new(mode, lw, (h - top - STATUS).max(20.0)))
    }
    /// Client rectangle of a list position, physical pixels.
    pub fn item_rect(&self, s: &Win, pos: usize) -> windows::Win32::Foundation::RECT {
        let (left, top, g) = self.area(s.mode, s.preview, s.tabs.len());
        let (x, y) = g.cell(pos, s.tab().scroll);
        let k = |v: f32| (v * self.scale) as i32;
        windows::Win32::Foundation::RECT {
            left: k(left + x),
            top: k(top + y),
            right: k(left + x + g.cell_w),
            bottom: k(top + y + g.cell_h),
        }
    }
    pub fn list_origin(&self, s: &Win) -> (f32, f32) {
        let (l, t, _) = self.area(s.mode, s.preview, s.tabs.len());
        (l, t)
    }
    /// Whether a client x lies in the name column of the list.
    pub fn on_name(&self, s: &Win, x: i32) -> bool {
        let (left, _, g) = self.area(s.mode, s.preview, s.tabs.len());
        x as f32 / self.scale < left + columns(g.w)[1]
    }
    pub fn geo(&self, mode: Mode, preview: bool, tabs: usize) -> Geo {
        self.area(mode, preview, tabs).2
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
        if s.quick {
            return Hot::Quick;
        }
        if x < SIDE {
            for (i, hot) in [Hot::Close, Hot::Minimize, Hot::Maximize].into_iter().enumerate() {
                let cx = INSET + 18.0 + i as f32 * 20.0;
                if (x - cx).abs() < 9.0 && (y - LIGHTS).abs() < 9.0 {
                    return hot;
                }
            }
            for (k, c) in s.tags.used().into_iter().enumerate() {
                let (tx, ty) = tag_dot(k, h);
                if (x - tx).abs() < 11.0 && (y - ty).abs() < 11.0 {
                    return Hot::Tag(c);
                }
            }
            let i = ((y - PLACES) / PLACE).floor();
            if i >= 0.0 && (i as usize) < self.places.len() && x > INSET {
                return Hot::Place(i as usize);
            }
            return if y < PLACES { Hot::Drag } else { Hot::None };
        }
        if y < BAR {
            let k = x - SIDE;
            let r = w - x;
            return match () {
                _ if (12.0..44.0).contains(&k) => Hot::Back,
                _ if (44.0..76.0).contains(&k) => Hot::Forward,
                _ if k < 82.0 => Hot::Drag,
                _ if (14.0..46.0).contains(&r) => Hot::Preview,
                _ if (54.0..230.0).contains(&r) => {
                    if s.field == Field::Filter {
                        Hot::Field
                    } else {
                        Hot::Filter
                    }
                }
                _ if (240.0..272.0).contains(&r) => Hot::Mode(Mode::Columns),
                _ if (272.0..304.0).contains(&r) => Hot::Mode(Mode::Grid),
                _ if (304.0..336.0).contains(&r) => Hot::Mode(Mode::List),
                _ if r < 346.0 => Hot::Drag,
                _ if s.field == Field::Address => Hot::Field,
                _ => Hot::Drag,
            };
        }
        let tabs = tabs_height(s.tabs.len());
        if y < BAR + tabs {
            let tw = tab_width(s.tabs.len(), w);
            let i = ((x - SIDE) / tw) as usize;
            if i < s.tabs.len() {
                return if x - SIDE > (i + 1) as f32 * tw - 26.0 { Hot::CloseTab(i) } else { Hot::Tab(i) };
            }
            return Hot::NewTab;
        }
        if y > h - STATUS {
            return match self.crumbs.iter().find(|c| x >= c.0 && x < c.1) {
                Some(c) => Hot::Crumb(c.2.clone()),
                None => Hot::Address,
            };
        }
        let (left, top, g) = self.area(s.mode, s.preview, s.tabs.len());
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
            Some(_) if s.field == Field::Batch && y > self.size().1 - STATUS - 46.0 => Hot::Field,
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
        refraction_px: p.refraction_px.min(16.0),
        // A sidebar is read all day: calmer than floating panels.
        tint: 0.34 + 0.4 * p.tint,
        highlight: p.highlight * 0.6,
        ..p
    }
}

/// Centre of the k-th colour at the bottom of the sidebar.
fn tag_dot(k: usize, h: f32) -> (f32, f32) {
    (INSET + 22.0 + k as f32 * 24.0, h - INSET - 20.0)
}

fn tab_width(n: usize, w: f32) -> f32 {
    ((w - SIDE - 44.0) / n.max(1) as f32).clamp(60.0, 320.0)
}

/// Column starts: name, modified, kind, size.
fn columns(w: f32) -> [f32; 4] {
    let size = (w - 106.0).max(0.0);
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

pub fn kind(e: &Entry) -> String {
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
    let ntabs = s.tabs.len();
    let (left, top, g) = s.ui.area(s.mode, s.preview, ntabs);
    let range = g.visible(s.tab().len(), s.tab().scroll);
    // Images are resolved before drawing because requests need `&mut Ui`.
    let big = s.mode == Mode::Grid;
    let mut imgs: Vec<Option<ID2D1Bitmap1>> = vec![];
    for i in range.clone() {
        let t = &s.tabs[s.cur];
        // Plain folders are drawn as vectors.
        let e = t.at(i).filter(|e| !e.is_dir()).cloned();
        imgs.push(e.and_then(|e| s.ui.image(t, &e, big)));
    }
    let focus = s.tab().focus.and_then(|f| s.tab().at(f).cloned());
    let preview = match (&focus, s.preview) {
        (Some(e), true) if !e.is_dir() => {
            let k = ImageKey::File(s.tab().path.join(&e.name), (220.0 * s.ui.scale) as u32);
            s.ui.lookup(k)
        }
        _ => None,
    };
    let large = match (&focus, s.quick) {
        (Some(e), true) if !e.is_dir() => {
            let k = ImageKey::File(s.tab().path.join(&e.name), (640.0 * s.ui.scale) as u32);
            s.ui.lookup(k)
        }
        _ => None,
    };
    let mut crumbs = vec![];
    let (scale, look, hot) = (s.ui.scale, s.ui.look.clone(), s.ui.hot.clone());
    let dark = look.dark;
    let bg = background(dark);
    let fg = look.palette.text;
    // Secondary text keeps at least 4.5:1 on the content background.
    let dim = if dark { [0.66, 0.66, 0.69] } else { [0.40, 0.40, 0.44] };
    let control = if dark { [0.24, 0.24, 0.26] } else { [0.945, 0.945, 0.955] };
    let mut text = std::mem::replace(&mut s.ui.text, Text::new()?);
    let Some(mut panel) = s.ui.panel.take() else { return Ok(()) };
    let sfg = look.on_glass(panel.backdrop_dark()).text;
    panel.set_palette(look.on_glass(panel.backdrop_dark()));
    // SAFETY: own window queries.
    let (active, zoomed) = unsafe { (GetForegroundWindow() == s.hwnd, IsZoomed(s.hwnd).as_bool()) };
    let panel_result;
    {
        let (tabs, cur, mode, field, edit) = (&s.tabs, s.cur, s.mode, s.field, &s.edit);
        let t = &tabs[cur];
        let places = &s.ui.places;
        let win = &*s;
        let used = s.tags.used();
        let renamed: HashMap<usize, String> = s.batch_names().into_iter().collect();
        panel_result = panel.render(|dc| {
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::scale(scale, scale)) };
            let mut c = Canvas { dc, text: &mut text };
            // Window buttons
            let lights = matches!(hot, Hot::Close | Hot::Minimize | Hot::Maximize);
            let off = if dark { [0.35; 3] } else { [0.78; 3] };
            for (i, (col, sign)) in [
                ([1.0, 0.37, 0.34], "✕"),
                ([1.0, 0.74, 0.18], "–"),
                ([0.16, 0.79, 0.25], if zoomed { "❐" } else { "+" }),
            ]
            .into_iter()
            .enumerate()
            {
                let cx = INSET + 18.0 + i as f32 * 20.0;
                let col = if active || lights { col } else { off };
                c.rrect(rect(cx - 6.5, LIGHTS - 6.5, 13.0, 13.0), 6.5, [0.0; 3], 0.12)?;
                c.rrect(rect(cx - 6.0, LIGHTS - 6.0, 12.0, 12.0), 6.0, col, 1.0)?;
                if lights {
                    let mw = c.measure(1200 + i as u64, Font::Small, sign)?;
                    c.label(
                        1200 + i as u64,
                        Font::Small,
                        sign,
                        rect(cx - mw / 2.0, LIGHTS - 8.5, 20.0, 16.0),
                        [0.15; 3],
                    )?;
                }
            }
            // Sidebar
            for (i, p) in places.iter().enumerate() {
                let y = PLACES + i as f32 * PLACE;
                if y + PLACE > lh - INSET - if used.is_empty() { 0.0 } else { 34.0 } {
                    break;
                }
                if p.header {
                    c.label(
                        1000 + i as u64,
                        Font::Small,
                        &p.label,
                        rect(INSET + 14.0, y + 6.0, SIDE - 40.0, 24.0),
                        sfg,
                    )?;
                    continue;
                }
                let here = p.path == t.path;
                let r = rect(INSET + 8.0, y + 1.0, SIDE - 2.0 * INSET - 16.0, PLACE - 2.0);
                if here {
                    c.rrect(r, 9.0, sfg, 0.16)?;
                } else if hot == Hot::Place(i) {
                    c.rrect(r, 9.0, sfg, 0.08)?;
                }
                if p.glyph == "\u{E8B7}" {
                    folder(&c, rect(INSET + 19.0, y + 8.0, 19.0, 16.0), false)?;
                } else {
                    c.label(1100 + i as u64, Font::Glyph, p.glyph, rect(INSET + 18.0, y, 24.0, PLACE), sfg)?;
                }
                let f = if here { Font::Title } else { Font::Body };
                c.label(1000 + i as u64, f, &p.label, rect(INSET + 46.0, y, SIDE - INSET - 72.0, PLACE), sfg)?;
            }
            for (k, col) in used.iter().enumerate() {
                let (tx, ty) = tag_dot(k, lh);
                if hot == Hot::Tag(*col) {
                    c.rrect(rect(tx - 10.0, ty - 10.0, 20.0, 20.0), 10.0, sfg, 0.18)?;
                }
                c.rrect(rect(tx - 6.0, ty - 6.0, 12.0, 12.0), 6.0, tags::COLORS[*col].1, 1.0)?;
            }
            // Toolbar: grouped controls in soft capsules
            let cy = (BAR - 32.0) / 2.0;
            let capsule = |c: &Canvas, x: f32, w: f32| c.rrect(rect(x, cy, w, 32.0), 16.0, control, 1.0);
            capsule(&c, SIDE + 12.0, 64.0)?;
            capsule(&c, lw - 336.0, 96.0)?;
            capsule(&c, lw - 230.0, 176.0)?;
            capsule(&c, lw - 46.0, 32.0)?;
            let buttons = [
                (SIDE + 12.0, "\u{E76B}", t.can_back(), Hot::Back, false),
                (SIDE + 44.0, "\u{E76C}", t.can_forward(), Hot::Forward, false),
                (lw - 336.0, "\u{EA37}", true, Hot::Mode(Mode::List), mode == Mode::List),
                (lw - 304.0, "\u{F0E2}", true, Hot::Mode(Mode::Grid), mode == Mode::Grid),
                (lw - 272.0, "\u{E89F}", true, Hot::Mode(Mode::Columns), mode == Mode::Columns),
                (lw - 46.0, "\u{E946}", true, Hot::Preview, win.preview),
            ];
            for (i, (x, glyph, on, id, sel)) in buttons.into_iter().enumerate() {
                if sel {
                    c.rrect(rect(x + 2.0, cy + 2.0, 28.0, 28.0), 14.0, if dark { [0.42; 3] } else { [1.0; 3] }, 1.0)?;
                } else if hot == id && on {
                    c.rrect(rect(x + 2.0, cy + 2.0, 28.0, 28.0), 14.0, fg, 0.07)?;
                }
                let ink = if sel {
                    look.accent
                } else if on {
                    fg
                } else {
                    [0.6; 3]
                };
                let ink = if sel && dark { [1.0; 3] } else { ink };
                let gw = c.measure(1500 + i as u64, Font::Icon, glyph)?;
                c.label(1500 + i as u64, Font::Icon, glyph, rect(x + 16.0 - gw / 2.0, cy, 32.0, 32.0), ink)?;
            }
            let tx = SIDE + 92.0;
            let room = (lw - 346.0 - tx - 12.0).max(30.0);
            if field == Field::Address {
                c.rrect(rect(tx - 4.0, cy, room, 32.0), 10.0, control, 1.0)?;
                ui::field(&mut c, 1600, edit, rect(tx + 8.0, cy + 2.0, room - 24.0, 28.0), fg, look.accent)?;
            } else {
                c.label(1601, Font::Heading, &t.title(), rect(tx, 0.0, room, BAR), fg)?;
            }
            c.label(1700, Font::Icon, "\u{E721}", rect(lw - 218.0, cy, 24.0, 32.0), dim)?;
            let fi = rect(lw - 194.0, cy + 2.0, 130.0, 28.0);
            if field == Field::Filter {
                ui::field(&mut c, 1701, edit, fi, fg, look.accent)?;
            } else {
                let f = if t.view.filter.is_empty() { "Filter" } else { &t.view.filter };
                c.label(1702, Font::Body, f, fi, dim)?;
            }
            // Tabs, only when there is more than one
            if ntabs > 1 {
                let tw = tab_width(ntabs, lw);
                for (i, tab) in tabs.iter().enumerate() {
                    let x = SIDE + i as f32 * tw;
                    if i == cur {
                        c.rrect(rect(x + 3.0, BAR, tw - 6.0, 28.0), 14.0, control, 1.0)?;
                    } else if matches!(&hot, Hot::Tab(h) | Hot::CloseTab(h) if *h == i) {
                        c.rrect(rect(x + 3.0, BAR, tw - 6.0, 28.0), 14.0, fg, 0.05)?;
                    }
                    let title = tab.title();
                    let mw = c.measure(1300 + i as u64, Font::Body, &title)?.min(tw - 56.0);
                    let off = (tw - mw) / 2.0;
                    c.label(
                        1350 + i as u64,
                        Font::Body,
                        &title,
                        rect(x + off, BAR, tw - 48.0, 28.0),
                        if i == cur { fg } else { dim },
                    )?;
                    c.label(1400 + i as u64, Font::Small, "✕", rect(x + tw - 24.0, BAR, 16.0, 28.0), dim)?;
                }
                c.label(1299, Font::Title, "+", rect(SIDE + ntabs as f32 * tw + 12.0, BAR, 20.0, 28.0), dim)?;
            }
            // Column headers
            let cols = columns(g.w);
            if mode == Mode::List {
                for (i, (n, by)) in [
                    ("Name", SortBy::Name),
                    ("Date Modified", SortBy::Modified),
                    ("Kind", SortBy::Kind),
                    ("Size", SortBy::Size),
                ]
                .into_iter()
                .enumerate()
                {
                    let on = t.view.by == by;
                    let arrow = match (on, t.view.descending) {
                        (true, true) => "  ⌄",
                        (true, false) => "  ⌃",
                        _ => "",
                    };
                    let x = left + cols[i] + if i == 0 { 20.0 } else { 4.0 };
                    let f = if on { Font::SmallBold } else { Font::Small };
                    c.label(1800 + i as u64, f, &format!("{n}{arrow}"), rect(x, top - HEAD, 130.0, HEAD), dim)?;
                }
                c.rrect(rect(left + 12.0, top - 1.0, g.w - 24.0, 1.0), 0.0, fg, 0.08)?;
            }
            // Ancestor columns
            if mode == Mode::Columns {
                for (k, p) in column_chain(win).iter().enumerate() {
                    let x = SIDE + k as f32 * COLUMN;
                    c.rrect(rect(x + COLUMN - 1.0, top, 1.0, g.h), 0.0, fg, 0.10)?;
                    let Some((e, o)) = win.columns.get(p) else { continue };
                    let first = column_first(p, win, e, o, &g);
                    let rows = (g.h / g.cell_h) as usize;
                    for (r, i) in o.iter().skip(first).take(rows).enumerate() {
                        let en = &e[*i as usize];
                        let y = top + r as f32 * g.cell_h;
                        let on = t.path.starts_with(p.join(&en.name));
                        if on {
                            c.rrect(rect(x + 6.0, y + 1.0, COLUMN - 14.0, g.cell_h - 2.0), 8.0, fg, 0.10)?;
                        }
                        if en.is_dir() {
                            folder(&c, rect(x + 12.0, y + 6.0, 20.0, 16.0), en.is_hidden())?;
                            c.label(
                                3800 + (k * 100 + r) as u64,
                                Font::Small,
                                "›",
                                rect(x + COLUMN - 22.0, y, 12.0, g.cell_h),
                                dim,
                            )?;
                        }
                        let slot = 3000 + (k * 200 + r) as u64;
                        c.label(
                            slot,
                            Font::Body,
                            &en.name,
                            rect(x + 40.0, y, COLUMN - 66.0, g.cell_h),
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
                let alpha = if e.is_hidden() { 0.55 } else { 1.0 };
                let slot = 4000 + (k * 4) as u64;
                let img = imgs[k].as_ref();
                r = r.and_then(|()| {
                    if mode == Mode::Grid {
                        let (ix, side) = (x + g.cell_w / 2.0 - 42.0, 84.0);
                        if on {
                            c.rrect(rect(ix - 4.0, y + 6.0, side + 8.0, side + 4.0), 12.0, fg, 0.11)?;
                        } else if hot == Hot::Item(i) {
                            c.rrect(rect(ix - 4.0, y + 6.0, side + 8.0, side + 4.0), 12.0, fg, 0.045)?;
                        }
                        if e.is_dir() {
                            folder(&c, rect(ix + 5.0, y + 16.0, 74.0, 60.0), e.is_hidden())?;
                        } else {
                            fit(&c, img, rect(ix + 4.0, y + 10.0, 76.0, 76.0), alpha);
                        }
                        let nr = rect(x + 6.0, y + 98.0, g.cell_w - 12.0, 22.0);
                        if field == Field::Rename(i) {
                            return ui::field_box(&mut c, 1650, edit, nr, bg, fg, look.accent);
                        }
                        let room = nr.right - nr.left;
                        let shown = renamed.get(&i).unwrap_or(&e.name);
                        let l = c.text.layout(slot, Font::Small, shown, room - 12.0, 22.0)?;
                        let mut m = Default::default();
                        // SAFETY: out param.
                        unsafe { l.GetMetrics(&mut m)? };
                        let x0 = nr.left + (room - m.width.min(room - 12.0)) / 2.0;
                        if on {
                            c.rrect(rect(x0 - 6.0, nr.top + 1.0, m.width + 12.0, 20.0), 6.0, look.accent, 1.0)?;
                        }
                        let ink = if on { look.on_accent } else { fg };
                        c.label(slot, Font::Small, shown, rect(x0, nr.top, room - 12.0, 22.0), ink)?;
                        if let Some(k) = win.tags.get(&t.path.join(&e.name)) {
                            c.rrect(rect(ix + side - 4.0, y + 12.0, 11.0, 11.0), 5.5, [1.0; 3], 1.0)?;
                            c.rrect(rect(ix + side - 3.0, y + 13.0, 9.0, 9.0), 4.5, tags::COLORS[k].1, 1.0)?;
                        }
                        return Ok(());
                    }
                    let row = rect(x + 10.0, y, g.cell_w - 20.0, g.cell_h);
                    let ink = if on { look.on_accent } else { fg };
                    if on {
                        // Adjacent selected rows read as one block.
                        let (a, b) = (i > 0 && t.selected.contains(&(i - 1)), t.selected.contains(&(i + 1)));
                        c.rrect(row, 8.0, look.accent, 1.0)?;
                        if a {
                            c.rrect(rect(row.left, row.top, row.right - row.left, 9.0), 0.0, look.accent, 1.0)?;
                        }
                        if b {
                            c.rrect(
                                rect(row.left, row.bottom - 9.0, row.right - row.left, 9.0),
                                0.0,
                                look.accent,
                                1.0,
                            )?;
                        }
                    } else if hot == Hot::Item(i) {
                        c.rrect(row, 8.0, fg, 0.05)?;
                    } else if mode == Mode::List && i % 2 == 1 {
                        c.rrect(row, 8.0, fg, 0.028)?;
                    }
                    if e.is_dir() {
                        folder(&c, rect(x + 22.0, y + (g.cell_h - 17.0) / 2.0, 21.0, 17.0), e.is_hidden())?;
                    } else {
                        fit(&c, img, rect(x + 22.0, y + (g.cell_h - 20.0) / 2.0, 20.0, 20.0), alpha);
                    }
                    let end = if mode == Mode::List { cols[1] } else { g.cell_w - 12.0 };
                    let nr = rect(x + 52.0, y, (end - 62.0).max(20.0), g.cell_h);
                    if field == Field::Rename(i) {
                        return ui::field_box(&mut c, 1650, edit, nr, bg, fg, look.accent);
                    }
                    c.label(slot, Font::Body, renamed.get(&i).unwrap_or(&e.name), nr, ink)?;
                    if let Some(k) = win.tags.get(&t.path.join(&e.name)) {
                        let dx = x + 11.5;
                        let dy = y + g.cell_h / 2.0;
                        c.rrect(rect(dx, dy - 4.0, 8.0, 8.0), 4.0, tags::COLORS[k].1, 1.0)?;
                    }
                    if mode == Mode::List {
                        let sub = if on { look.on_accent } else { dim };
                        let cell = |a: usize, w: f32| rect(x + cols[a] + 4.0, y, w, g.cell_h);
                        c.label(slot + 1, Font::Small, &local_time(e.modified), cell(1, 140.0), sub)?;
                        c.label(slot + 2, Font::Small, &kind(e), cell(2, 80.0), sub)?;
                        let size = if e.is_dir() { "--".into() } else { human_size(e.size) };
                        c.label(slot + 3, Font::Small, &size, cell(3, 84.0), sub)?;
                    }
                    Ok(())
                });
            }
            if let Some(b) = &win.band
                && b.from != b.to
            {
                let (x0, x1) = (b.from.0.min(b.to.0), b.from.0.max(b.to.0));
                let (y0, y1) = (b.from.1.min(b.to.1) - t.scroll, b.from.1.max(b.to.1) - t.scroll);
                let q = rect(left + x0, top + y0, x1 - x0, y1 - y0);
                r = r.and_then(|()| c.rrect(q, 4.0, look.accent, 0.18));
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
                let mw = c.measure(1900, Font::Heading, m)?;
                c.label(1900, Font::Heading, m, rect(left + (g.w - mw) / 2.0, top + g.h / 2.0 - 20.0, g.w, 40.0), dim)?;
            }
            let max = g.max_scroll(t.len());
            if max > 0.0 {
                let bh = (g.h * g.h / (g.h + max)).max(32.0);
                let y = top + (g.h - bh) * (t.scroll / max).clamp(0.0, 1.0);
                c.rrect(rect(left + g.w - 9.0, y, 6.0, bh), 3.0, fg, 0.30)?;
            }
            if win.preview {
                let x = lw - PREVIEW;
                c.rrect(rect(x, top, 1.0, g.h), 0.0, fg, 0.08)?;
                if let Some(e) = &focus {
                    let pr = rect(x + 24.0, BAR + 16.0, 212.0, 190.0);
                    if e.is_dir() {
                        folder(&c, rect(x + 70.0, BAR + 56.0, 120.0, 98.0), e.is_hidden())?;
                    } else {
                        fit(&c, preview.as_ref(), pr, 1.0);
                    }
                    let y = BAR + 222.0;
                    c.label(1910, Font::Title, &e.name, rect(x + 20.0, y, 220.0, 24.0), fg)?;
                    let size = match (e.is_dir(), win.peek.as_ref().and_then(|p| p.folder)) {
                        (false, _) => human_size(e.size),
                        (true, Some(f)) => folder_size(f),
                        (true, None) => "--".into(),
                    };
                    for (i, (k, v)) in [("Kind", kind(e)), ("Size", size), ("Modified", local_time(e.modified))]
                        .into_iter()
                        .enumerate()
                    {
                        let yy = y + 34.0 + i as f32 * 24.0;
                        c.label(1911 + i as u64, Font::Small, k, rect(x + 20.0, yy, 70.0, 22.0), dim)?;
                        c.label(1921 + i as u64, Font::Small, &v, rect(x + 92.0, yy, 150.0, 22.0), fg)?;
                    }
                }
            }
            if field == Field::Batch {
                let y = lh - STATUS - 46.0;
                c.rrect(rect(left, y, g.w, 46.0), 0.0, control, 1.0)?;
                let hint = "New name   # number   * old name   old=>new replaces";
                let hw = c.measure(1960, Font::Small, hint)?;
                c.label(1961, Font::Small, hint, rect(left + g.w - hw - 18.0, y, hw + 4.0, 46.0), dim)?;
                let fw = (g.w - hw - 60.0).max(120.0);
                ui::field_box(&mut c, 1962, edit, rect(left + 20.0, y + 9.0, fw, 28.0), bg, fg, look.accent)?;
            }
            // Path bar and status
            let sy = lh - STATUS;
            c.rrect(rect(SIDE, sy, lw - SIDE, 1.0), 0.0, fg, 0.08)?;
            let msg = if !win.status.is_empty() {
                win.status.clone()
            } else {
                let mut m = match t.len() {
                    1 => "1 item".to_string(),
                    n => format!("{n} items"),
                };
                if !t.selected.is_empty() {
                    m = format!("{} of {m} selected, {}", t.selected.len(), human_size(t.selected_bytes()));
                }
                if t.loading {
                    m += "  •  Loading…";
                }
                if win.running > 0 {
                    m += "  •  Working…";
                }
                m
            };
            let mw = c.measure(1950, Font::Small, &msg)?;
            c.label(1951, Font::Small, &msg, rect(lw - 18.0 - mw, sy, mw + 6.0, STATUS), dim)?;
            let parts = file_system::crumbs(&t.path);
            let mut widths = vec![];
            for (i, p) in parts.iter().enumerate() {
                widths.push(c.measure(1610 + i as u64, Font::Small, &p.0)?.min(160.0));
            }
            // Long paths drop leading segments; the folder itself always stays.
            let room = lw - SIDE - mw - 60.0;
            let mut skip = 0;
            while skip + 1 < parts.len() && widths[skip..].iter().map(|w| w + 42.0).sum::<f32>() > room {
                skip += 1;
            }
            let mut x = SIDE + 20.0;
            for (i, p) in parts.iter().enumerate().skip(skip) {
                let w = widths[i];
                if hot == Hot::Crumb(p.1.clone()) {
                    c.rrect(rect(x - 6.0, sy + 4.0, w + 32.0, STATUS - 8.0), 7.0, fg, 0.07)?;
                }
                if i == 0 {
                    c.label(1660, Font::Icon, "\u{EDA2}", rect(x, sy, 20.0, STATUS), dim)?;
                } else {
                    folder(&c, rect(x, sy + 8.0, 15.0, 12.0), false)?;
                }
                let ink = if i + 1 == parts.len() { fg } else { dim };
                c.label(1630 + i as u64, Font::Small, &p.0, rect(x + 21.0, sy, 160.0, STATUS), ink)?;
                if i + 1 < parts.len() {
                    c.label(1680 + i as u64, Font::Small, "›", rect(x + w + 28.0, sy, 12.0, STATUS), dim)?;
                }
                crumbs.push((x - 6.0, x + w + 28.0, p.1.clone()));
                x += w + 42.0;
            }
            if win.quick
                && let Some(e) = &focus
            {
                let look_at = Overlay { win, e, big: large.as_ref(), bg, fg, dim, control, size: (lw, lh) };
                look_at.draw(&mut c)?;
            }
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

fn folder_size((bytes, files, dirs, done): (u64, u64, u64, bool)) -> String {
    let more = if done { "" } else { "…" };
    format!("{}, {} items{more}", human_size(bytes), files + dirs)
}

/// Quick Look: the focused item, large, over the dimmed window.
struct Overlay<'a> {
    win: &'a Win,
    e: &'a Entry,
    big: Option<&'a ID2D1Bitmap1>,
    bg: ui::Rgb,
    fg: ui::Rgb,
    dim: ui::Rgb,
    control: ui::Rgb,
    size: (f32, f32),
}

impl Overlay<'_> {
    fn draw(&self, c: &mut Canvas) -> Result<()> {
        let (w, h) = self.size;
        c.rrect(rect(0.0, 0.0, w, h), 0.0, [0.0; 3], 0.45)?;
        let (bw, bh) = ((w - 120.0).min(900.0), h - 90.0);
        let (x, y) = ((w - bw) / 2.0, (h - bh) / 2.0);
        c.rrect(rect(x, y, bw, bh), 16.0, self.bg, 1.0)?;
        c.rrect(rect(x, y, bw, 46.0), 16.0, self.control, 1.0)?;
        c.rrect(rect(x, y + 30.0, bw, 16.0), 0.0, self.control, 1.0)?;
        c.label(1970, Font::Title, &self.e.name, rect(x + 20.0, y, bw - 260.0, 46.0), self.fg)?;
        let peek = self.win.peek.as_ref();
        let info = match (self.e.is_dir(), peek.and_then(|p| p.folder)) {
            (false, _) => format!("{}  •  {}", kind(self.e), human_size(self.e.size)),
            (true, Some(f)) => folder_size(f),
            (true, None) => "Counting…".into(),
        };
        let iw = c.measure(1971, Font::Small, &info)?;
        c.label(1972, Font::Small, &info, rect(x + bw - iw - 20.0, y, iw + 4.0, 46.0), self.dim)?;
        let body = rect(x + 24.0, y + 62.0, bw - 48.0, bh - 86.0);
        if self.e.is_dir() {
            let s = 220.0f32.min(bh - 140.0);
            folder(c, rect(x + (bw - s) / 2.0, y + (bh - s * 0.82) / 2.0 + 20.0, s, s * 0.82), self.e.is_hidden())?;
        } else if let Some(lines) = peek.and_then(|p| p.text.as_ref()).filter(|l| !l.is_empty()) {
            // SAFETY: balanced clip.
            unsafe { c.dc.PushAxisAlignedClip(&body, D2D1_ANTIALIAS_MODE_ALIASED) };
            let mut r = Ok(());
            for (i, l) in lines.iter().enumerate() {
                let ly = body.top + i as f32 * 19.0;
                if ly > body.bottom {
                    break;
                }
                let lr = rect(body.left, ly, body.right - body.left, 19.0);
                r = r.and_then(|()| c.label(6000 + i as u64, Font::Mono, l, lr, self.fg).map(|_| ()));
            }
            // SAFETY: balanced even after an error.
            unsafe { c.dc.PopAxisAlignedClip() };
            r?;
        } else {
            fit(c, self.big, body, 1.0);
        }
        Ok(())
    }
}

/// Vector folder in our own style: tab, back plate, lighter front plate.
fn folder(c: &Canvas, r: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F, hidden: bool) -> Result<()> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let a = if hidden { 0.55 } else { 1.0 };
    let k = w * 0.10;
    c.rrect(rect(r.left, r.top, w * 0.46, h * 0.5), k, [0.20, 0.55, 0.90], a)?;
    c.rrect(rect(r.left, r.top + h * 0.12, w, h * 0.80), k, [0.20, 0.55, 0.90], a)?;
    c.rrect(rect(r.left, r.top + h * 0.26, w, h * 0.74), k, [0.40, 0.74, 0.99], a)?;
    c.rrect(rect(r.left + k * 0.6, r.top + h * 0.26, w - k * 1.2, (h * 0.03).max(0.6)), 0.5, [0.78, 0.92, 1.0], a)
}

fn background(dark: bool) -> [f32; 3] {
    if dark { [0.115, 0.115, 0.125] } else { [1.0, 1.0, 1.0] }
}

fn tabs_height(n: usize) -> f32 {
    if n > 1 { 36.0 } else { 0.0 }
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
