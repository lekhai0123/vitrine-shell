#![windows_subsystem = "windows"]
//! Every installed app in a full-screen grid: folders, drag to arrange, the most used first, instant filtering.
//! Stays resident and hidden after its first opening (or from the start with --background), so opening it
//! again is a matter of showing a window that is ready.
//! launchpad [--show] [--background] [--quit] [--safe]
mod icon;
mod model;

use glass_engine::panel::Panel;
use model::{Entry, Store};
use platform_windows::{ComApartment, Handle, qpc, wide};
use search_engine::score::Query;
use search_engine::sources;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, channel};
use theme::{Backend, GlassParams, Role, Spring};
use ui::edit::{Edit, Utf16};
use ui::lang::{fill, own, t};
use ui::shell::{self, Action, Icons};
use ui::uia;
use ui::{Canvas, Font, Look, Rgb, Text, rect};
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
const WM_ICON: u32 = WM_APP + 2;
const WM_APPS: u32 = WM_APP + 3;
const WM_UIA: u32 = WM_APP + 60;
const T_BYE: usize = 1;
/// The app list is read again on opening when it is older than this, seconds.
const STALE: f64 = 30.0;
const T_FLIP: usize = 2;
const ICON: f32 = 76.0;
const CELL: (f32, f32) = (150.0, 144.0);
/// Between the frequent row and the rest.
const GAP: f32 = 30.0;
/// Grid of an open folder.
const FOLDER: (usize, usize) = (5, 3);
const FOLDER_HEAD: f32 = 64.0;

/// What a cell shows.
#[derive(Debug, Clone, PartialEq)]
enum What {
    App(String),
    /// Name and the apps in it that are installed.
    Folder(String, Vec<String>),
}

impl What {
    fn entry(&self) -> Entry {
        match self {
            What::App(t) => Entry::App(t.clone()),
            What::Folder(n, _) => Entry::Folder { folder: n.clone(), apps: vec![] },
        }
    }
}

struct Slot {
    what: What,
    page: usize,
    x: f32,
    y: f32,
    /// In the row of most used apps: a copy, not the place itself.
    often: bool,
}

struct Open {
    name: String,
    page: usize,
    slots: Vec<Slot>,
    pages: usize,
    rename: Option<Edit>,
}

struct Drag {
    what: What,
    /// Pointer, logical.
    at: (f32, f32),
}

#[derive(Debug, Clone, PartialEq)]
enum Drop {
    Join(Entry),
    Beside(Entry, bool),
    End,
}

struct App {
    hwnd: HWND,
    panel: Panel,
    look: Look,
    text: Text,
    scale: f32,
    size: (f32, f32),
    apps: Vec<sources::App>,
    by: HashMap<String, usize>,
    store: Store,
    loaded: bool,
    rx: Receiver<Vec<sources::App>>,
    slots: Vec<Slot>,
    pages: usize,
    open: Option<Open>,
    edit: Edit,
    utf16: Utf16,
    page: usize,
    slide: Spring,
    last: f64,
    sel: Option<usize>,
    press: Option<(f32, f32, Option<usize>)>,
    drag: Option<Drag>,
    icons: Icons,
    icon_rx: Receiver<shell::Icon>,
    bitmaps: HashMap<String, Option<ID2D1Bitmap1>>,
    armed: bool,
    /// When the app list was last read, and when focus moving away last hid the window (qpc seconds).
    refreshed: f64,
    lost: f64,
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

fn today() -> u32 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| (d.as_secs() / 86_400) as u32)
}

/// Folded names of the shortcuts Windows keeps under Administrative Tools.
fn admin_tools() -> std::collections::HashSet<String> {
    let Some(d) = std::env::var_os("ProgramData") else { return Default::default() };
    let d = std::path::PathBuf::from(d).join("Microsoft/Windows/Start Menu/Programs/Administrative Tools");
    let names = std::fs::read_dir(d).into_iter().flatten().flatten();
    names.filter_map(|e| Some(search_engine::fold::fold(&e.path().file_stem()?.to_string_lossy()))).collect()
}

/// Apps for a query, best first. Finds everything, also what the grid leaves out.
/// `used`: how much each app was started lately (see `Store::weight`); the ones you use come first among equals.
fn filter(apps: &[sources::App], text: &str, used: &dyn Fn(&str) -> f32) -> Vec<usize> {
    let q = Query::new(text);
    let mut v: Vec<(i32, usize)> = apps
        .iter()
        .enumerate()
        .filter_map(|(i, a)| {
            let s = search_engine::score::app(&q, a)?;
            Some((s + (used(&a.target).min(10.0) * 25.0) as i32, i))
        })
        .collect();
    v.sort_by(|a, b| {
        let extra = |i: usize| model::extra(&apps[i]);
        let len = |i: usize| apps[i].folded.len();
        extra(a.1)
            .cmp(&extra(b.1))
            .then(b.0.cmp(&a.0))
            // Equal matches: the shorter name is the closer one ("Command Prompt" before "Command Palette").
            .then_with(|| len(a.1).cmp(&len(b.1)))
            .then_with(|| apps[a.1].folded.cmp(&apps[b.1].folded))
    });
    v.into_iter().map(|x| x.1).collect()
}

fn store_file() -> std::path::PathBuf {
    ui::appearance::data_dir().join("launchpad.json")
}

/// A file that cannot be read is set aside, not overwritten.
fn load_store() -> Store {
    let Ok(b) = std::fs::read(store_file()) else { return Store::default() };
    serde_json::from_slice(&b).unwrap_or_else(|e| {
        platform_windows::log::write(&format!("launchpad.json unreadable: {e}"));
        let _ = std::fs::rename(store_file(), store_file().with_extension("bad.json"));
        Store::default()
    })
}

