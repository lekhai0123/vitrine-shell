//! Layout, hit testing and painting. Everything is in logical pixels; only visible rows are touched.
use crate::icons::{self, Kind};
use crate::model::{Geo, Mode, Tab};
use crate::places::{self, Data, Layout, Place, Section};
use crate::tags;
use crate::work::{Image, ImageKey, Images, Wake};
use crate::{WM_BG, Win};
use file_system::{Entry, SortBy, human_size, local_time};
use glass_engine::Frame;
use glass_engine::panel::Panel;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use theme::Spring;
use ui::chrome::{self, BAR, Button, CORNER, INSET, Ink, background, sidebar};
use ui::lang::{fill, t as tr};
use ui::{Canvas, Font, Look, Text, rect};
use windows::Win32::Foundation::{HANDLE, HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsZoomed, SetPropW};
use windows::core::{Result, w};

const ROW: f32 = 30.0;

/// Height of a sidebar place: drives also show a usage bar and its numbers.
fn place_height(p: &Place) -> f32 {
    if p.space.is_some() { ROW + 22.0 } else { ROW }
}
const HEAD: f32 = 28.0;
/// Header of each pane in split view.
const PANE: f32 = 34.0;
const STATUS: f32 = 30.0;
const PREVIEW: f32 = 260.0;
const COLUMN: f32 = 200.0;
const IMAGE_BUDGET: usize = 64 << 20;