impl App {
    fn dirty(&self) {
        // SAFETY: own window.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
    fn save(&self) {
        if ui::appearance::safe_mode() {
            return;
        }
        let tmp = store_file().with_extension("tmp");
        if let Ok(j) = serde_json::to_vec(&self.store)
            && std::fs::create_dir_all(ui::appearance::data_dir()).is_ok()
            && std::fs::write(&tmp, j).is_ok()
        {
            let _ = std::fs::rename(tmp, store_file());
        }
    }
    fn app(&self, target: &str) -> Option<&sources::App> {
        self.by.get(target).map(|i| &self.apps[*i])
    }
    fn searching(&self) -> bool {
        !self.edit.text.trim().is_empty()
    }
    /// Columns, rows and the grid's top-left corner.
    fn grid(&self) -> (usize, usize, f32, f32) {
        let (w, h) = self.size;
        let cols = (((w - 200.0) / CELL.0) as usize).clamp(3, 9);
        let rows = (((h - 230.0) / CELL.1) as usize).clamp(2, 6);
        let (gw, gh) = (cols as f32 * CELL.0, rows as f32 * CELL.1);
        (cols, rows, (w - gw) / 2.0, 116.0 + ((h - 220.0 - gh) / 2.0).max(0.0))
    }

    /// Decides what is where. Everything else reads the result.
    fn arrange(&mut self) {
        let (cols, rows, gx, gy) = self.grid();
        let cell = |i: usize| ((i % cols) as f32 * CELL.0 + gx, (i / cols) as f32 * CELL.1 + gy);
        let mut out = vec![];
        if self.searching() {
            let day = today();
            let used = |t: &str| self.store.weight(t, day);
            for (i, a) in filter(&self.apps, &self.edit.text, &used).into_iter().enumerate() {
                let (x, y) = cell(i % (cols * rows));
                let what = What::App(self.apps[a].target.clone());
                out.push(Slot { what, page: i / (cols * rows), x, y, often: false });
            }
        } else {
            let known = |t: &String| self.by.contains_key(t) && !self.store.hidden.contains(t);
            let often: Vec<String> = match self.look.ap.launchpad_frequent {
                true => self.store.frequent(cols * 2, today()).into_iter().filter(known).take(cols).collect(),
                false => vec![],
            };
            // One or two are no row yet.
            let often = if often.len() < 3 { vec![] } else { often };
            for (i, a) in often.iter().enumerate() {
                let (x, y) = cell(i);
                out.push(Slot { what: What::App(a.clone()), page: 0, x, y, often: true });
            }
            let top = !often.is_empty();
            // The first page has one row less, and a gap, when the row is there.
            let first = if top { cols * (rows - 1) } else { cols * rows };
            let mut n = 0;
            for e in &self.store.items {
                let what = match e {
                    Entry::App(t) if known(t) => What::App(t.clone()),
                    Entry::App(_) => continue,
                    Entry::Folder { folder, apps } => {
                        let v: Vec<String> = apps.iter().filter(|t| known(t)).cloned().collect();
                        if v.is_empty() {
                            continue;
                        }
                        What::Folder(folder.clone(), v)
                    }
                };
                let (page, i) =
                    if n < first { (0, n) } else { (1 + (n - first) / (cols * rows), (n - first) % (cols * rows)) };
                let (x, mut y) = cell(i);
                if page == 0 && top {
                    y += CELL.1 + GAP;
                }
                out.push(Slot { what, page, x, y, often: false });
                n += 1;
            }
        }
        self.pages = out.iter().map(|s| s.page + 1).max().unwrap_or(1);
        self.slots = out;
        self.page = self.page.min(self.pages - 1);
        self.slide.target = self.page as f32;
        self.arrange_folder();
    }
    fn arrange_folder(&mut self) {
        let Some(name) = self.open.as_ref().map(|o| o.name.clone()) else { return };
        let apps = self.slots.iter().find_map(|s| match &s.what {
            What::Folder(n, v) if *n == name => Some(v.clone()),
            _ => None,
        });
        let Some(apps) = apps else {
            // It went away, for example with its last but one app.
            self.open = None;
            return;
        };
        let per = FOLDER.0 * FOLDER.1;
        let r = self.folder_rect(apps.len());
        let cols = FOLDER.0.min(apps.len());
        let x0 = (r.left + r.right - cols as f32 * CELL.0) / 2.0;
        let slots = apps
            .iter()
            .enumerate()
            .map(|(i, a)| Slot {
                what: What::App(a.clone()),
                page: i / per,
                x: x0 + (i % per % cols) as f32 * CELL.0,
                y: r.top + FOLDER_HEAD + (i % per / cols) as f32 * CELL.1,
                often: false,
            })
            .collect();
        if let Some(o) = &mut self.open {
            o.pages = apps.len().div_ceil(per).max(1);
            o.page = o.page.min(o.pages - 1);
            o.slots = slots;
        }
    }
    fn folder_rect(&self, n: usize) -> D2D_RECT_F {
        let cols = FOLDER.0.min(n.max(3));
        let rows = n.min(FOLDER.0 * FOLDER.1).div_ceil(cols).max(1);
        let (w, h) = (cols as f32 * CELL.0 + 56.0, rows as f32 * CELL.1 + FOLDER_HEAD + 34.0);
        rect((self.size.0 - w) / 2.0, ((self.size.1 - h) / 2.0).max(20.0), w, h)
    }
    fn open_rect(&self) -> Option<D2D_RECT_F> {
        self.open.as_ref().map(|o| self.folder_rect(o.slots.len()))
    }
    /// Cells the pointer and the keys act on: the open folder's, or the grid's.
    fn active(&self) -> &[Slot] {
        self.open.as_ref().map_or(&self.slots, |o| &o.slots)
    }
    fn shown_page(&self) -> usize {
        self.open.as_ref().map_or(self.page, |o| o.page)
    }
    fn active_pages(&self) -> usize {
        self.open.as_ref().map_or(self.pages, |o| o.pages)
    }

    fn go(&mut self, page: usize) {
        let page = page.min(self.active_pages() - 1);
        match &mut self.open {
            Some(o) => o.page = page,
            None => {
                self.page = page;
                self.slide.target = page as f32;
            }
        }
        self.last = qpc();
        self.dirty();
    }
    fn refilter(&mut self) {
        self.open = None;
        self.page = 0;
        (self.slide.x, self.slide.v) = (0.0, 0.0);
        self.arrange();
        self.sel = (self.searching() && !self.slots.is_empty()).then_some(0);
        self.dirty();
    }
    /// Changed arrangement: show and remember it.
    fn rearranged(&mut self) {
        self.sel = None;
        self.arrange();
        self.save();
        self.dirty();
    }
    /// Moves the selection to the next cell in a direction, turning pages as needed.
    fn select(&mut self, dx: i32, dy: i32) {
        let (v, page) = (self.active(), self.shown_page());
        if v.is_empty() {
            return;
        }
        let to = match self.sel.filter(|s| v.get(*s).is_some_and(|s| s.page == page)) {
            None => v.iter().position(|s| s.page == page).unwrap_or(0),
            Some(s) if dy == 0 => (s as i32 + dx).clamp(0, v.len() as i32 - 1) as usize,
            Some(s) => {
                let here = &v[s];
                let best = |p: usize, f: &dyn Fn(&Slot) -> bool| {
                    v.iter()
                        .enumerate()
                        .filter(|(_, o)| o.page == p && f(o))
                        .min_by(|a, b| {
                            let d = |o: &Slot| (o.y - here.y).abs() * 10.0 + (o.x - here.x).abs();
                            d(a.1).total_cmp(&d(b.1))
                        })
                        .map(|x| x.0)
                };
                let next = best(page, &|o| if dy > 0 { o.y > here.y + 1.0 } else { o.y < here.y - 1.0 });
                let turned = || match dy > 0 {
                    true => v.iter().position(|o| o.page == page + 1),
                    false if page > 0 => v.iter().rposition(|o| o.page == page - 1),
                    false => None,
                };
                next.or_else(turned).unwrap_or(s)
            }
        };
        let p = v[to].page;
        self.sel = Some(to);
        self.go(p);
    }
    fn turn(&mut self, forward: bool) {
        let p = self.shown_page();
        self.go(if forward { p + 1 } else { p.saturating_sub(1) });
        self.sel = None;
    }

    fn start(&mut self, target: &str) {
        self.store.started(target, today());
        self.save();
        shell::run(Action::Open, target.into());
        // The launch thread needs a moment to hand over before the process ends.
        quit(400);
    }
    fn activate(&mut self, i: usize) {
        match self.active().get(i).map(|s| s.what.clone()) {
            Some(What::App(t)) => self.start(&t),
            Some(What::Folder(n, _)) => self.open_folder(&n),
            None => {}
        }
    }
    fn open_folder(&mut self, name: &str) {
        self.open = Some(Open { name: name.into(), page: 0, slots: vec![], pages: 1, rename: None });
        self.sel = None;
        self.arrange_folder();
        self.dirty();
    }
    fn close_folder(&mut self) {
        self.commit_name();
        self.open = None;
        self.sel = None;
        self.dirty();
    }
    fn commit_name(&mut self) {
        let Some(o) = &mut self.open else { return };
        let Some(e) = o.rename.take() else { return };
        let name = self.store.rename(&o.name, &e.text);
        if name != o.name {
            o.name = name;
            self.arrange();
            self.save();
        }
        self.dirty();
    }

    fn logical(&self, l: LPARAM) -> (f32, f32) {
        ((l.0 & 0xFFFF) as i16 as f32 / self.scale, (l.0 >> 16 & 0xFFFF) as i16 as f32 / self.scale)
    }
    fn at(&self, x: f32, y: f32) -> Option<usize> {
        let p = self.shown_page();
        self.active().iter().position(|s| s.page == p && inside(&rect(s.x, s.y, CELL.0, CELL.1), x, y))
    }
    /// The search field, logical.
    fn field(&self) -> D2D_RECT_F {
        rect((self.size.0 - 280.0) / 2.0, 48.0, 280.0, 34.0)
    }
    fn dots_y(&self) -> f32 {
        self.open_rect().map_or(self.size.1 - 68.0, |r| r.bottom - 20.0)
    }
    /// Page whose dot is under the pointer. Larger than the dot, to be easy to hit.
    fn dot(&self, x: f32, y: f32) -> Option<usize> {
        let n = self.active_pages();
        let i = (x - (self.size.0 - n as f32 * 18.0) / 2.0) / 18.0;
        (n > 1 && (y - self.dots_y()).abs() < 14.0 && i >= 0.0 && (i as usize) < n).then_some(i as usize)
    }
    fn title_rect(&self) -> Option<D2D_RECT_F> {
        self.open_rect().map(|r| rect((r.left + r.right) / 2.0 - 160.0, r.top + 14.0, 320.0, 36.0))
    }

    /// What dropping here would do.
    fn target(&self) -> Option<Drop> {
        let d = self.drag.as_ref()?;
        let (x, y) = d.at;
        let p = self.shown_page();
        let me = d.what.entry();
        let own = |s: &Slot| match (&s.what, &d.what) {
            (What::App(a), What::App(b)) => a == b,
            (What::Folder(a, _), What::Folder(b, _)) => a == b,
            _ => false,
        };
        let cells = || self.active().iter().filter(move |s| s.page == p && !s.often);
        let hit = cells().find(|s| inside(&rect(s.x, s.y, CELL.0, CELL.1), x, y));
        let Some(s) = hit else {
            // Beside the grid: behind the nearest cell of that row, else at the end of the page.
            let row = cells().filter(|s| (s.y..s.y + CELL.1).contains(&y));
            let near = row.min_by(|a, b| (a.x - x).abs().total_cmp(&(b.x - x).abs()));
            let near = near.or_else(|| cells().next_back());
            return Some(near.map_or(Drop::End, |s| Drop::Beside(s.what.entry(), x > s.x + CELL.0 / 2.0)));
        };
        if own(s) {
            return None;
        }
        let rx = (x - s.x) / CELL.0;
        let joins =
            matches!(me, Entry::App(_)) && self.open.is_none() && (0.28..0.72).contains(&rx) && y < s.y + ICON + 18.0;
        Some(if joins { Drop::Join(s.what.entry()) } else { Drop::Beside(s.what.entry(), rx >= 0.5) })
    }
    fn drop(&mut self) {
        let to = self.target();
        let Some(d) = self.drag.take() else { return };
        // SAFETY: own timer.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_FLIP);
        }
        let me = d.what.entry();
        let folder = self.open.as_ref().map(|o| o.name.clone());
        match (to, me, folder) {
            (Some(Drop::Join(e)), Entry::App(a), _) => {
                if let Some(n) = self.store.join(&a, &e, t("New group")) {
                    let fresh = matches!(e, Entry::App(_));
                    self.arrange();
                    // A new group wants a name.
                    if fresh {
                        self.open_folder(&n);
                        if let Some(o) = &mut self.open {
                            let mut e = Edit::default();
                            e.insert(own(&n));
                            e.select_all();
                            o.rename = Some(e);
                        }
                    }
                }
            }
            (Some(Drop::Beside(Entry::App(n), after)), Entry::App(a), Some(f)) => self.store.within(&f, &a, &n, after),
            (Some(Drop::Beside(n, after)), me, None) => self.store.put(&me, Some(&n), after),
            (Some(Drop::End), me, None) => self.store.put(&me, None, true),
            _ => {}
        }
        self.rearranged();
    }
    fn dragged(&mut self, x: f32, y: f32) {
        if let Some(d) = &mut self.drag {
            d.at = (x, y);
        }
        if self.drag.is_none() {
            let Some((px, py, Some(i))) = self.press else { return };
            if (x - px).hypot(y - py) < 8.0 || self.searching() {
                return;
            }
            let Some(s) = self.active().get(i).filter(|s| !s.often) else { return };
            self.drag = Some(Drag { what: s.what.clone(), at: (x, y) });
            self.commit_name();
        }
        // Out of the folder: carry on in the grid.
        if let Some(r) = self.open_rect()
            && !inside(&rect(r.left - 20.0, r.top - 20.0, r.right - r.left + 40.0, r.bottom - r.top + 40.0), x, y)
        {
            self.open = None;
        }
        let edge = self.open.is_none() && (x < 70.0 || x > self.size.0 - 70.0);
        // SAFETY: own timer.
        unsafe {
            if edge {
                let _ = SetTimer(Some(self.hwnd), T_FLIP, 600, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), T_FLIP);
            }
        }
        self.dirty();
    }

    fn want(&mut self, target: &str) {
        if !self.bitmaps.contains_key(target) && self.icons.request(target) {
            self.bitmaps.insert(target.into(), None);
        }
    }

    fn draw(&mut self) -> Result<()> {
        let pal = self.look.on_glass(self.panel.backdrop_dark());
        self.panel.set_palette(pal);
        let (pw, ph) = self.panel.size();
        self.panel.set_rect([0.0, 0.0, pw as f32, ph as f32], 0.0);
        let x = self.slide.x;
        let visible = |s: &&Slot| (s.page as f32 - x).abs() < 1.0;
        // Icons of this page and of its neighbours, so turning a page shows no gaps.
        let mut need = vec![];
        for s in self.slots.iter().filter(|s| (s.page as f32 - x).abs() < 1.6) {
            match &s.what {
                What::App(t) => need.push(t.clone()),
                What::Folder(_, v) => need.extend(v.iter().take(9).cloned()),
            }
        }
        need.extend(self.open.iter().flat_map(|o| &o.slots).filter_map(|s| match &s.what {
            What::App(t) => Some(t.clone()),
            _ => None,
        }));
        for n in need {
            self.want(&n);
        }
        let drop = self.target();
        let scene = Scene {
            fg: pal.text,
            accent: self.look.accent,
            dark: self.look.dark,
            bitmaps: &self.bitmaps,
            apps: &self.apps,
            by: &self.by,
            drag: self.drag.as_ref(),
            drop: drop.as_ref(),
        };
        let (s, (w, h)) = (self.scale, self.size);
        let (f, dots, title) = (self.field(), self.dots_y(), self.title_rect());
        let grid_dots = h - 68.0;
        let frame = self.open_rect();
        let (slots, open, sel) = (&self.slots, &self.open, self.sel);
        let (edit, pages, page, loaded) = (&self.edit, self.pages, self.page, self.loaded);
        let searching = !edit.text.trim().is_empty();
        let (fg, accent) = (pal.text, self.look.accent);
        let text = &mut self.text;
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
            if slots.is_empty() {
                let head = if loaded { t("No apps found") } else { t("Loading…") };
                let tw = c.measure(4, Font::Search, head)?;
                c.label(5, Font::Search, head, rect((w - tw) / 2.0, h / 2.0 - 40.0, tw + 4.0, 40.0), fg)?;
                if loaded && searching {
                    let m = fill("Press Enter to search everywhere for “{}”", &[&edit.text.trim()]);
                    let tw = c.measure(6, Font::Body, &m)?.min(w - 80.0);
                    c.label(7, Font::Body, &m, rect((w - tw) / 2.0, h / 2.0 + 4.0, tw + 4.0, 28.0), fg)?;
                }
            }
            if let Some(first) = slots.iter().find(|s| s.often) {
                let dx = -x * w;
                if dx > -w {
                    let hr = rect(first.x + dx + 12.0, first.y - 26.0, 300.0, 22.0);
                    c.label(8, Font::SmallBold, t("Frequently used"), hr, fg)?;
                    let ly = first.y + CELL.1 + GAP / 2.0 - 4.0;
                    c.rrect(rect(first.x + dx + 12.0, ly, w - 2.0 * (first.x + 12.0), 1.0), 0.0, fg, 0.16)?;
                }
            }
            for (i, sl) in slots.iter().enumerate().filter(|(_, s)| visible(s)) {
                let dx = (sl.page as f32 - x) * w;
                scene.cell(&mut c, 100 + i as u64 * 4, sl, dx, open.is_none() && sel == Some(i))?;
            }
            let dot_row = |c: &mut Canvas, n: usize, on: usize, y: f32| -> Result<()> {
                let x0 = (w - n as f32 * 18.0) / 2.0;
                for p in 0..if n > 1 { n } else { 0 } {
                    let a = if p == on { 0.95 } else { 0.35 };
                    c.rrect(rect(x0 + p as f32 * 18.0 + 5.0, y - 4.0, 8.0, 8.0), 4.0, fg, a)?;
                }
                Ok(())
            };
            if open.is_none() {
                dot_row(&mut c, pages, page, grid_dots)?;
            }
            if let (Some(o), Some(r), Some(tr)) = (open, frame, title) {
                let (bg, k) = if scene.dark { ([0.13, 0.13, 0.15], 0.93) } else { ([0.96, 0.96, 0.97], 0.93) };
                c.rrect(rect(0.0, 0.0, w, h), 0.0, [0.0; 3], 0.28)?;
                c.rrect(r, 34.0, bg, k)?;
                let ink = if scene.dark { [0.96; 3] } else { [0.08, 0.08, 0.1] };
                if let Some(e) = &o.rename {
                    c.rrect(tr, 10.0, ink, 0.10)?;
                    ui::field(&mut c, 40, e, rect(tr.left + 14.0, tr.top, 292.0, 36.0), ink, accent)?;
                } else {
                    let n = own(&o.name);
                    let tw = c.measure(41, Font::Search, n)?.min(320.0);
                    c.label(42, Font::Search, n, rect((w - tw) / 2.0, tr.top, tw + 4.0, 36.0), ink)?;
                }
                let inner = Scene { fg: ink, ..scene };
                for (i, sl) in o.slots.iter().enumerate().filter(|(_, s)| s.page == o.page) {
                    inner.cell(&mut c, 50_000 + i as u64 * 4, sl, 0.0, sel == Some(i))?;
                }
                dot_row(&mut c, o.pages, o.page, dots)?;
            }
            if let Some(d) = scene.drag {
                let r = rect(d.at.0 - ICON / 2.0, d.at.1 - ICON / 2.0, ICON, ICON);
                scene.icon(&mut c, 90_000, &d.what, r, 0.92)?;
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

    /// The text being edited: a folder's name, or the search.
    fn line(&mut self) -> &mut Edit {
        match self.open.as_mut().and_then(|o| o.rename.as_mut()) {
            Some(e) => e,
            None => &mut self.edit,
        }
    }
    fn renaming(&self) -> bool {
        self.open.as_ref().is_some_and(|o| o.rename.is_some())
    }
    /// After the text changed.
    fn typed(&mut self) {
        if self.renaming() { self.dirty() } else { self.refilter() }
    }

    fn key(&mut self, w: WPARAM) {
        let (k, ctrl, shift, _) = ui::key(w);
        let k = VIRTUAL_KEY(k);
        let renaming = self.renaming();
        match k {
            VK_ESCAPE if self.drag.is_some() => {
                (self.drag, self.press) = (None, None);
                self.dirty();
            }
            VK_ESCAPE if renaming => {
                if let Some(o) = &mut self.open {
                    o.rename = None;
                }
                self.dirty();
            }
            VK_ESCAPE if self.open.is_some() => self.close_folder(),
            VK_ESCAPE => quit(0),
            VK_RETURN if renaming => self.commit_name(),
            VK_RETURN => match self.sel {
                Some(s) => self.activate(s),
                None if self.loaded && self.searching() && self.slots.is_empty() => {
                    ui::appearance::launch("search.exe", &["--show", "--query", self.edit.text.trim()]);
                    quit(200);
                }
                None => {}
            },
            VK_LEFT if renaming => {
                self.line().left(shift);
                self.dirty();
            }
            VK_RIGHT if renaming => {
                self.line().right(shift);
                self.dirty();
            }
            VK_HOME | VK_END if renaming => {
                if k == VK_HOME {
                    self.line().home(shift)
                } else {
                    self.line().end(shift)
                }
                self.dirty();
            }
            VK_LEFT => self.select(-1, 0),
            VK_RIGHT | VK_TAB => self.select(1, 0),
            VK_UP => self.select(0, -1),
            VK_DOWN => self.select(0, 1),
            VK_PRIOR => self.turn(false),
            VK_NEXT => self.turn(true),
            VK_BACK | VK_DELETE => {
                if k == VK_BACK {
                    self.line().backspace(ctrl)
                } else {
                    self.line().delete()
                }
                self.typed();
            }
            VK_V if ctrl => {
                if let Some(s) = ui::clip::paste(self.hwnd) {
                    self.line().insert(&s);
                    self.typed();
                }
            }
            VK_A if ctrl && !shift => {
                self.line().select_all();
                self.dirty();
            }
            _ => {}
        }
    }

    fn click(&mut self, x: f32, y: f32) {
        if self.renaming() && self.title_rect().is_some_and(|r| inside(&r, x, y)) {
            return;
        }
        self.commit_name();
        if let Some(p) = self.dot(x, y) {
            return self.go(p);
        }
        if let Some(i) = self.at(x, y) {
            return self.activate(i);
        }
        if let Some(r) = self.open_rect() {
            if self.title_rect().is_some_and(|r| inside(&r, x, y)) {
                if let Some(o) = &mut self.open {
                    let mut e = Edit::default();
                    e.insert(own(&o.name));
                    e.select_all();
                    o.rename = Some(e);
                }
                self.dirty();
            } else if !inside(&r, x, y) {
                self.close_folder();
            }
            return;
        }
        if inside(&self.field(), x, y) {
            // Always ready for typing; a click there must not leave.
            self.edit.end(false);
            return self.dirty();
        }
        quit(0);
    }
}

/// What drawing a cell needs besides the cell.
#[derive(Clone, Copy)]
struct Scene<'a> {
    fg: Rgb,
    accent: Rgb,
    dark: bool,
    bitmaps: &'a HashMap<String, Option<ID2D1Bitmap1>>,
    apps: &'a [sources::App],
    by: &'a HashMap<String, usize>,
    drag: Option<&'a Drag>,
    drop: Option<&'a Drop>,
}