// For the start-up timing log: whether the newest window already had its first frame with entries.
thread_local!(pub static FIRST_TOLD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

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
    /// The pane that is not active, and the item there.
    Other(Option<usize>),
    Back,
    Forward,
    Mode(Mode),
    Preview,
    Split,
    Sidebar,
    /// Edge of the sidebar, and the gap between two panes.
    SideEdge,
    PaneEdge,
    Crumb(PathBuf),
    /// Breadcrumb bar of the inactive pane.
    OtherUp,
    Sheet(crate::compare::Button),
    NewFolder,
    More,
    /// Switches the search field between this folder and everywhere.
    Scope,
    Compare,
    Address,
    Filter,
    Field,
    Sort(SortBy),
    Tab(usize),
    CloseTab(usize),
    NewTab,
    Place(usize),
    Section(&'static str),
    /// Recent file on the overview page.
    Recent(usize),
    /// Colour in the sidebar.
    Tag(usize),
    CopyAcross,
    MoveAcross,
    SwapPanes,
    ClosePane,
    /// Quick Look overlay.
    Quick,
    Column(PathBuf),
    Close,
    Minimize,
    Maximize,
    /// Title-bar area.
    Drag,
}

/// Two panes: which one is active, and the share of the left one.
#[derive(Clone, Copy, PartialEq)]
pub struct Split {
    pub right: bool,
    pub ratio: f32,
}

pub struct Ui {
    /// Taken out while painting so the rest of the state can be borrowed.
    panel: Option<Panel>,
    look: Look,
    text: Text,
    pub scale: f32,
    px: (u32, u32),
    /// Transparent border for the shadow, logical; none while maximised.
    pub inset: f32,
    images: Images,
    cache: HashMap<ImageKey, Option<ID2D1Bitmap1>>,
    /// Insertion order for eviction, with byte sizes.
    lru: std::collections::VecDeque<(ImageKey, usize)>,
    bytes: usize,
    asked: HashSet<ImageKey>,
    pub data: Data,
    place_tx: (Sender<Data>, Wake),
    pub layout: Layout,
    pub split: Option<Split>,
    pub side_scroll: f32,
    pub over_scroll: f32,
    over_height: f32,
    pub hot: Hot,
    spring: Spring,
    crumbs: Vec<(f32, f32, PathBuf)>,
    /// Click targets recorded while painting; later ones lie on top.
    hits: Vec<(D2D_RECT_F, Hot)>,
    /// Where the text field being edited was drawn, and its text slot.
    pub field_at: std::cell::Cell<Option<(D2D_RECT_F, u64)>>,
}

fn inside(r: &D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

impl Ui {
    pub fn new(hwnd: HWND, w: u32, h: u32, scale: f32, images: Images, place_tx: (Sender<Data>, Wake)) -> Result<Self> {
        let look = Look::current();
        // The sidebar uses the cached wallpaper: no capture for a window that stays open all day, and it
        // remains visible in screenshots.
        let panel = Panel::new(hwnd, w.max(1), h.max(1), sidebar(&look), look.palette, WM_BG)?;
        let mut me = Self {
            panel: Some(panel),
            look,
            text: Text::new()?,
            scale,
            px: (w, h),
            inset: INSET,
            images,
            cache: HashMap::new(),
            lru: Default::default(),
            bytes: 0,
            asked: HashSet::new(),
            data: Data::default(),
            place_tx,
            layout: Layout::load(),
            split: None,
            side_scroll: 0.0,
            over_scroll: 0.0,
            over_height: 0.0,
            hot: Hot::None,
            spring: Spring::new(0.0, 22.0),
            crumbs: vec![],
            hits: vec![],
            field_at: Default::default(),
        };
        me.place();
        Ok(me)
    }
    /// Width of the sidebar right now.
    fn side(&self) -> f32 {
        if self.layout.sidebar { self.layout.width } else { 0.0 }
    }
    /// Outline of the window and of the glass inside it.
    pub fn place(&mut self) {
        let (k, i) = (self.scale, self.inset);
        let (w, h) = self.size();
        let side = self.side();
        let bg = background(self.look.dark);
        if let Some(p) = &mut self.panel {
            // Runs past the window on three sides, so only the edge towards the content is glass-like.
            let far = 60.0;
            let r = [(i - far) * k, -far * k, (side + far) * k, (h + 2.0 * far) * k];
            p.set_rect(if side > 0.0 { r } else { [-900.0, -900.0, 1.0, 1.0] }, 0.0);
            p.set_shape(0.0, 0.8);
            p.set_solid(Some(bg));
            let rect = [i * k, 0.0, w * k, h * k];
            let (radius, sigma) = if i > 0.0 { (CORNER * k, 4.0 * k) } else { (0.0, 0.0) };
            p.set_frame((i > 0.0).then_some(Frame { rect, radius, sigma, alpha: 0.30 }));
        }
    }
    pub fn dark(&self) -> bool {
        self.look.dark
    }
    pub fn resize(&mut self, w: u32, h: u32, zoomed: bool) {
        let inset = if zoomed { 0.0 } else { INSET };
        if self.px == (w, h) && self.inset == inset {
            return;
        }
        self.inset = inset;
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
            if tx.send(places::gather()).is_ok() {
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
    /// Visible window, without the shadow border.
    fn size(&self) -> (f32, f32) {
        (self.px.0 as f32 / self.scale - 2.0 * self.inset, self.px.1 as f32 / self.scale - self.inset)
    }
    /// Logical position inside the visible window.
    pub fn local(&self, x: i32, y: i32) -> (f32, f32) {
        (x as f32 / self.scale - self.inset, y as f32 / self.scale)
    }

    /// Left edge and width of a pane.
    fn pane(&self, active: bool, preview: bool) -> (f32, f32) {
        let left = self.side();
        let w = (self.size().0 - left - if preview { PREVIEW } else { 0.0 }).max(120.0);
        match self.split {
            None => (left, w),
            Some(s) => {
                let a = (w * s.ratio).clamp(60.0, w - 60.0);
                if s.right == active { (left + a, w - a) } else { (left, a) }
            }
        }
    }
    /// Left edge, top edge and geometry of a list.
    fn area_of(&self, active: bool, mode: Mode, preview: bool, tabs: usize) -> (f32, f32, Geo) {
        let (mut left, mut w) = self.pane(active, preview);
        let mut top = BAR + tabs_height(tabs);
        // Ancestor columns need the full width.
        let mode = self.mode(mode);
        if self.split.is_some() {
            top += PANE;
        }
        if mode == Mode::Columns {
            left += 2.0 * COLUMN;
            w -= 2.0 * COLUMN;
        }
        top += if mode == Mode::List { HEAD } else { 4.0 };
        (left, top, Geo::new(mode, w.max(80.0), (self.size().1 - top - STATUS).max(20.0)))
    }
    fn area(&self, mode: Mode, preview: bool, tabs: usize) -> (f32, f32, Geo) {
        self.area_of(true, mode, preview, tabs)
    }
    /// Mode actually used: no column view in split panes.
    fn mode(&self, m: Mode) -> Mode {
        if self.split.is_some() && m == Mode::Columns { Mode::List } else { m }
    }
    pub fn list_origin(&self, s: &Win) -> (f32, f32) {
        let (l, t, _) = self.area(s.mode, s.preview, s.tabs.len());
        (l, t)
    }
    /// Whether a client x lies in the name column of the list.
    /// Byte index under the pointer in the field being edited.
    pub fn caret_at(&mut self, e: &ui::edit::Edit, x: i32) -> Option<usize> {
        let (r, slot) = self.field_at.get()?;
        let x = self.local(x, 0).0;
        ui::caret_at(&mut self.text, slot, e, r, x).ok()
    }
    pub fn on_name(&self, s: &Win, x: i32) -> bool {
        let (left, _, g) = self.area(s.mode, s.preview, s.tabs.len());
        self.local(x, 0).0 < left + columns(g.w)[1]
    }
    /// Client rectangle of a list position, physical pixels.
    pub fn item_rect(&self, s: &Win, pos: usize) -> RECT {
        let (left, top, g) = self.area(s.mode, s.preview, s.tabs.len());
        let (x, y) = g.cell(pos, s.tab().scroll);
        let k = |v: f32| (v * self.scale) as i32;
        let x = x + self.inset;
        RECT { left: k(left + x), top: k(top + y), right: k(left + x + g.cell_w), bottom: k(top + y + g.cell_h) }
    }
    pub fn geo(&self, mode: Mode, preview: bool, tabs: usize) -> Geo {
        self.area(mode, preview, tabs).2
    }
    pub fn other_geo(&self, s: &Win) -> Geo {
        self.area_of(false, s.mode, s.preview, s.tabs.len()).2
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
    /// Where the pointer is for scrolling purposes.
    pub fn over_sidebar(&self, x: i32, y: i32) -> bool {
        let _ = y;
        self.local(x, 0).0 < self.side()
    }
    pub fn scroll_side(&mut self, d: f32, tags: usize) {
        let rows = self.rows(tags).last().map_or(0.0, |r| r.1 + ROW);
        let max = (rows - (self.size().1 - BAR - 12.0)).max(0.0);
        self.side_scroll = (self.side_scroll + d).clamp(0.0, max);
    }
    pub fn scroll_over(&mut self, d: f32) {
        let max = (self.over_height - (self.size().1 - BAR - STATUS)).max(0.0);
        self.over_scroll = (self.over_scroll + d).clamp(0.0, max);
    }
    /// Pointer dragging one of the two dividers.
    pub fn drag_edge(&mut self, what: &Hot, x: i32, preview: bool) {
        let x = self.local(x, 0).0;
        match what {
            Hot::SideEdge => self.layout.width = x.clamp(160.0, 360.0).min(self.size().0 * 0.5),
            Hot::PaneEdge => {
                let left = self.side();
                let w = (self.size().0 - left - if preview { PREVIEW } else { 0.0 }).max(120.0);
                self.layout.ratio = ((x - left) / w).clamp(0.2, 0.8);
            }
            _ => {}
        }
        self.place();
    }

    /// Sidebar rows: (what, y from the top of the list).
    fn rows(&self, tags: usize) -> Vec<(Row, f32)> {
        let mut out = vec![];
        let mut y = 0.0;
        for s in [Section::Top, Section::Favorites, Section::Locations] {
            if s != Section::Top {
                y += 10.0;
                out.push((Row::Head(s.name()), y));
                y += 26.0;
                if self.layout.collapsed.contains(s.name()) {
                    continue;
                }
            }
            for (i, p) in self.data.places.iter().enumerate().filter(|p| p.1.section == s) {
                out.push((Row::Place(i), y));
                y += place_height(p);
            }
        }
        if tags > 0 {
            y += 10.0;
            out.push((Row::Head("Tags"), y));
            y += 26.0;
            if !self.layout.collapsed.contains("Tags") {
                for t in 0..tags {
                    out.push((Row::Tag(t), y));
                    y += ROW;
                }
            }
        }
        out
    }

    pub fn hit(&self, s: &Win, x: i32, y: i32) -> Hot {
        let (x, y) = self.local(x, y);
        let (w, h) = self.size();
        if s.sheet.is_some() {
            let hit = self.hits.iter().rev().find(|t| matches!(t.1, Hot::Sheet(_)) && inside(&t.0, x, y));
            return hit.map_or(Hot::None, |t| t.1.clone());
        }
        if s.quick {
            return Hot::Quick;
        }
        match chrome::button_at(x, y) {
            Some(Button::Close) => return Hot::Close,
            Some(Button::Minimize) => return Hot::Minimize,
            Some(Button::Maximize) => return Hot::Maximize,
            None => {}
        }
        let side = self.side();
        if side > 0.0 && (x - side).abs() < 4.0 && y > BAR {
            return Hot::SideEdge;
        }
        if let Some((_, hot)) = self.hits.iter().rev().find(|t| inside(&t.0, x, y)) {
            return hot.clone();
        }
        if x < side {
            return if y < BAR { Hot::Drag } else { Hot::None };
        }
        if y < BAR {
            return if s.field == Field::Address && x < w - 420.0 { Hot::Field } else { Hot::Drag };
        }
        let tabs = tabs_height(s.tabs.len());
        if y < BAR + tabs {
            let tw = tab_width(s.tabs.len(), w - side);
            let i = ((x - side) / tw) as usize;
            if i < s.tabs.len() {
                return if x - side > (i + 1) as f32 * tw - 26.0 { Hot::CloseTab(i) } else { Hot::Tab(i) };
            }
            return Hot::NewTab;
        }
        if y > h - STATUS {
            return match self.crumbs.iter().find(|c| x >= c.0 && x < c.1) {
                Some(c) => Hot::Crumb(c.2.clone()),
                None => Hot::None,
            };
        }
        if let Some(sp) = self.split {
            let (al, aw) = self.pane(true, s.preview);
            let edge = if sp.right { al } else { al + aw };
            if (x - edge).abs() < 4.0 {
                return Hot::PaneEdge;
            }
            if x < al || x >= al + aw {
                let (ol, ow) = self.pane(false, s.preview);
                if x >= ol + ow || x < ol {
                    return Hot::None;
                }
                let (left, top, g) = self.area_of(false, s.mode, s.preview, s.tabs.len());
                let at = s.tab().peer.as_ref().and_then(|t| g.hit(t.len(), t.scroll, x - left, y - top));
                return Hot::Other(at);
            }
        }
        if places::is_overview(&s.tab().path) {
            return Hot::None;
        }
        let (left, top, g) = self.area(s.mode, s.preview, s.tabs.len());
        let mode = self.mode(s.mode);
        if mode == Mode::Columns && x < left {
            let i = ((x - side) / COLUMN) as usize;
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
        if mode == Mode::List && y < top {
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
            Some(_) if s.field == Field::Batch && y > h - STATUS - 46.0 => Hot::Field,
            Some(i) if s.field == Field::Rename(i) => Hot::Field,
            Some(i) => Hot::Item(i),
            None => Hot::Blank,
        }
    }

    /// Cached image for an entry, requesting it when missing.
    fn image(&mut self, dir: &Path, e: &Entry, big: bool) -> Option<ID2D1Bitmap1> {
        let size = if big { (96.0 * self.scale) as u32 } else { (20.0 * self.scale).max(32.0) as u32 };
        let ext = e.ext();
        let own = matches!(ext.as_str(), "exe" | "lnk" | "ico" | "url" | "appref-ms");
        let generic = ImageKey::Type(if e.is_dir() { "\\".into() } else { ext.clone() }, size);
        if (big && !e.is_dir()) || own {
            let k = ImageKey::File(dir.join(&e.name), size);
            if let Some(b) = self.lookup(k) {
                return Some(b);
            }
        }
        if let Some(b) = self.lookup(generic.clone()) {
            return Some(b);
        }
        // Some associations (packaged apps) have no icon by extension alone: ask the file itself.
        if matches!(self.cache.get(&generic), Some(None)) && !e.is_dir() {
            return self.lookup(ImageKey::File(dir.join(&e.name), size));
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
    /// Images of the visible rows of a list.
    fn images(&mut self, t: &Tab, range: std::ops::Range<usize>, big: bool) -> Vec<Option<ID2D1Bitmap1>> {
        range
            .map(|i| {
                // Plain folders are drawn as vectors.
                let e = t.at(i).filter(|e| !e.is_dir())?;
                self.image(&t.path, e, big)
            })
            .collect()
    }
}

enum Row {
    Head(&'static str),
    Place(usize),
    Tag(usize),
}

fn tab_width(n: usize, w: f32) -> f32 {
    ((w - 44.0) / n.max(1) as f32).clamp(60.0, 320.0)
}

/// Column starts: name, modified, kind, size. Narrow panes drop columns from the right.
fn columns(w: f32) -> [f32; 4] {
    let size = if w > 330.0 { w - 106.0 } else { w };
    let kind = if w > 520.0 { size - 90.0 } else { size };
    let modified = if w > 430.0 { kind - 150.0 } else { kind };
    [0.0, modified.max(0.0), kind.max(0.0), size.max(0.0)]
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
fn column_first(p: &Path, s: &Win, e: &[Entry], o: &[u32], g: &Geo) -> usize {
    let rows = (g.h / g.cell_h) as usize;
    let name =
        s.tab().path.strip_prefix(p).ok().and_then(|r| r.iter().next()).map(|n| n.to_string_lossy().into_owned());
    let at = name.and_then(|n| o.iter().position(|i| e[*i as usize].name == n)).unwrap_or(0);
    (at + 1).saturating_sub(rows)
}

pub fn kind(e: &Entry) -> String {
    match (e.is_dir(), e.is_link()) {
        (true, true) => tr("Link").into(),
        (true, false) => tr("Folder").into(),
        _ => {
            let x = e.ext();
            if x.is_empty() { tr("File").into() } else { x.to_uppercase() }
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
            if !FIRST_TOLD.replace(true) {
                platform_windows::log::mark("explorer: first frame with entries");
            }
        }
    }
}

struct List<'a> {
    t: &'a Tab,
    left: f32,
    top: f32,
    g: Geo,
    mode: Mode,
    active: bool,
    range: std::ops::Range<usize>,
    imgs: &'a [Option<ID2D1Bitmap1>],
    renamed: &'a HashMap<usize, String>,
    /// Text layout cache slots of this list start here.
    slot: u64,
}

fn draw(s: &mut Win) -> Result<()> {
    let (lw, lh) = s.ui.size();
    let ntabs = s.tabs.len();
    let mode = s.ui.mode(s.mode);
    let overview = places::is_overview(&s.tab().path);
    let (left, top, g) = s.ui.area(s.mode, s.preview, ntabs);
    let range = g.visible(s.tab().len(), s.tab().scroll);
    // Images are resolved before drawing because requests need `&mut Ui`.
    let big = mode == Mode::Grid;
    let imgs = s.ui.images(&s.tabs[s.cur], range.clone(), big);
    let mut other = None;
    if let Some(p) = &s.tabs[s.cur].peer {
        let (l, t, og) = s.ui.area_of(false, s.mode, s.preview, ntabs);
        let r = og.visible(p.len(), p.scroll);
        other = Some((l, t, og, r.clone(), s.ui.images(p, r, big)));
    }
    let focus = s.tab().focus.and_then(|f| s.tab().at(f).cloned());
    let dir = s.tab().path.clone();
    let mut thumb = |on: bool, size: f32| match &focus {
        Some(e) if on && !e.is_dir() => {
            let k = ImageKey::File(dir.join(&e.name), (size * s.ui.scale) as u32);
            s.ui.lookup(k)
        }
        _ => None,
    };
    let preview = thumb(s.preview, 220.0);
    let large = thumb(s.quick, 640.0);
    let mut recent = vec![];
    if overview {
        for r in s.ui.data.recent.clone() {
            let dir = r.path.is_dir();
            let k = ImageKey::File(r.path.clone(), (20.0 * s.ui.scale).max(32.0) as u32);
            recent.push((dir, if dir { None } else { s.ui.lookup(k) }));
        }
    }
    let (scale, look, hot, inset) = (s.ui.scale, s.ui.look.clone(), s.ui.hot.clone(), s.ui.inset);
    let dark = look.dark;
    let ink = Ink::new(&look);
    let mut text = std::mem::replace(&mut s.ui.text, Text::new()?);
    let Some(mut panel) = s.ui.panel.take() else { return Ok(()) };
    panel.set_palette(look.palette);
    // SAFETY: own window queries.
    let (active, zoomed) = unsafe { (GetForegroundWindow() == s.hwnd, IsZoomed(s.hwnd).as_bool()) };
    let mut hits = vec![];
    let mut crumbs = vec![];
    let mut sheet_view = None;
    let mut over_height = s.ui.over_height;
    let side = s.ui.side();
    let result;
    {
        let win = &*s;
        let renamed: HashMap<usize, String> = s.batch_names().into_iter().collect();
        let none = HashMap::new();
        result = panel.render(|dc| {
            let m = windows_numerics::Matrix3x2 {
                M11: scale,
                M12: 0.0,
                M21: 0.0,
                M22: scale,
                M31: inset * scale,
                M32: 0.0,
            };
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { dc.SetTransform(&m) };
            let mut c = Canvas { dc, text: &mut text };
            if side > 0.0 {
                draw_side(&mut c, win, &ink, &hot, lh, &mut hits)?;
                // Where glass meets content.
                c.line(side, 0.0, side + 1.0, lh, ink.fg, if dark { 0.18 } else { 0.10 })?;
            }
            let over = matches!(hot, Hot::Close | Hot::Minimize | Hot::Maximize);
            chrome::lights(&mut c, over, active, zoomed, true, dark)?;
            toolbar(&mut c, win, &ink, &hot, (lw, side), &mut hits)?;
            if ntabs > 1 {
                tab_bar(&mut c, win, &ink, &hot, side, lw)?;
            }
            if win.ui.split.is_some() {
                pane_headers(&mut c, win, &ink, &hot, lh, &mut hits)?;
            }
            if overview {
                over_height = draw_overview(&mut c, win, &ink, &hot, &recent, lh, &mut hits)?;
            } else {
                if mode == Mode::Columns {
                    ancestor_columns(&mut c, win, &ink, side, top, &g)?;
                }
                let l = List {
                    t: &win.tabs[win.cur],
                    left,
                    top,
                    g,
                    mode,
                    active: true,
                    range: range.clone(),
                    imgs: &imgs,
                    renamed: &renamed,
                    slot: 4000,
                };
                list(&mut c, win, &ink, &hot, &l)?;
            }
            if let (Some((l, t, og, r, im)), Some(p)) = (&other, &win.tabs[win.cur].peer)
                && !places::is_overview(&p.path)
            {
                let l = List {
                    t: p,
                    left: *l,
                    top: *t,
                    g: *og,
                    mode,
                    active: false,
                    range: r.clone(),
                    imgs: im,
                    renamed: &none,
                    slot: 14_000,
                };
                list(&mut c, win, &ink, &hot, &l)?;
            }
            if win.preview {
                info(&mut c, win, &ink, focus.as_ref(), preview.as_ref(), (lw, lh, top))?;
            }
            if win.field == Field::Batch {
                let y = lh - STATUS - 46.0;
                c.rrect(rect(left, y, g.w, 46.0), 0.0, ink.control, 1.0)?;
                let hint = tr("New name   # number   * old name   old=>new replaces");
                let hw = c.measure(1960, Font::Small, hint)?;
                c.label(1961, Font::Small, hint, rect(left + g.w - hw - 18.0, y, hw + 4.0, 46.0), ink.dim)?;
                let fw = (g.w - hw - 60.0).max(120.0);
                let r = rect(left + 20.0, y + 9.0, fw, 28.0);
                ui::field_box(&mut c, 1962, &win.edit, r, ink.bg, ink.fg, ink.accent)?;
            }
            status(&mut c, win, &ink, &hot, (lw, lh, side, overview), &mut crumbs)?;
            if win.quick
                && let Some(e) = &focus
            {
                Overlay {
                    win,
                    e,
                    big: large.as_ref(),
                    ink,
                    size: (lw, lh),
                    radius: if inset > 0.0 { CORNER } else { 0.0 },
                }
                .draw(&mut c)?;
            }
            if let Some(s) = &win.sheet {
                let radius = if inset > 0.0 { CORNER } else { 0.0 };
                sheet_view = Some(s.draw(&mut c, &ink, &hot, (lw, lh), radius, &mut hits)?);
            }
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::identity()) };
            Ok(())
        });
    }
    s.ui.panel = Some(panel);
    s.ui.text = text;
    s.ui.crumbs = crumbs;
    s.ui.hits = hits;
    s.ui.over_height = over_height;
    if let (Some(c), Some(v)) = (&mut s.sheet, sheet_view) {
        c.drawn(v);
    }
    result
}

fn draw_side(
    c: &mut Canvas,
    win: &Win,
    ink: &Ink,
    hot: &Hot,
    lh: f32,
    hits: &mut Vec<(D2D_RECT_F, Hot)>,
) -> Result<()> {
    let u = &win.ui;
    let w = u.side();
    let used = win.tags.used();
    let here = &win.tab().path;
    let clip = rect(0.0, BAR, w, lh - BAR - 6.0);
    // SAFETY: balanced clip.
    unsafe { c.dc.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED) };
    let mut body = || -> Result<()> {
        for (n, (row, y)) in u.rows(used.len()).into_iter().enumerate() {
            let y = BAR + 4.0 + y - u.side_scroll;
            if y > lh || y + 40.0 < BAR {
                continue;
            }
            let slot = 1000 + n as u64;
            let clipped = |r: D2D_RECT_F| D2D_RECT_F { top: r.top.max(BAR), ..r };
            match row {
                Row::Head(name) => {
                    let r = rect(8.0, y, w - 16.0, 24.0);
                    hits.push((clipped(r), Hot::Section(name)));
                    c.label(slot, Font::SmallBold, tr(name), rect(18.0, y, w - 60.0, 24.0), ink.dim)?;
                    if *hot == Hot::Section(name) || u.layout.collapsed.contains(name) {
                        let g = if u.layout.collapsed.contains(name) { "\u{E76C}" } else { "\u{E70D}" };
                        c.glyph(slot + 60, rect(w - 34.0, y + 4.0, 16.0, 16.0), 0.62, g, ink.dim, 1.0)?;
                    }
                }
                Row::Place(i) => {
                    let p = &u.data.places[i];
                    // The whole row, the usage numbers below the bar included, is one target and one highlight.
                    let tall = place_height(p);
                    let r = rect(8.0, y, w - 16.0, tall - 2.0);
                    hits.push((clipped(r), Hot::Place(i)));
                    let on = p.path == *here;
                    if on {
                        c.rrect(r, 8.0, ink.fg, 0.11)?;
                    } else if *hot == Hot::Place(i) {
                        c.rrect(r, 8.0, ink.fg, 0.055)?;
                    }
                    let col = p.kind.color();
                    let cy = y + 14.0;
                    if p.kind == Kind::Plain {
                        icons::folder(c, slot + 120, rect(18.0, cy - 7.5, 19.0, 15.0), Kind::Plain, false)?;
                    } else {
                        c.glyph(slot + 120, rect(17.0, cy - 10.0, 20.0, 20.0), 0.86, p.kind.glyph(), col, 1.0)?;
                    }
                    let f = if on { Font::Title } else { Font::Body };
                    c.label(slot, f, &p.label, rect(46.0, y, w - 62.0, 28.0), ink.fg)?;
                    if let Some((free, total)) = p.space {
                        let k = 1.0 - free as f32 / total as f32;
                        bar(c, rect(46.0, y + 28.0, w - 72.0, 3.0), k, ink)?;
                        let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
                        let s = format!("{:.0}%  ·  {:.0} / {:.0} GB", k * 100.0, gb(total - free), gb(total));
                        c.label(slot + 140, Font::Small, &s, rect(46.0, y + 33.0, w - 72.0, 16.0), ink.dim)?;
                    }
                }
                Row::Tag(t) => {
                    let (name, col) = tags::COLORS[used[t]];
                    let r = rect(8.0, y, w - 16.0, ROW - 2.0);
                    hits.push((clipped(r), Hot::Tag(used[t])));
                    if *hot == Hot::Tag(used[t]) {
                        c.rrect(r, 8.0, ink.fg, 0.055)?;
                    }
                    c.rrect(rect(21.0, y + 8.0, 12.0, 12.0), 6.0, col, 1.0)?;
                    c.label(slot, Font::Body, name, rect(46.0, y, w - 62.0, 28.0), ink.fg)?;
                }
            }
        }
        Ok(())
    };
    let r = body();
    // SAFETY: balanced even after an error.
    unsafe { c.dc.PopAxisAlignedClip() };
    r
}

/// Used space. Turns amber and red when little is left.
fn bar(c: &Canvas, r: D2D_RECT_F, used: f32, ink: &Ink) -> Result<()> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let col = match used {
        u if u > 0.95 => [0.92, 0.26, 0.21],
        u if u > 0.85 => [0.95, 0.60, 0.10],
        _ => ink.accent,
    };
    c.rrect(r, h / 2.0, ink.fg, 0.12)?;
    c.rrect(rect(r.left, r.top, (w * used.clamp(0.0, 1.0)).max(h), h), h / 2.0, col, 1.0)
}

/// Toolbar: grouped controls in soft capsules.
fn toolbar(
    c: &mut Canvas,
    win: &Win,
    ink: &Ink,
    hot: &Hot,
    (lw, side): (f32, f32),
    hits: &mut Vec<(D2D_RECT_F, Hot)>,
) -> Result<()> {
    let t = win.tab();
    let cy = (BAR - 32.0) / 2.0;
    let toggle = if side > 0.0 { side - 42.0 } else { 84.0 };
    let start = if side > 0.0 { side + 12.0 } else { 128.0 };
    let capsule = |c: &Canvas, x: f32, w: f32| c.rrect(rect(x, cy, w, 32.0), 16.0, ink.control, 1.0);
    let filter = lw - 198.0;
    let modes = filter - 204.0;
    capsule(c, start, 64.0)?;
    capsule(c, modes, 96.0)?;
    capsule(c, modes + 108.0, 84.0)?;
    capsule(c, filter, 186.0)?;
    let acts = modes - 76.0;
    let real = !crate::places::is_overview(&t.path) && !crate::places::is_search(&t.path);
    capsule(c, acts, 64.0)?;
    let split = win.ui.split.is_some();
    let buttons = [
        (toggle, "sidebar", true, Hot::Sidebar, false),
        (start, "\u{E76B}", t.can_back(), Hot::Back, false),
        (start + 32.0, "\u{E76C}", t.can_forward(), Hot::Forward, false),
        (modes, "\u{EA37}", true, Hot::Mode(Mode::List), win.mode == Mode::List),
        (modes + 32.0, "\u{F0E2}", true, Hot::Mode(Mode::Grid), win.mode == Mode::Grid),
        (modes + 64.0, "columns", !split, Hot::Mode(Mode::Columns), win.mode == Mode::Columns && !split),
        (modes + 114.0, "split", true, Hot::Split, split),
        (modes + 148.0, "\u{E946}", true, Hot::Preview, win.preview),
        (acts, "\u{E8F4}", real, Hot::NewFolder, false),
        (acts + 32.0, "\u{E712}", real, Hot::More, false),
    ];
    for (i, (x, glyph, on, id, sel)) in buttons.into_iter().enumerate() {
        let r = rect(x + 2.0, cy + 2.0, 28.0, 28.0);
        if on {
            hits.push((rect(x, cy, 32.0, 32.0), id.clone()));
        }
        if sel {
            c.rrect(r, 14.0, if ink.dark { [0.42; 3] } else { [1.0; 3] }, 1.0)?;
        } else if *hot == id && on {
            c.rrect(r, 14.0, ink.fg, 0.07)?;
        }
        let col = match (sel, on) {
            (true, _) if ink.dark => [1.0; 3],
            (true, _) => ink.accent,
            (_, true) => ink.fg,
            _ => [0.6; 3],
        };
        let shape: Option<&[(f32, bool)]> = match glyph {
            "sidebar" => Some(&[(0.36, true), (0.64, false)]),
            "columns" => Some(&[(0.34, false), (0.33, false), (0.33, false)]),
            "split" => Some(&[(0.5, false), (0.5, false)]),
            _ => None,
        };
        if let Some(p) = shape {
            icons::panes(c, rect(x + 8.0, cy + 10.0, 16.0, 12.0), p, col, if on { 1.0 } else { 0.6 })?;
            continue;
        }
        let gw = c.measure(1500 + i as u64, Font::Icon, glyph)?;
        c.label(1500 + i as u64, Font::Icon, glyph, rect(x + 16.0 - gw / 2.0, cy, 32.0, 32.0), col)?;
    }
    let tx = start + 80.0;
    let room = (modes - 76.0 - tx - 16.0).max(30.0);
    if win.field == Field::Address {
        c.rrect(rect(tx - 4.0, cy, room, 32.0), 10.0, ink.control, 1.0)?;
        let r = rect(tx + 8.0, cy + 2.0, room - 24.0, 28.0);
        hits.push((rect(tx - 4.0, cy, room, 32.0), Hot::Field));
        win.ui.field_at.set(Some((r, 1600)));
        ui::field(c, 1600, &win.edit, r, ink.fg, ink.accent)?;
    } else {
        // The address, as in Explorer: each folder of the path a button; anywhere else in it edits the path.
        let box_r = rect(tx - 4.0, cy, room, 32.0);
        hits.push((box_r, Hot::Address));
        c.rrect(box_r, 10.0, ink.control, 1.0)?;
        if *hot == Hot::Address {
            c.rrect(box_r, 10.0, ink.fg, 0.04)?;
        }
        let mut parts = vec![(tr("Overview").to_string(), PathBuf::from(places::OVERVIEW))];
        if places::is_search(&t.path) {
            parts.push((t.title(), t.path.clone()));
        } else if !places::is_overview(&t.path) {
            parts.extend(file_system::crumbs(&t.path));
        }
        let mut widths = vec![];
        for (i, p) in parts.iter().enumerate() {
            widths.push(c.measure(1800 + i as u64, Font::Body, &p.0)?.min(220.0));
        }
        // Long paths drop leading folders behind "…"; the folder itself always stays.
        let fits = |from: usize| widths[from..].iter().map(|w| w + 26.0).sum::<f32>() + 40.0 <= room;
        let mut skip = 0;
        while skip + 1 < parts.len() && !fits(skip) {
            skip += 1;
        }
        let mut x = tx + 8.0;
        if skip > 0 {
            c.label(1798, Font::Body, "…", rect(x, cy, 16.0, 32.0), ink.dim)?;
            c.label(1799, Font::Body, "›", rect(x + 16.0, cy, 12.0, 32.0), ink.dim)?;
            x += 30.0;
        }
        for (i, p) in parts.iter().enumerate().skip(skip) {
            let w = widths[i];
            let seg = rect(x - 6.0, cy + 3.0, w + 12.0, 26.0);
            let id = Hot::Crumb(p.1.clone());
            if *hot == id {
                c.rrect(seg, 7.0, ink.fg, 0.08)?;
            }
            let last = i + 1 == parts.len();
            c.label(
                1840 + i as u64,
                Font::Body,
                &p.0,
                rect(x, cy, w + 2.0, 32.0),
                if last { ink.fg } else { ink.dim },
            )?;
            hits.push((seg, id));
            if !last {
                c.label(1880 + i as u64, Font::Body, "›", rect(x + w + 8.0, cy, 12.0, 32.0), ink.dim)?;
            }
            x += w + 26.0;
        }
    }
    c.label(1700, Font::Icon, "\u{E721}", rect(filter + 12.0, cy, 24.0, 32.0), ink.dim)?;
    let fi = rect(filter + 36.0, cy + 2.0, 112.0, 28.0);
    // Scope: this folder or everywhere.
    let sr = rect(filter + 152.0, cy + 2.0, 30.0, 28.0);
    if win.everywhere {
        c.rrect(sr, 14.0, ink.accent, 1.0)?;
    } else if *hot == Hot::Scope {
        c.rrect(sr, 14.0, ink.fg, 0.07)?;
    }
    let scol = if win.everywhere { ink.on_accent } else { ink.dim };
    c.label(1703, Font::Icon, "\u{E7F4}", rect(sr.left + 8.0, cy, 20.0, 32.0), scol)?;
    if win.field == Field::Filter {
        hits.push((rect(filter, cy, 150.0, 32.0), Hot::Field));
        win.ui.field_at.set(Some((fi, 1701)));
        ui::field(c, 1701, &win.edit, fi, ink.fg, ink.accent)?;
    } else {
        hits.push((rect(filter, cy, 150.0, 32.0), Hot::Filter));
        let f = match (win.everywhere, t.view.filter.is_empty()) {
            (true, _) => tr("Search everywhere"),
            (_, true) => tr("Filter"),
            _ => &t.view.filter,
        };
        c.label(1702, Font::Body, f, fi, ink.dim)?;
    }
    hits.push((sr, Hot::Scope));
    Ok(())
}

fn tab_bar(c: &mut Canvas, win: &Win, ink: &Ink, hot: &Hot, side: f32, lw: f32) -> Result<()> {
    let n = win.tabs.len();
    let tw = tab_width(n, lw - side);
    for (i, tab) in win.tabs.iter().enumerate() {
        let x = side + i as f32 * tw;
        let on = i == win.cur;
        if on {
            c.rrect(rect(x + 3.0, BAR, tw - 6.0, 28.0), 14.0, ink.control, 1.0)?;
        } else if matches!(hot, Hot::Tab(h) | Hot::CloseTab(h) if *h == i) {
            c.rrect(rect(x + 3.0, BAR, tw - 6.0, 28.0), 14.0, ink.fg, 0.05)?;
        }
        let mut title = tab.title();
        if let Some(p) = &tab.peer {
            title = format!("{title}  |  {}", p.title());
        }
        let mw = c.measure(1300 + i as u64, Font::Body, &title)?.min(tw - 56.0);
        let r = rect(x + (tw - mw) / 2.0, BAR, tw - 48.0, 28.0);
        c.label(1350 + i as u64, Font::Body, &title, r, if on { ink.fg } else { ink.dim })?;
        c.label(1400 + i as u64, Font::Small, "✕", rect(x + tw - 24.0, BAR, 16.0, 28.0), ink.dim)?;
    }
    c.label(1299, Font::Title, "+", rect(side + n as f32 * tw + 12.0, BAR, 20.0, 28.0), ink.dim)?;
    Ok(())
}

/// Split view: name of each pane's folder, the divider, and the actions between the two.
fn pane_headers(
    c: &mut Canvas,
    win: &Win,
    ink: &Ink,
    hot: &Hot,
    lh: f32,
    hits: &mut Vec<(D2D_RECT_F, Hot)>,
) -> Result<()> {
    let u = &win.ui;
    let top = BAR + tabs_height(win.tabs.len());
    let t = win.tab();
    let Some(peer) = &t.peer else { return Ok(()) };
    for (active, tab) in [(true, t), (false, &**peer)] {
        let (x, w) = u.pane(active, win.preview);
        let slot = if active { 2000 } else { 2020 };
        if active {
            c.rrect(rect(x + 6.0, top + 2.0, w - 12.0, PANE - 6.0), 9.0, ink.accent, 0.13)?;
            c.rrect(rect(x + 14.0, top + PANE - 4.0, w - 28.0, 2.0), 1.0, ink.accent, 1.0)?;
        }
        let k = if places::is_overview(&tab.path) { Kind::Overview } else { icons::kind(&tab.path) };
        icons::folder(c, slot, rect(x + 16.0, top + 8.0, 20.0, 16.0), k, false)?;
        let f = if active { Font::Title } else { Font::Body };
        let col = if active { ink.fg } else { ink.dim };
        c.label(slot + 1, f, &tab.title(), rect(x + 44.0, top, w - 150.0, PANE - 2.0), col)?;
        let mut bx = x + w - 40.0;
        let mut button = |c: &mut Canvas, n: u64, g: &str, id: Hot, on: bool| -> Result<()> {
            let r = rect(bx, top + 3.0, 28.0, 26.0);
            if on {
                hits.push((r, id.clone()));
                if *hot == id {
                    c.rrect(r, 8.0, ink.fg, 0.10)?;
                }
            }
            c.glyph(slot + n, rect(bx + 6.0, top + 8.0, 16.0, 16.0), 0.92, g, ink.fg, if on { 1.0 } else { 0.35 })?;
            bx -= 30.0;
            Ok(())
        };
        if active {
            let any = !t.selected.is_empty() && !places::is_overview(&peer.path) && !places::is_overview(&t.path);
            button(c, 2, "\u{E8AB}", Hot::SwapPanes, true)?;
            button(c, 3, "\u{E8DE}", Hot::MoveAcross, any)?;
            button(c, 4, "\u{E8C8}", Hot::CopyAcross, any)?;
            let both = !places::is_overview(&t.path) && !places::is_overview(&peer.path);
            button(c, 5, "\u{E89A}", Hot::Compare, both)?;
        } else {
            button(c, 2, "\u{E711}", Hot::ClosePane, true)?;
            button(c, 3, "\u{E74A}", Hot::OtherUp, peer.up().is_some())?;
        }
    }
    let (al, aw) = u.pane(true, win.preview);
    let x = if u.split.is_some_and(|s| s.right) { al } else { al + aw };
    let a = if *hot == Hot::PaneEdge { 0.35 } else { 0.10 };
    c.line(x - 0.5, top, x + 0.5, lh - STATUS, ink.fg, a)
}

fn ancestor_columns(c: &mut Canvas, win: &Win, ink: &Ink, side: f32, top: f32, g: &Geo) -> Result<()> {
    let t = win.tab();
    for (k, p) in column_chain(win).iter().enumerate() {
        let x = side + k as f32 * COLUMN;
        c.line(x + COLUMN - 1.0, top, x + COLUMN, top + g.h, ink.fg, 0.10)?;
        let Some((e, o)) = win.columns.get(p) else { continue };
        let first = column_first(p, win, e, o, g);
        let rows = (g.h / g.cell_h) as usize;
        for (r, i) in o.iter().skip(first).take(rows).enumerate() {
            let en = &e[*i as usize];
            let y = top + r as f32 * g.cell_h;
            if t.path.starts_with(p.join(&en.name)) {
                c.rrect(rect(x + 6.0, y + 1.0, COLUMN - 14.0, g.cell_h - 2.0), 8.0, ink.fg, 0.10)?;
            }
            let slot = 3000 + (k * 300 + r) as u64;
            if en.is_dir() {
                let kind = icons::kind(&p.join(&en.name));
                icons::folder(c, slot + 100, rect(x + 12.0, y + 6.0, 20.0, 16.0), kind, en.is_hidden())?;
                c.label(slot + 200, Font::Small, "›", rect(x + COLUMN - 22.0, y, 12.0, g.cell_h), ink.dim)?;
            }
            let col = if en.is_dir() { ink.fg } else { ink.dim };
            c.label(slot, Font::Body, &en.name, rect(x + 40.0, y, COLUMN - 66.0, g.cell_h), col)?;
        }
    }
    Ok(())
}

fn list(c: &mut Canvas, win: &Win, ink: &Ink, hot: &Hot, l: &List) -> Result<()> {
    let (t, g, left, top) = (l.t, &l.g, l.left, l.top);
    let cols = columns(g.w);
    if l.mode == Mode::List {
        let heads = [
            ("Name", SortBy::Name),
            ("Date Modified", SortBy::Modified),
            ("Kind", SortBy::Kind),
            ("Size", SortBy::Size),
        ];
        for (i, (n, by)) in heads.into_iter().enumerate() {
            let end = if i < 3 { cols[i + 1] } else { g.w };
            if end - cols[i] < 40.0 {
                continue;
            }
            let on = t.view.by == by;
            let arrow = match (on, t.view.descending) {
                (true, true) => "  ⌄",
                (true, false) => "  ⌃",
                _ => "",
            };
            let x = left + cols[i] + if i == 0 { 20.0 } else { 4.0 };
            let f = if on { Font::SmallBold } else { Font::Small };
            let r = rect(x, top - HEAD, (end - cols[i] - 6.0).min(150.0), HEAD);
            c.label(l.slot - 200 + i as u64, f, &format!("{}{arrow}", tr(n)), r, ink.dim)?;
        }
        c.line(left + 12.0, top - 1.0, left + g.w - 12.0, top, ink.fg, 0.08)?;
    }
    let clip = rect(left, top, g.w, g.h);
    // SAFETY: balanced clip.
    unsafe { c.dc.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED) };
    let mut r = Ok(());
    for (k, i) in l.range.clone().enumerate() {
        if let Some(e) = t.at(i) {
            r = r.and_then(|()| entry(c, win, ink, hot, l, &cols, k, i, e));
        }
    }
    if let Some(b) = &win.band
        && l.active
        && b.from != b.to
    {
        let (x0, x1) = (b.from.0.min(b.to.0), b.from.0.max(b.to.0));
        let (y0, y1) = (b.from.1.min(b.to.1) - t.scroll, b.from.1.max(b.to.1) - t.scroll);
        r = r.and_then(|()| c.rrect(rect(left + x0, top + y0, x1 - x0, y1 - y0), 4.0, ink.accent, 0.18));
    }
    // SAFETY: balanced clip, popped even after an error.
    unsafe { c.dc.PopAxisAlignedClip() };
    r?;
    if t.len() == 0 {
        let m = match (&t.error, t.loading, t.view.filter.is_empty()) {
            (Some(e), ..) => e.as_str(),
            (_, true, _) => tr("Loading…"),
            (_, _, false) => tr("No matching items"),
            _ if crate::places::is_search(&t.path) => tr("No results"),
            _ => tr("This folder is empty"),
        };
        let slot = l.slot - 190;
        let mw = c.measure(slot, Font::Heading, m)?.min(g.w - 20.0);
        let r = rect(left + (g.w - mw) / 2.0, top + g.h / 2.0 - 20.0, g.w, 40.0);
        c.label(slot + 1, Font::Heading, m, r, ink.dim)?;
    }
    let max = g.max_scroll(t.len());
    if max > 0.0 {
        let bh = (g.h * g.h / (g.h + max)).max(32.0);
        let y = top + (g.h - bh) * (t.scroll / max).clamp(0.0, 1.0);
        c.rrect(rect(left + g.w - 9.0, y, 6.0, bh), 3.0, ink.fg, 0.30)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn entry(
    c: &mut Canvas,
    win: &Win,
    ink: &Ink,
    hot: &Hot,
    l: &List,
    cols: &[f32; 4],
    k: usize,
    i: usize,
    e: &Entry,
) -> Result<()> {
    let (t, g) = (l.t, &l.g);
    let (x, y) = g.cell(i, t.scroll);
    let (x, y) = (l.left + x, l.top + y);
    let on = t.selected.contains(&i);
    // The inactive pane keeps its selection, in grey.
    let (sel, on_sel) = if l.active { (ink.accent, ink.on_accent) } else { (ink.dim, ink.bg) };
    let hover = if l.active { *hot == Hot::Item(i) } else { *hot == Hot::Other(Some(i)) };
    let alpha = if e.is_hidden() { 0.55 } else { 1.0 };
    let slot = l.slot + (k * 5) as u64;
    let img = l.imgs[k].as_ref();
    let path = t.path.join(&e.name);
    let editing = l.active && win.field == Field::Rename(i);
    let name = l.renamed.get(&i).unwrap_or(&e.name);
    let tag = win.tags.get(&path);
    if l.mode == Mode::Grid {
        let (ix, side) = (x + g.cell_w / 2.0 - 42.0, 84.0);
        if on {
            c.rrect(rect(ix - 4.0, y + 6.0, side + 8.0, side + 4.0), 12.0, ink.fg, 0.11)?;
        } else if hover {
            c.rrect(rect(ix - 4.0, y + 6.0, side + 8.0, side + 4.0), 12.0, ink.fg, 0.045)?;
        }
        if e.is_dir() {
            icons::folder(c, slot + 4, rect(ix + 5.0, y + 15.0, 74.0, 60.0), icons::kind(&path), e.is_hidden())?;
        } else {
            fit(c, img, rect(ix + 4.0, y + 10.0, 76.0, 76.0), alpha);
        }
        let nr = rect(x + 6.0, y + 98.0, g.cell_w - 12.0, 22.0);
        if editing {
            win.ui.field_at.set(Some((nr, 1650)));
            return ui::field_box(c, 1650, &win.edit, nr, ink.bg, ink.fg, ink.accent);
        }
        let room = nr.right - nr.left;
        let w = c.measure(slot + 1, Font::Small, name)?.min(room - 12.0);
        let x0 = nr.left + (room - w) / 2.0;
        if on {
            c.rrect(rect(x0 - 6.0, nr.top + 1.0, w + 12.0, 20.0), 6.0, sel, 1.0)?;
        }
        c.label(slot, Font::Small, name, rect(x0, nr.top, room - 12.0, 22.0), if on { on_sel } else { ink.fg })?;
        if let Some(k) = tag {
            c.rrect(rect(ix + side - 4.0, y + 12.0, 11.0, 11.0), 5.5, [1.0; 3], 1.0)?;
            c.rrect(rect(ix + side - 3.0, y + 13.0, 9.0, 9.0), 4.5, tags::COLORS[k].1, 1.0)?;
        }
        return Ok(());
    }
    let row = rect(x + 10.0, y, g.cell_w - 20.0, g.cell_h);
    let col = if on { on_sel } else { ink.fg };
    if on {
        // Adjacent selected rows read as one block.
        let (a, b) = (i > 0 && t.selected.contains(&(i - 1)), t.selected.contains(&(i + 1)));
        c.rrect(row, 8.0, sel, 1.0)?;
        let rw = row.right - row.left;
        if a {
            c.rrect(rect(row.left, row.top, rw, 9.0), 0.0, sel, 1.0)?;
        }
        if b {
            c.rrect(rect(row.left, row.bottom - 9.0, rw, 9.0), 0.0, sel, 1.0)?;
        }
    } else if hover {
        c.rrect(row, 8.0, ink.fg, 0.05)?;
    } else if l.mode == Mode::List && i % 2 == 1 {
        c.rrect(row, 8.0, ink.fg, 0.028)?;
    }
    if e.is_dir() {
        let r = rect(x + 22.0, y + (g.cell_h - 17.0) / 2.0, 21.0, 17.0);
        icons::folder(c, slot + 4, r, icons::kind(&path), e.is_hidden())?;
    } else {
        fit(c, img, rect(x + 22.0, y + (g.cell_h - 20.0) / 2.0, 20.0, 20.0), alpha);
    }
    let end = if l.mode == Mode::List { cols[1] } else { g.cell_w - 12.0 };
    let nr = rect(x + 52.0, y, (end - 62.0).max(20.0), g.cell_h);
    if editing {
        win.ui.field_at.set(Some((nr, 1650)));
        return ui::field_box(c, 1650, &win.edit, nr, ink.bg, ink.fg, ink.accent);
    }
    c.label(slot, Font::Body, name, nr, col)?;
    if let Some(k) = tag {
        c.rrect(rect(x + 11.5, y + g.cell_h / 2.0 - 4.0, 8.0, 8.0), 4.0, tags::COLORS[k].1, 1.0)?;
    }
    if l.mode == Mode::List {
        let sub = if on { on_sel } else { ink.dim };
        let size = if e.is_dir() { "--".into() } else { human_size(e.size) };
        let what = if crate::places::is_search(&t.path) {
            t.path_at(i).and_then(|p| p.parent().map(|d| d.to_string_lossy().into_owned())).unwrap_or_default()
        } else {
            kind(e)
        };
        for (n, v) in [local_time(e.modified), what, size].into_iter().enumerate() {
            let (a, b) = (cols[n + 1], if n < 2 { cols[n + 2] } else { g.w });
            if b - a >= 40.0 {
                let r = rect(x + a + 4.0, y, b - a - 18.0, g.cell_h);
                c.label(slot + 1 + n as u64, Font::Small, &v, r, sub)?;
            }
        }
    }
    Ok(())
}

/// Info pane on the right.
fn info(
    c: &mut Canvas,
    win: &Win,
    ink: &Ink,
    focus: Option<&Entry>,
    preview: Option<&ID2D1Bitmap1>,
    (lw, lh, _): (f32, f32, f32),
) -> Result<()> {
    let x = lw - PREVIEW;
    c.line(x, BAR, x + 1.0, lh - STATUS, ink.fg, 0.08)?;
    let Some(e) = focus else { return Ok(()) };
    if e.is_dir() {
        let k = icons::kind(&win.tab().path.join(&e.name));
        icons::folder(c, 1909, rect(x + 70.0, BAR + 56.0, 120.0, 98.0), k, e.is_hidden())?;
    } else {
        fit(c, preview, rect(x + 24.0, BAR + 16.0, 212.0, 190.0), 1.0);
    }
    let y = BAR + 222.0;
    c.label(1910, Font::Title, &e.name, rect(x + 20.0, y, 220.0, 24.0), ink.fg)?;
    let size = match (e.is_dir(), win.peek.as_ref().and_then(folder_size)) {
        (false, _) => human_size(e.size),
        (true, Some(f)) => f,
        (true, None) => "--".into(),
    };
    for (i, (k, v)) in [("Kind", kind(e)), ("Size", size), ("Modified", local_time(e.modified))].into_iter().enumerate()
    {
        let yy = y + 34.0 + i as f32 * 24.0;
        c.label(1911 + i as u64, Font::Small, tr(k), rect(x + 20.0, yy, 70.0, 22.0), ink.dim)?;
        c.label(1921 + i as u64, Font::Small, &v, rect(x + 92.0, yy, 150.0, 22.0), ink.fg)?;
    }
    Ok(())
}

/// Drives with their capacity, folders and recent files. Returns the height of the page.
fn draw_overview(
    c: &mut Canvas,
    win: &Win,
    ink: &Ink,
    hot: &Hot,
    recent: &[(bool, Option<ID2D1Bitmap1>)],
    lh: f32,
    hits: &mut Vec<(D2D_RECT_F, Hot)>,
) -> Result<f32> {
    let u = &win.ui;
    let (px, pw) = u.pane(true, win.preview);
    let top = BAR + tabs_height(win.tabs.len()) + if u.split.is_some() { PANE } else { 0.0 };
    let bottom = lh - STATUS;
    let (x0, w) = (px + 24.0, pw - 48.0);
    // SAFETY: balanced clip.
    unsafe { c.dc.PushAxisAlignedClip(&rect(px, top, pw, bottom - top), D2D1_ANTIALIAS_MODE_ALIASED) };
    let mut push = |r: D2D_RECT_F, h: Hot| {
        let r = D2D_RECT_F { top: r.top.max(top), bottom: r.bottom.min(bottom), ..r };
        if r.bottom > r.top {
            hits.push((r, h));
        }
    };
    let card = ink.card();
    let mut body = || -> Result<f32> {
        let mut y = top + 12.0 - u.over_scroll;
        let head = |c: &mut Canvas, slot: u64, s: &'static str, y: f32| -> Result<()> {
            c.label(slot, Font::Heading, tr(s), rect(x0, y, w, 30.0), ink.fg)?;
            Ok(())
        };
        // Drives
        head(c, 7000, "Drives", y)?;
        y += 40.0;
        let cols = ((w + 14.0) / 270.0).floor().clamp(1.0, 4.0);
        let cw = (w - 14.0 * (cols - 1.0)) / cols;
        let mut n = 0;
        for (i, p) in u.data.places.iter().enumerate().filter(|p| p.1.kind.is_drive()) {
            let cx = x0 + (n as f32 % cols) * (cw + 14.0);
            let cy = y + (n as f32 / cols).floor() * 112.0;
            let r = rect(cx, cy, cw, 98.0);
            push(r, Hot::Place(i));
            c.rrect(r, 14.0, card, 1.0)?;
            if *hot == Hot::Place(i) {
                c.rrect(r, 14.0, ink.fg, 0.05)?;
            }
            let slot = 7010 + n as u64 * 6;
            icons::tile(c, slot, rect(cx + 14.0, cy + 14.0, 40.0, 40.0), p.kind)?;
            c.label(slot + 1, Font::Title, &p.label, rect(cx + 66.0, cy + 12.0, cw - 80.0, 22.0), ink.fg)?;
            let (line, sub) = match p.space {
                Some((f, t)) => (
                    fill("{} free of {}", &[&human_size(f), &human_size(t)]),
                    format!("{:.0}%", 100.0 - f as f64 * 100.0 / t as f64),
                ),
                None if p.kind == Kind::Network => (tr("Network drive").into(), String::new()),
                None => (tr("Not ready").into(), String::new()),
            };
            c.label(slot + 2, Font::Small, &line, rect(cx + 66.0, cy + 34.0, cw - 80.0, 20.0), ink.dim)?;
            if let Some((f, t)) = p.space {
                bar(c, rect(cx + 14.0, cy + 66.0, cw - 28.0, 7.0), 1.0 - f as f32 / t as f32, ink)?;
                c.label(slot + 3, Font::Small, &p.file_system, rect(cx + 14.0, cy + 76.0, 120.0, 18.0), ink.dim)?;
                let sw = c.measure(slot + 4, Font::Small, &sub)?;
                c.label(slot + 5, Font::Small, &sub, rect(cx + cw - 14.0 - sw, cy + 76.0, sw + 2.0, 18.0), ink.dim)?;
            }
            n += 1;
        }
        y += (n as f32 / cols).ceil() * 112.0 + 8.0;
        // Folders
        head(c, 7001, "Folders", y)?;
        y += 40.0;
        let cols = ((w + 10.0) / 132.0).floor().clamp(2.0, 10.0);
        let cw = (w - 10.0 * (cols - 1.0)) / cols;
        let mut n = 0;
        for (i, p) in u.data.places.iter().enumerate().filter(|p| p.1.section == Section::Favorites) {
            let cx = x0 + (n as f32 % cols) * (cw + 10.0);
            let cy = y + (n as f32 / cols).floor() * 114.0;
            let r = rect(cx, cy, cw, 106.0);
            push(r, Hot::Place(i));
            if *hot == Hot::Place(i) {
                c.rrect(r, 14.0, ink.fg, 0.05)?;
            }
            let slot = 7200 + n as u64 * 3;
            icons::folder(c, slot, rect(cx + (cw - 72.0) / 2.0, cy + 10.0, 72.0, 58.0), p.kind, false)?;
            let tw = c.measure(slot + 1, Font::Body, &p.label)?.min(cw - 10.0);
            c.label(slot + 2, Font::Body, &p.label, rect(cx + (cw - tw) / 2.0, cy + 74.0, cw - 10.0, 24.0), ink.fg)?;
            n += 1;
        }
        y += (n as f32 / cols).ceil() * 114.0 + 8.0;
        // Recent
        if !u.data.recent.is_empty() {
            head(c, 7002, "Recent", y)?;
            y += 38.0;
            for (i, r) in u.data.recent.iter().enumerate() {
                let row = rect(x0 - 8.0, y, w + 16.0, 34.0);
                push(row, Hot::Recent(i));
                if *hot == Hot::Recent(i) {
                    c.rrect(row, 9.0, ink.fg, 0.05)?;
                } else if i % 2 == 1 {
                    c.rrect(row, 9.0, ink.fg, 0.025)?;
                }
                let slot = 7300 + i as u64 * 5;
                match recent.get(i) {
                    Some((true, _)) => {
                        icons::folder(c, slot, rect(x0 + 2.0, y + 8.0, 22.0, 18.0), icons::kind(&r.path), false)?
                    }
                    Some((_, b)) => fit(c, b.as_ref(), rect(x0 + 2.0, y + 7.0, 20.0, 20.0), 1.0),
                    None => {}
                }
                let name = r.path.file_name().unwrap_or(r.path.as_os_str()).to_string_lossy();
                let dir = r.path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                let half = (w * 0.42).max(120.0);
                c.label(slot + 1, Font::Body, &name, rect(x0 + 34.0, y, half - 40.0, 34.0), ink.fg)?;
                c.label(slot + 2, Font::Small, &dir, rect(x0 + half, y, w - half - 140.0, 34.0), ink.dim)?;
                c.label(slot + 3, Font::Small, &local_time(r.used), rect(x0 + w - 124.0, y, 124.0, 34.0), ink.dim)?;
                y += 34.0;
            }
        }
        Ok(y + 20.0 + u.over_scroll - top)
    };
    let r = body();
    // SAFETY: balanced even after an error.
    unsafe { c.dc.PopAxisAlignedClip() };
    r
}

/// Path bar and status.
fn status(
    c: &mut Canvas,
    win: &Win,
    ink: &Ink,
    hot: &Hot,
    (lw, lh, side, overview): (f32, f32, f32, bool),
    crumbs: &mut Vec<(f32, f32, PathBuf)>,
) -> Result<()> {
    let t = win.tab();
    let sy = lh - STATUS;
    c.line(side, sy, lw, sy + 1.0, ink.fg, 0.08)?;
    let msg = if !win.status.is_empty() {
        win.status.clone()
    } else if overview {
        let n = win.ui.data.drives().count();
        let free: u64 = win.ui.data.drives().filter_map(|d| d.space).map(|s| s.0).sum();
        fill("{} drives, {} free", &[&n, &human_size(free)])
    } else {
        let mut m = match t.len() {
            1 => tr("1 item").to_string(),
            n => fill("{} items", &[&n]),
        };
        if !t.selected.is_empty() {
            m = fill("{} of {} selected, {}", &[&t.selected.len(), &m, &human_size(t.selected_bytes())]);
        }
        // What is left on this drive.
        let root = t.path.ancestors().last().map(|p| p.to_string_lossy().to_lowercase());
        let d = win.ui.data.drives().find(|d| Some(d.path.to_string_lossy().to_lowercase()) == root);
        if let Some((f, _)) = d.and_then(|d| d.space) {
            m += &fill("  •  {} free", &[&human_size(f)]);
        }
        if t.loading {
            m += tr("  •  Loading…");
        }
        if win.running > 0 {
            m += tr("  •  Working…");
        }
        m
    };
    let mw = c.measure(1950, Font::Small, &msg)?;
    c.label(1951, Font::Small, &msg, rect(lw - 18.0 - mw, sy, mw + 6.0, STATUS), ink.dim)?;
    // The path is in the address bar at the top.
    let _ = (hot, side, overview, crumbs);
    Ok(())
}

fn folder_size(p: &crate::peek::Peek) -> Option<String> {
    let (bytes, files, dirs, done) = p.folder?;
    Some(match (done, p.known) {
        // Last time's figure beats one that is still growing.
        (false, Some((b, n))) if b >= bytes => format!("≈ {}, {}…", human_size(b), fill("{} items", &[&n])),
        (true, _) => format!("{}, {}", human_size(bytes), fill("{} items", &[&(files + dirs)])),
        _ => format!("{}, {}…", human_size(bytes), fill("{} items", &[&(files + dirs)])),
    })
}

/// Quick Look: the focused item, large, over the dimmed window.
struct Overlay<'a> {
    win: &'a Win,
    e: &'a Entry,
    big: Option<&'a ID2D1Bitmap1>,
    ink: Ink,
    size: (f32, f32),
    radius: f32,
}

impl Overlay<'_> {
    fn draw(&self, c: &mut Canvas) -> Result<()> {
        let (w, h) = self.size;
        let ink = &self.ink;
        c.rrect(rect(0.0, 0.0, w, h), self.radius, [0.0; 3], 0.45)?;
        let (bw, bh) = ((w - 120.0).min(900.0), h - 90.0);
        let (x, y) = ((w - bw) / 2.0, (h - bh) / 2.0);
        c.rrect(rect(x, y, bw, bh), 16.0, ink.bg, 1.0)?;
        c.rrect(rect(x, y, bw, 46.0), 16.0, ink.control, 1.0)?;
        c.rrect(rect(x, y + 30.0, bw, 16.0), 0.0, ink.control, 1.0)?;
        c.label(1970, Font::Title, &self.e.name, rect(x + 20.0, y, bw - 260.0, 46.0), ink.fg)?;
        let peek = self.win.peek.as_ref();
        let info = match (self.e.is_dir(), peek.and_then(folder_size)) {
            (false, _) => format!("{}  •  {}", kind(self.e), human_size(self.e.size)),
            (true, Some(f)) => f,
            (true, None) => tr("Counting…").into(),
        };
        let iw = c.measure(1971, Font::Small, &info)?;
        c.label(1972, Font::Small, &info, rect(x + bw - iw - 20.0, y, iw + 4.0, 46.0), ink.dim)?;
        let body = rect(x + 24.0, y + 62.0, bw - 48.0, bh - 86.0);
        if self.e.is_dir() {
            let s = 220.0f32.min(bh - 140.0);
            let r = rect(x + (bw - s) / 2.0, y + (bh - s * 0.82) / 2.0 + 20.0, s, s * 0.82);
            let k = icons::kind(&self.win.tab().path.join(&self.e.name));
            icons::folder(c, 1973, r, k, self.e.is_hidden())?;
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
                r = r.and_then(|()| c.label(6000 + i as u64, Font::Mono, l, lr, ink.fg).map(|_| ()));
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

fn tabs_height(n: usize) -> f32 {
    if n > 1 { 36.0 } else { 0.0 }
}

/// Draws `b` centred and scaled to fit.
fn fit(c: &Canvas, b: Option<&ID2D1Bitmap1>, r: D2D_RECT_F, a: f32) {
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