impl Scene<'_> {
    fn bitmap(&self, c: &Canvas, target: &str, r: D2D_RECT_F, a: f32) -> Result<()> {
        match self.bitmaps.get(target).and_then(Option::as_ref) {
            // SAFETY: inside BeginDraw/EndDraw.
            Some(b) => unsafe {
                c.dc.DrawBitmap(b, Some(&r), a, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None);
                Ok(())
            },
            None => c.rrect(r, (r.right - r.left) * 0.225, self.fg, 0.10 * a),
        }
    }
    fn icon(&self, c: &mut Canvas, _slot: u64, what: &What, r: D2D_RECT_F, a: f32) -> Result<()> {
        match what {
            What::App(t) => self.bitmap(c, t, r, a),
            What::Folder(_, v) => {
                let s = r.right - r.left;
                let (p, g) = (s * 0.03, s * 0.94);
                c.rrect(rect(r.left + p, r.top + p, g, g), g * 0.225, self.fg, 0.16 * a)?;
                let (pad, m) = (g * 0.10, g * 0.25);
                let step = (g - 2.0 * pad - m) / 2.0;
                for (i, t) in v.iter().take(9).enumerate() {
                    let x = r.left + p + pad + (i % 3) as f32 * step;
                    let y = r.top + p + pad + (i / 3) as f32 * step;
                    self.bitmap(c, t, rect(x, y, m, m), a)?;
                }
                Ok(())
            }
        }
    }
    fn cell(&self, c: &mut Canvas, slot: u64, s: &Slot, dx: f32, on: bool) -> Result<()> {
        let (x, y) = (s.x + dx, s.y);
        let e = s.what.entry();
        let carried = !s.often && self.drag.is_some_and(|d| d.what.entry() == e);
        let mut r = rect(x + (CELL.0 - ICON) / 2.0, y + 10.0, ICON, ICON);
        match self.drop {
            Some(Drop::Join(t)) if *t == e && !s.often => {
                c.rrect(rect(r.left - 8.0, r.top - 8.0, ICON + 16.0, ICON + 16.0), 24.0, self.fg, 0.22)?;
                r = rect(r.left + 4.0, r.top + 4.0, ICON - 8.0, ICON - 8.0);
            }
            Some(Drop::Beside(t, after)) if *t == e && !s.often => {
                let bx = if *after { x + CELL.0 - 1.5 } else { x - 1.5 };
                c.rrect(rect(bx, y + 14.0, 3.0, ICON - 8.0), 1.5, self.accent, 1.0)?;
            }
            _ if on && self.drag.is_none() => {
                c.rrect(rect(x + 8.0, y, CELL.0 - 16.0, CELL.1 - 8.0), 18.0, self.fg, 0.13)?;
            }
            _ => {}
        }
        self.icon(c, slot + 2, &s.what, r, if carried { 0.25 } else { 1.0 })?;
        let name = match &s.what {
            What::App(t) => self.by.get(t).map_or("", |i| self.apps[*i].name.as_str()),
            What::Folder(n, _) => own(n),
        };
        c.wrapped(slot, Font::Body, name, rect(x + 6.0, y + ICON + 14.0, CELL.0 - 12.0, 40.0), self.fg)
    }
}

struct Access(HWND);
impl uia::Source for Access {
    fn name(&self) -> String {
        with(|a| a.open.as_ref().map(|o| own(&o.name).to_string())).flatten().unwrap_or_else(|| "Launchpad".into())
    }
    fn is_list(&self) -> bool {
        true
    }
    fn ids(&self) -> Vec<u64> {
        with(|a| (1..=a.active().len() as u64).collect()).unwrap_or_default()
    }
    fn info(&self, id: u64) -> Option<uia::Info> {
        with(|a| {
            let k = (id as usize).checked_sub(1)?;
            let s = a.active().get(k)?;
            let mut o = POINT::default();
            // SAFETY: own window.
            unsafe {
                let _ = ClientToScreen(a.hwnd, &mut o);
            }
            let px = |v: f32, d: i32| (v * a.scale) as i32 + d;
            let on = a.sel == Some(k);
            let (name, help) = match &s.what {
                What::App(t) => (a.app(t).map(|x| x.name.clone()).unwrap_or_default(), String::new()),
                What::Folder(n, v) => (own(n).to_string(), fill("{} apps", &[&v.len()])),
            };
            Some(uia::Info {
                name,
                rect: RECT {
                    left: px(s.x, o.x),
                    top: px(s.y, o.y),
                    right: px(s.x + CELL.0, o.x),
                    bottom: px(s.y + CELL.1, o.y),
                },
                selected: on,
                focused: on,
                offscreen: s.page != a.shown_page(),
                place: (k + 1, a.active().len()),
                help,
                range: None,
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
        with(|a| a.at(p.x as f32 / a.scale, p.y as f32 / a.scale)).flatten().map(|i| i as u64 + 1)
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

thread_local!(static HIDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// Hides Launchpad; it stays ready for the next opening. `_ms` was the delay before the old process ended.
fn quit(_ms: u32) {
    // The focus leaving because of this is not a click elsewhere.
    HIDING.set(true);
    // SAFETY: own window; posted so it also works from inside `with`.
    unsafe {
        if let Some(h) = ui::appearance::find("VitrineLaunchpad") {
            let _ = ShowWindowAsync(h, SW_HIDE);
            let _ = SetTimer(Some(h), T_BYE, 10, None);
        }
    }
}

/// Reads the installed apps on a worker; the result arrives as WM_APPS.
fn read_apps(hwnd: HWND) -> Receiver<Vec<sources::App>> {
    let (tx, rx) = channel();
    let raw = hwnd.0 as isize;
    let _ = std::thread::Builder::new().name("apps".into()).spawn(move || {
        let Ok(_com) = ComApartment::new(COINIT_APARTMENTTHREADED) else { return };
        if tx.send(sources::apps().unwrap_or_default()).is_ok() {
            // SAFETY: posting to a window that may be gone only fails.
            unsafe {
                let _ = PostMessageW(Some(HWND(raw as _)), WM_APPS, WPARAM(0), LPARAM(0));
            }
        }
    });
    rx
}

impl App {
    /// After hiding: back to the first page with an empty search, nothing held.
    fn rest(&mut self) {
        self.armed = false;
        self.open = None;
        self.press = None;
        self.drag = None;
        self.sel = None;
        self.edit = Edit::default();
        self.utf16 = Utf16::default();
        self.page = 0;
        self.slide = Spring::new(0.0, 16.0);
        self.refilter();
        // SAFETY: own window.
        unsafe {
            let _ = ReleaseCapture();
            let _ = KillTimer(Some(self.hwnd), T_FLIP);
        }
    }
    fn visible(&self) -> bool {
        // SAFETY: plain query.
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }
    /// Shows the ready window: drawn first, then put on screen and given the keyboard.
    fn show(&mut self) {
        let look = Look::current();
        if look.ap != self.look.ap || look.dark != self.look.dark {
            self.look = look;
            self.panel.restyle(params(&self.look), self.look.palette);
            self.panel.reset_background();
        }
        let now = qpc();
        if now - self.refreshed > STALE {
            self.refreshed = now;
            self.rx = read_apps(self.hwnd);
        }
        self.last = now;
        self.paint();
        // SAFETY: own window; the opener passed its foreground right on.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.armed = true;
    }
}

/// Asks the dock to pin an app.
fn pin(h: HWND, name: &str, target: &str) {
    let Some(dock) = ui::appearance::find("VitrineDock") else { return };
    let s = wide(&format!("{name}\n{target}"));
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

/// No borrow may be held: the menu runs its own message loop.
fn menu(h: HWND, what: Option<What>) {
    const OPEN: usize = 1;
    const ADMIN: usize = 2;
    const WHERE: usize = 3;
    const PIN: usize = 4;
    const HIDE: usize = 5;
    const REMOVE: usize = 6;
    const RENAME: usize = 7;
    const UNGROUP: usize = 8;
    const SHOW: usize = 9;
    const RESET: usize = 10;
    let hidden = with(|a| a.store.hidden.len()).unwrap_or(0);
    let mut items: Vec<(usize, &'static str, bool)> = vec![];
    match &what {
        Some(What::App(target)) => {
            // Store apps have no file of their own to run or to show.
            let file = target.contains(".exe") || target.contains(".EXE") || target.contains(".msc");
            items.extend([
                (OPEN, "Open", true),
                (ADMIN, "Run as administrator", file),
                (WHERE, "Open file location", !target.contains('!')),
                (0, "", true),
                (PIN, "Keep in Dock", ui::appearance::find("VitrineDock").is_some()),
                (HIDE, "Hide from Launchpad", true),
                (0, "", true),
                (REMOVE, "Uninstall in Windows Settings…", true),
            ]);
        }
        Some(What::Folder(..)) => {
            items.extend([(OPEN, "Open", true), (RENAME, "Rename", true), (UNGROUP, "Ungroup", true)]);
        }
        None => items.extend([(SHOW, "Show hidden apps", hidden > 0), (RESET, "Reset the arrangement…", true)]),
    }
    // SAFETY: menu destroyed; owner is ours.
    let id = unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        for (id, label, on) in items {
            let f = match (id, on) {
                (0, _) => MF_SEPARATOR,
                (_, true) => MF_STRING,
                _ => MF_STRING | MF_GRAYED,
            };
            let _ = AppendMenuW(m, f, id, &HSTRING::from(t(label)));
        }
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let r = ui::menu::track(h, m, p.x, p.y);
        let _ = DestroyMenu(m);
        r.0 as usize
    };
    match (id, what) {
        (OPEN, Some(What::App(target))) => {
            with(|a| a.start(&target));
        }
        (ADMIN, Some(What::App(target))) => {
            with(|a| {
                a.store.started(&target, today());
                a.save();
            });
            shell::run(Action::Admin, target);
            // Windows asks first; the question needs a process to belong to.
            quit(1500);
        }
        (WHERE, Some(What::App(target))) => {
            shell::run(Action::Location, target);
            quit(1500);
        }
        (PIN, Some(What::App(target))) => {
            let name = with(|a| a.app(&target).map(|x| x.name.clone())).flatten();
            if let Some(n) = name {
                pin(h, &n, &target);
            }
        }
        (HIDE, Some(What::App(target))) => {
            with(|a| {
                a.store.hidden.insert(target);
                a.rearranged();
            });
        }
        (REMOVE, Some(_)) => {
            shell::run(Action::Open, "ms-settings:appsfeatures".into());
            quit(400);
        }
        (OPEN | RENAME, Some(What::Folder(n, _))) => {
            with(|a| {
                a.open_folder(&n);
                if id == RENAME
                    && let Some(o) = &mut a.open
                {
                    let mut e = Edit::default();
                    e.insert(own(&n));
                    e.select_all();
                    o.rename = Some(e);
                }
            });
        }
        (UNGROUP, Some(What::Folder(n, _))) => {
            with(|a| {
                a.store.dissolve(&n);
                a.rearranged();
            });
        }
        (SHOW, _) => {
            with(|a| {
                a.store.hidden.clear();
                a.rearranged();
            });
        }
        (RESET, _) => {
            with(|a| a.armed = false);
            let ok = ui::menu::ask(
                h,
                "Launchpad",
                t("Sort all apps by name again and dissolve all groups?"),
                t("Reset the arrangement…").trim_end_matches('…'),
                t("Cancel"),
            );
            with(|a| {
                a.armed = true;
                if ok {
                    a.store.items.clear();
                    a.store.merge(&a.apps, &admin_tools());
                    a.page = 0;
                    a.rearranged();
                }
            });
        }
        _ => {}
    }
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
        WM_UIA => {
            with(|a| {
                let k = (l.0 as usize).wrapping_sub(1);
                if let Some(p) = a.active().get(k).map(|s| s.page) {
                    a.sel = Some(k);
                    a.go(p);
                    if w.0 == 1 {
                        a.activate(k);
                    }
                }
            });
        }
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
                    a.by = v.iter().enumerate().map(|(i, x)| (x.target.clone(), i)).collect();
                    (a.apps, a.loaded) = (v, true);
                    let before = a.store.items.len();
                    a.store.merge(&a.apps, &admin_tools());
                    // The first arrangement is only written once the user changes something.
                    if before > 0 && a.store.items.len() != before {
                        a.save();
                    }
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
        WM_TIMER if w.0 == T_FLIP => {
            with(|a| {
                let x = a.drag.as_ref().map(|d| d.at.0);
                match x {
                    Some(x) if x < 70.0 => a.turn(false),
                    Some(x) if x > a.size.0 - 70.0 => a.turn(true),
                    // SAFETY: own timer.
                    _ => unsafe {
                        let _ = KillTimer(Some(h), T_FLIP);
                    },
                }
            });
        }
        WM_TIMER if w.0 == T_BYE => {
            // SAFETY: own timer.
            unsafe {
                let _ = KillTimer(Some(h), T_BYE);
            }
            HIDING.set(false);
            with(|a| {
                if !a.visible() {
                    a.rest();
                }
            });
        }
        m if m == ui::appearance::LAUNCHPAD_TOGGLE => {
            with(|a| {
                if a.visible() {
                    quit(0);
                } else if qpc() - a.lost > 0.3 {
                    // A click on the opener (Dock, corner) takes the focus first and hides it: that click
                    // meant "close", so it stays closed.
                    a.show();
                }
            });
        }
        // SAFETY: plain request to end the message loop.
        m if m == ui::appearance::LAUNCHPAD_EXIT => unsafe { PostQuitMessage(0) },
        WM_LBUTTONDOWN => {
            with(|a| {
                let (x, y) = a.logical(l);
                a.press = Some((x, y, a.at(x, y)));
                // SAFETY: own window.
                unsafe { SetCapture(h) };
            });
        }
        WM_MOUSEMOVE => {
            with(|a| {
                let (x, y) = a.logical(l);
                if a.press.is_some() {
                    return a.dragged(x, y);
                }
                let i = a.at(x, y);
                if i.is_some() && i != a.sel {
                    a.sel = i;
                    a.dirty();
                }
            });
        }
        WM_LBUTTONUP => {
            // SAFETY: releases our own capture. The message it sends must not find the state borrowed.
            unsafe {
                let _ = ReleaseCapture();
            }
            with(|a| {
                let (x, y) = a.logical(l);
                let pressed = a.press.take();
                if a.drag.is_some() {
                    a.drop();
                } else if let Some((.., i)) = pressed
                    && (i.is_none() || i == a.at(x, y))
                {
                    a.click(x, y);
                }
            });
        }
        WM_RBUTTONUP => {
            let what = with(|a| {
                if a.drag.is_some() || a.renaming() {
                    return None;
                }
                let (x, y) = a.logical(l);
                let what = a.at(x, y).map(|i| a.active()[i].what.clone());
                // Beside the cells: the menu of the grid itself.
                (what.is_some() || a.open.is_none()).then_some(what)
            });
            if let Some(Some(what)) = what {
                menu(h, what);
            }
        }
        WM_SETCURSOR if l.0 as u16 == HTCLIENT as u16 => {
            let mut p = POINT::default();
            // SAFETY: own window; system cursors.
            unsafe {
                let _ = GetCursorPos(&mut p);
                let _ = ScreenToClient(h, &mut p);
                let over = with(|a| {
                    let (x, y) = (p.x as f32 / a.scale, p.y as f32 / a.scale);
                    match a.title_rect() {
                        Some(r) => inside(&r, x, y),
                        None => inside(&a.field(), x, y),
                    }
                });
                if let Ok(c) = LoadCursorW(None, if over == Some(true) { IDC_IBEAM } else { IDC_ARROW }) {
                    SetCursor(Some(c));
                }
            }
            return LRESULT(1);
        }
        WM_MOUSEWHEEL => {
            with(|a| a.turn((w.0 >> 16) as i16 <= 0));
        }
        WM_IME_SETCONTEXT => {
            // SAFETY: forwarding with the composition-window bit cleared.
            return unsafe { DefWindowProcW(h, m, w, LPARAM(l.0 & !0x8000_0000)) };
        }
        WM_IME_STARTCOMPOSITION => {}
        WM_IME_COMPOSITION | WM_IME_ENDCOMPOSITION => {
            with(|a| if ui::ime::apply(h, m, l, a.line()) { a.typed() } else { a.dirty() });
        }
        WM_CHAR => {
            with(|a| {
                if let Some(c) = a.utf16.push(w.0 as u16)
                    && !c.is_control()
                {
                    a.line().insert(c.encode_utf8(&mut [0; 4]));
                    a.typed();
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
            if with(|a| a.armed) == Some(true) && !HIDING.get() {
                with(|a| a.lost = qpc());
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
        let has = |a: &str| std::env::args().any(|x| x == a);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Some(o) = ui::appearance::find("VitrineLaunchpad") {
                if has("--quit") {
                    let _ = PostMessageW(Some(o), ui::appearance::LAUNCHPAD_EXIT, WPARAM(0), LPARAM(0));
                } else if !has("--background") {
                    ui::appearance::launchpad();
                }
            }
            return Ok(());
        }
        if has("--quit") {
            return Ok(());
        }
        let background = has("--background");
        // The graphics device takes longest to make: it starts now, alongside the rest.
        glass_engine::Gpu::prewarm();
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
        let rx = read_apps(hwnd);
        let scale = ui::dpi(hwnd) as f32 / 96.0;
        let look = Look::current();
        let mut panel = Panel::new(hwnd, pw as u32, ph as u32, params(&look), look.palette, WM_BG)?;
        panel.set_shape(0.0, 0.0);
        let (itx, icon_rx) = channel();
        let icons = Icons::start((96.0 * scale) as i32, move |mut i| {
            i.px = icon::even(&i.px, i.size as usize);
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
            by: HashMap::new(),
            store: load_store(),
            slots: vec![],
            pages: 1,
            open: None,
            press: None,
            drag: None,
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
            refreshed: qpc(),
            lost: 0.0,
        }));
        if !background {
            // The list is usually ready by now; avoids a flash of "Loading".
            platform_windows::window::pump_until(120.0, || with(|a| a.loaded) == Some(true));
            with(App::paint);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            with(|a| a.armed = true);
        }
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
        sources::App::new(n, n, "")
    }
    #[test]
    fn finds_by_name() {
        let a = [app("Zoom"), app("Uninstall Zoom"), app("Máy tính"), app("Visual Studio Code")];
        let names = |q: &str| filter(&a, q, &|_| 0.0).into_iter().map(|i| a[i].name.as_str()).collect::<Vec<_>>();
        assert_eq!(names("may tinh"), ["Máy tính"]);
        assert_eq!(names("vsc"), ["Visual Studio Code"]);
        assert_eq!(names("zoom"), ["Zoom", "Uninstall Zoom"]);
        assert!(names("qqq").is_empty());
    }

    /// As in the Start menu: the program's own name finds it, the closer name wins a tie, used apps come first.
    #[test]
    fn finds_like_the_start_menu() {
        let a = [
            sources::App::new("Git CMD", "git", r"C:\Program Files\Git\git-cmd.exe"),
            sources::App::new("Command Palette", "palette", ""),
            sources::App::new(
                "Command Prompt",
                r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\cmd.exe",
                r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\cmd.exe",
            ),
            sources::App::new("Developer Command Prompt for VS 2022", "dev", r"C:\Windows\System32\cmd.exe"),
            sources::App::new("Anaconda Prompt", "anaconda", r"C:\Windows\System32\cmd.exe"),
        ];
        let first = |q: &str, used: &dyn Fn(&str) -> f32| a[filter(&a, q, used)[0]].name.as_str();
        let none = |_: &str| 0.0;
        assert_eq!(first("cmd", &none), "Command Prompt");
        // Shortcuts that merely start cmd.exe come after it, and before a name that only contains the word.
        let order = filter(&a, "cmd", &none);
        let at = |n: &str| order.iter().position(|i| a[*i].name == n).unwrap();
        assert!(at("Command Prompt") < at("Anaconda Prompt") && at("Anaconda Prompt") < at("Git CMD"));
        assert_eq!(first("command p", &none), "Command Prompt");
        assert_eq!(first("command prompt", &none), "Command Prompt");
        assert_eq!(first("command pa", &none), "Command Palette");
        // Started often lately: first among close matches.
        let palette = |t: &str| if t == "palette" { 6.0 } else { 0.0 };
        assert_eq!(first("command", &palette), "Command Palette");
    }
}
