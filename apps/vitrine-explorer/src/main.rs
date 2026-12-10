#![windows_subsystem = "windows"]
//! Finder-inspired file explorer. One process hosts all windows; a second launch opens a new window
//! in the running process.
//! vitrine-explorer [PATH] [--safe] [--exit-with-last]
mod access;
mod batch;
mod compare;
mod drop;
mod icons;
mod model;
mod peek;
mod places;
mod tags;
mod view;
mod work;

use file_system::ops::{self, Op, Outcome};
use file_system::{SortBy, transfer};
use model::{Mode, Tab};
use platform_windows::{Handle, wide};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use ui::chrome;
use ui::edit::{Edit, Utf16};
use ui::lang::{fill, t as tr};
use ui::shell::{self, Action};
use ui::uia;
use view::{Field, Hot, Ui};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{InvalidateRect, ScreenToClient, ValidateRect};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::*;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("VitrineExplorer");
const WM_BG: u32 = WM_APP + 1;
const WM_LISTING: u32 = WM_APP + 2;
const WM_CHANGED: u32 = WM_APP + 3;
const WM_IMAGE: u32 = WM_APP + 4;
const WM_OPDONE: u32 = WM_APP + 5;
const WM_MODAL: u32 = WM_APP + 6;
const WM_PLACES: u32 = WM_APP + 7;
const WM_COLUMN: u32 = WM_APP + 8;
const WM_PEEK: u32 = WM_APP + 9;
const T_RENAME: usize = 7;
/// Pause in typing before a search everywhere is sent.
const T_SEARCH: usize = 8;
/// WM_COPYDATA to and from the search process.
const FILES: usize = 0x4649;
const FOUND: usize = 0x4648;
const WM_COMPARE: u32 = WM_APP + 30;
// Own context menu commands.
const M_TAB: u32 = transfer::OWN;
const M_PATH: u32 = transfer::OWN + 1;
const M_TERMINAL: u32 = transfer::OWN + 2;
const M_BATCH: u32 = transfer::OWN + 3;
const M_QUICK: u32 = transfer::OWN + 4;
const M_PEER: u32 = transfer::OWN + 5;
const M_COPY: u32 = transfer::OWN + 6;
const M_MOVE: u32 = transfer::OWN + 7;
const M_COMPARE: u32 = transfer::OWN + 71;
const M_UNTAG: u32 = transfer::OWN + 10;
const M_TAG: u32 = transfer::OWN + 11;
const COPYDATA_OPEN: usize = 0x5654_5831;

/// Work that runs a nested message loop; executed with no borrow held.
enum Modal {
    Menu {
        x: i32,
        y: i32,
        items: Vec<PathBuf>,
        dir: PathBuf,
        extended: bool,
        /// The item is a sidebar entry, not the selection.
        place: bool,
    },
    Drag(Vec<PathBuf>),
    /// Tagged items of one colour, to jump to.
    Tagged {
        x: i32,
        y: i32,
        items: Vec<PathBuf>,
    },
}

pub struct Win {
    /// The search field looks everywhere instead of filtering this folder.
    pub everywhere: bool,
    /// Text of the last search everywhere sent.
    asked: String,
    /// Text being selected with the mouse in a field.
    selecting: bool,
    /// When a double click selected a word in a field: a click soon after selects all of it (a triple click).
    word_click: Option<std::time::Instant>,
    /// Item clicked once more after it was selected: renamed unless a double click follows.
    slow: Option<usize>,
    hwnd: HWND,
    ui: Ui,
    tabs: Vec<Tab>,
    cur: usize,
    mode: Mode,
    preview: bool,
    edit: Edit,
    field: Field,
    utf16: Utf16,
    status: String,
    generation: u64,
    loader: Option<work::Loader>,
    watch: Option<work::Watch>,
    /// Loader and watcher of the inactive pane.
    peer_load: (Option<work::Loader>, Option<work::Watch>),
    /// Divider being dragged.
    edge: Option<Hot>,
    list_tx: Sender<work::Listing>,
    list_rx: Receiver<work::Listing>,
    image_rx: Receiver<work::Image>,
    op_tx: Sender<(Result<Outcome>, bool)>,
    op_rx: Receiver<(Result<Outcome>, bool)>,
    place_rx: Receiver<places::Data>,
    col_tx: Sender<work::Column>,
    col_rx: Receiver<work::Column>,
    undo: Vec<ops::Undo>,
    /// The item being renamed: its name when F2 was pressed and its identity.
    renaming: Option<(String, Option<(u32, u64)>)>,
    /// Items cut to the clipboard; it is emptied once they have really moved.
    cut: Option<Vec<PathBuf>>,
    running: usize,
    modal: Option<Modal>,
    press: Option<(i32, i32, usize, bool)>,
    typed: (String, std::time::Instant),
    target: Option<IDropTarget>,
    tags: tags::Tags,
    /// Recently closed tabs, newest last.
    closed: Vec<PathBuf>,
    /// Rubber band: start and end in list content coordinates, and the selection it extends.
    band: Option<Band>,
    quick: bool,
    /// Comparison of the two panes, over everything else.
    sheet: Option<compare::Sheet>,
    peek: Option<peek::Peek>,
    job: Option<(PathBuf, peek::Job)>,
    peek_tx: Sender<peek::Peek>,
    peek_rx: Receiver<peek::Peek>,
    access: uia::List,
    /// Last state told to screen readers: focused item and number of items.
    told: (Option<u64>, usize),
    /// Ancestor listings for column view.
    columns: HashMap<PathBuf, (Vec<file_system::Entry>, Vec<u32>)>,
}

#[derive(Clone)]
struct Band {
    from: (f32, f32),
    to: (f32, f32),
    base: std::collections::HashSet<usize>,
}

type Shared = Rc<RefCell<Win>>;
thread_local!(static WINS: RefCell<HashMap<isize, Shared>> = RefCell::new(HashMap::new()));
thread_local!(static MENU: RefCell<Option<Rc<transfer::Menu>>> = const { RefCell::new(None) });

fn win(h: HWND) -> Option<Shared> {
    WINS.with(|w| w.try_borrow().ok()?.get(&(h.0 as isize)).cloned())
}

pub fn with<T>(h: HWND, f: impl FnOnce(&mut Win) -> T) -> Option<T> {
    let w = win(h)?;
    let mut g = w.try_borrow_mut().ok()?;
    Some(f(&mut g))
}

impl Win {
    pub fn tab(&self) -> &Tab {
        &self.tabs[self.cur]
    }
    fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.cur]
    }
    fn wake(&self, m: u32) -> work::Wake {
        work::Wake(self.hwnd.0 as isize, m)
    }
    pub fn dirty(&self) {
        // SAFETY: own window.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// Loads the current tab; `fresh` also restarts the watcher.
    fn reload(&mut self, fresh: bool) {
        if fresh {
            self.remembered_sort();
        }
        self.generation += 1;
        let g = self.generation;
        let (p, v) = (self.tab().path.clone(), self.tab().view.clone());
        if places::is_search(&p) {
            // Results are not listed from a folder; they come from the search process.
            (self.loader, self.watch) = (None, None);
            self.tab_mut().loading = false;
            return self.dirty();
        }
        let over = places::is_overview(&p);
        let t = self.tab_mut();
        t.generation = g;
        t.loading = !over;
        if over {
            // Nothing to list: drives and recent files are gathered instead.
            t.set(vec![], vec![]);
            (self.loader, self.watch) = (None, None);
            self.ui.over_scroll = 0.0;
            self.ui.reload_places();
            self.set_title();
            return self.dirty();
        }
        if fresh {
            // The old watcher may be blocked in the kernel; its Drop cancels that.
            self.watch = None;
            self.watch = work::Watch::start(&p, self.wake(WM_CHANGED));
            self.ui.forget_queued();
            self.set_title();
            // SAFETY: own window properties used by the benchmark harness.
            unsafe {
                let _ = RemovePropW(self.hwnd, w!("Vitrine.First"));
                let _ = RemovePropW(self.hwnd, w!("Vitrine.Full"));
            }
        }
        self.loader = Some(work::load(&p, &v, g, self.list_tx.clone(), self.wake(WM_LISTING)));
        if self.mode == Mode::Columns {
            self.load_columns();
        }
        self.dirty();
    }

    /// Loads the inactive pane.
    fn reload_peer(&mut self, fresh: bool) {
        self.generation += 1;
        let (g, wake, tx) = (self.generation, self.wake(WM_LISTING), self.list_tx.clone());
        let changed = self.wake(WM_CHANGED);
        let Some(t) = self.tabs[self.cur].peer.as_mut() else {
            self.peer_load = (None, None);
            return;
        };
        if places::is_overview(&t.path) {
            t.set(vec![], vec![]);
            t.loading = false;
            self.peer_load = (None, None);
            return;
        }
        t.generation = g;
        t.loading = true;
        if fresh {
            self.peer_load.1 = None;
            self.peer_load.1 = work::Watch::start(&t.path, changed);
        }
        self.peer_load.0 = Some(work::load(&t.path, &t.view, g, tx, wake));
        self.dirty();
    }

    /// Tells the layout about split view.
    fn sync(&mut self) {
        let t = &self.tabs[self.cur];
        self.ui.split = t.peer.as_ref().map(|_| view::Split { right: t.right, ratio: self.ui.layout.ratio });
    }
    fn toggle_split(&mut self) {
        self.close_field();
        let t = &mut self.tabs[self.cur];
        if t.peer.take().is_some() {
            t.right = false;
            self.peer_load = (None, None);
        } else {
            let mut p = Tab::new(&t.path);
            p.view = t.view.clone();
            p.view.filter.clear();
            t.right = false;
            t.peer = Some(Box::new(p));
            self.reload_peer(true);
        }
        self.sync();
        self.reveal();
        self.dirty();
    }
    /// Makes the other pane the active one.
    fn focus_peer(&mut self) {
        self.close_field();
        let t = &mut self.tabs[self.cur];
        let Some(mut p) = t.peer.take() else { return };
        p.right = !t.right;
        std::mem::swap(t, &mut *p);
        t.peer = Some(p);
        std::mem::swap(&mut self.loader, &mut self.peer_load.0);
        std::mem::swap(&mut self.watch, &mut self.peer_load.1);
        self.sync();
        self.ui.forget_queued();
        self.set_title();
        self.dirty();
    }
    /// Exchanges the folders of the two panes; the active side stays.
    fn swap_panes(&mut self) {
        self.focus_peer();
        let t = &mut self.tabs[self.cur];
        t.right = !t.right;
        self.sync();
        self.dirty();
    }
    /// Compares the folders of the two panes.
    fn compare(&mut self) {
        let t = self.tab();
        let pair = t.peer.as_ref().map(|p| (t.path.clone(), p.path.clone(), t.right));
        match pair {
            Some((a, b, right)) if a != b && !places::is_overview(&a) && !places::is_overview(&b) => {
                let (l, r) = if right { (b, a) } else { (a, b) };
                self.sheet = Some(compare::Sheet::start(&l, &r, self.wake(WM_COMPARE)));
            }
            Some((a, b, _)) if a == b => self.status = tr("Both panes show the same folder.").into(),
            _ => self.status = tr("Compare needs two folders side by side (F3).").into(),
        }
        self.dirty();
    }
    fn sheet_press(&mut self, b: compare::Button) {
        let Some(s) = &mut self.sheet else { return };
        let ops = s.press(b);
        if ops.is_some() || b == compare::Button::Close {
            self.sheet = None;
        }
        if let Some(o) = ops {
            self.run_ops(o, false);
        }
        self.dirty();
    }
    /// Copies or moves the selection into the folder of the other pane.
    fn across(&mut self, mv: bool) {
        let items = self.tab().selection();
        let Some(to) = self.tab().peer.as_ref().map(|p| p.path.clone()) else {
            self.status = tr("Split view is off. F3 opens it.").into();
            return;
        };
        if places::is_overview(&to) || items.is_empty() {
            return;
        }
        if items.iter().all(|i| i.parent() == Some(to.as_path())) {
            self.status = tr("Both panes show the same folder.").into();
            return;
        }
        self.drop_files(items, to, mv);
    }
    fn open_in_peer(&mut self, p: &Path) {
        if self.tab().peer.is_none() {
            self.toggle_split();
        }
        if let Some(t) = self.tabs[self.cur].peer.as_mut()
            && t.navigate(p)
        {
            self.reload_peer(true);
        }
        self.dirty();
    }
    fn toggle_sidebar(&mut self) {
        self.ui.layout.sidebar = !self.ui.layout.sidebar;
        self.ui.layout.save();
        self.ui.place();
        self.reveal();
        self.dirty();
    }
    /// Opens a place of the sidebar or overview.
    fn go_place(&mut self, i: usize) {
        let Some(p) = self.ui.data.places.get(i).cloned() else { return };
        if p.path.as_os_str() == places::TRASH {
            return shell::run(Action::Open, places::TRASH.into());
        }
        self.navigate(&p.path);
    }
    /// Commands that need a real folder.
    fn real(&self) -> bool {
        !places::is_overview(&self.tab().path)
    }

    fn load_columns(&mut self) {
        let chain: Vec<PathBuf> = self.tab().path.ancestors().skip(1).take(2).map(Into::into).collect();
        self.columns.retain(|k, _| chain.contains(k));
        for p in chain {
            if !p.as_os_str().is_empty() && !self.columns.contains_key(&p) {
                // Reserved right away so it is requested once.
                self.columns.insert(p.clone(), (vec![], vec![]));
                work::column(p, self.col_tx.clone(), self.wake(WM_COLUMN));
            }
        }
    }

    fn set_title(&self) {
        let t = wide(&format!("{} - Vitrine", self.tab().title()));
        // SAFETY: own window.
        unsafe {
            let _ = SetWindowTextW(self.hwnd, PCWSTR(t.as_ptr()));
        }
    }

    fn navigate(&mut self, to: &Path) {
        self.close_field();
        if self.tab_mut().navigate(to) {
            self.reload(true);
        }
    }

    fn rearrange(&mut self) {
        let t = self.tab_mut();
        let o = file_system::arrange(&t.entries, &t.view);
        let e = std::mem::take(&mut t.entries);
        // `set` resolves names through the old entries, so selection is translated first.
        t.entries = e.clone();
        t.set(e, o);
        self.dirty();
    }

    fn on_listing(&mut self) {
        while let Ok(l) = self.list_rx.try_recv() {
            let g = l.generation;
            let found = self.tabs.iter_mut().find_map(|t| {
                if t.generation == g {
                    return Some(t);
                }
                t.peer.as_deref_mut().filter(|p| p.generation == g)
            });
            let Some(t) = found else { continue };
            // A refresh keeps showing the old list until the new one is complete.
            if !l.complete && !t.entries.is_empty() && t.len() > l.order.len() {
                continue;
            }
            t.set(l.entries, l.order);
            t.loading = !l.complete;
            if l.complete {
                t.error = l.error;
            }
            let (n, full) = (t.entries.len(), l.complete);
            // SAFETY: integer values stored as window properties.
            unsafe {
                if full {
                    let _ = SetPropW(self.hwnd, w!("Vitrine.Full"), Some(HANDLE((n + 1) as _)));
                }
            }
        }
        self.follow_rename();
        self.reveal();
        self.dirty();
    }

    /// The row being renamed may have moved in a new listing: the field moves with it, or closes.
    fn follow_rename(&mut self) {
        let Field::Rename(pos) = self.field else { return };
        let Some((name, _)) = &self.renaming else { return };
        let t = self.tab();
        if t.at(pos).is_some_and(|e| e.name == *name) {
            return;
        }
        match (0..t.len()).find(|i| t.at(*i).is_some_and(|e| e.name == *name)) {
            Some(i) => {
                self.field = Field::Rename(i);
                self.tab_mut().click(i, false, false);
            }
            None => {
                self.status = tr("The item was changed or removed meanwhile; nothing was renamed.").into();
                self.close_field();
            }
        }
    }

    /// Keeps the focused row visible and the scroll position in range.
    fn reveal(&mut self) {
        let g = self.ui.geo(self.mode, self.preview, self.tabs.len());
        let t = &mut self.tabs[self.cur];
        if let Some(f) = t.focus {
            t.scroll = g.reveal(f, t.scroll);
        }
        t.scroll = t.scroll.clamp(0.0, g.max_scroll(t.len()));
    }

    /// Keeps the Quick Look / info content in step with the focused item.
    fn look(&mut self) {
        let want = if self.quick || self.preview {
            let t = self.tab();
            t.focus.and_then(|f| Some((t.path_at(f)?, t.at(f)?.is_dir())))
        } else {
            None
        };
        let Some((p, dir)) = want else {
            (self.job, self.peek) = (None, None);
            return;
        };
        if self.job.as_ref().is_some_and(|j| j.0 == p) {
            return;
        }
        self.peek = None;
        let job = peek::start(p.clone(), dir, self.peek_tx.clone(), self.wake(WM_PEEK));
        self.job = Some((p, job));
    }
    fn on_peek(&mut self) {
        while let Ok(p) = self.peek_rx.try_recv() {
            if self.job.as_ref().is_some_and(|j| j.0 == p.path) {
                self.peek = Some(p);
            }
        }
        self.dirty();
    }
    /// Selected positions in display order.
    fn picked(&self) -> Vec<usize> {
        let mut v: Vec<usize> = self.tab().selected.iter().copied().collect();
        v.sort_unstable();
        v
    }
    /// Names a batch rename would give, for the live preview.
    pub fn batch_names(&self) -> Vec<(usize, String)> {
        if self.field != Field::Batch {
            return vec![];
        }
        let v = self.picked();
        let t = self.tab();
        let items: Vec<(String, bool)> =
            v.iter().filter_map(|i| t.at(*i)).map(|e| (e.name.clone(), e.is_dir())).collect();
        v.into_iter().zip(batch::names(&items, &self.edit.text)).collect()
    }
    fn commit_batch(&mut self) {
        let new = self.batch_names();
        let t = self.tab();
        let old: std::collections::HashSet<String> =
            new.iter().filter_map(|x| t.at(x.0)).map(|e| e.name.to_lowercase()).collect();
        // Every entry of the folder, shown or not.
        let others = t.entries.iter().map(|e| e.name.to_lowercase()).filter(|n| !old.contains(n)).collect();
        let names: Vec<String> = new.iter().map(|x| x.1.clone()).collect();
        if let Some(e) = batch::problem(&names, &others) {
            self.status = e;
            return self.dirty();
        }
        let mut ops = vec![];
        let mut clash = false;
        for (i, n) in &new {
            let (Some(e), Some(p)) = (t.at(*i), t.path_at(*i)) else { continue };
            if e.name != *n {
                // Taking a name another item of the batch still holds needs an intermediate step.
                clash |= !e.name.eq_ignore_ascii_case(n) && old.contains(&n.to_lowercase());
                ops.push((p, n.clone()));
            }
        }
        if clash {
            self.status = tr("A new name is still used by another selected item. Try another pattern.").into();
            return self.dirty();
        }
        self.close_field();
        self.run_ops(ops.into_iter().map(|(item, name)| Op::Rename { item, name }).collect(), false);
    }
    fn tag(&mut self, c: Option<usize>) {
        // Another window may have changed the file.
        self.tags = tags::Tags::load();
        for p in self.tab().selection() {
            self.tags.set(&p, c);
        }
        self.tags.save();
        self.dirty();
    }
    fn terminal(&self) {
        if !self.real() {
            return;
        }
        let d = self.tab().path.clone();
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let ps = format!("{root}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe");
        use std::os::windows::process::CommandExt;
        // CREATE_NEW_CONSOLE: this process has none to share.
        let _ = std::process::Command::new(ps).arg("-NoExit").current_dir(d).creation_flags(0x10).spawn();
    }
    fn copy_paths(&self) {
        let mut v = self.tab().selection();
        if v.is_empty() {
            v.push(self.tab().path.clone());
        }
        let s: Vec<String> = v.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        ui::clip::copy(self.hwnd, &s.join("\r\n"));
    }
    fn reopen(&mut self) {
        match self.closed.pop() {
            Some(p) => self.open_tab(&p),
            None => self.status = tr("No closed tab").into(),
        }
    }
    /// Pointer position in list content coordinates.
    fn content(&self, x: i32, y: i32) -> (f32, f32) {
        let (l, t) = self.ui.list_origin(self);
        let (x, y) = self.ui.local(x, y);
        (x - l, y - t + self.tab().scroll)
    }
    fn sweep(&mut self, x: i32, y: i32) {
        let to = self.content(x, y);
        let g = self.ui.geo(self.mode, self.preview, self.tabs.len());
        let Some(b) = &mut self.band else { return };
        b.to = to;
        let mut sel = b.base.clone();
        let n = self.tabs[self.cur].len();
        sel.extend(g.within(n, b.from, b.to));
        self.tabs[self.cur].selected = sel;
        // Near an edge the list follows.
        let h = g.h;
        let v = to.1 - self.tabs[self.cur].scroll;
        let d = if v < 12.0 {
            -30.0
        } else if v > h - 12.0 {
            30.0
        } else {
            0.0
        };
        if d != 0.0 {
            let max = g.max_scroll(n);
            self.ui.scroll_by(&mut self.tabs[self.cur], d, max);
        }
        self.dirty();
    }

    fn open_pos(&mut self, pos: usize) {
        let Some(p) = self.tab().path_at(pos) else { return };
        let dir = self.tab().at(pos).is_some_and(|e| e.is_dir());
        if dir { self.navigate(&p) } else { shell::run(Action::Open, p.to_string_lossy().into_owned()) }
    }

    fn run_ops(&mut self, ops: Vec<Op>, undoing: bool) {
        if ops.is_empty() {
            return;
        }
        self.running += 1;
        let (tx, wake, h) = (self.op_tx.clone(), self.wake(WM_OPDONE), self.hwnd.0 as isize);
        let _ = std::thread::Builder::new().name("file-op".into()).spawn(move || {
            let r = platform_windows::ComApartment::new(windows::Win32::System::Com::COINIT_APARTMENTTHREADED)
                .and_then(|_com| ops::perform(&ops, Some(HWND(h as _)), undoing));
            let _ = tx.send((r, undoing));
            wake.post();
        });
    }

    fn on_op_done(&mut self) {
        while let Ok((r, undoing)) = self.op_rx.try_recv() {
            self.running -= 1;
            match r {
                Ok(o) => {
                    self.status = if o.aborted {
                        fill("Stopped after {} item(s)", &[&o.done.len()])
                    } else if o.failed > 0 {
                        fill("{} item(s) could not be processed", &[&o.failed])
                    } else if o.replaced > 0 && !undoing {
                        fill("{} file(s) replaced; this cannot be undone", &[&o.replaced])
                    } else if undoing {
                        tr("Undone").into()
                    } else {
                        String::new()
                    };
                    let mut moved = false;
                    for d in &o.done {
                        if let file_system::ops::Done::Moved { from, to } = d {
                            moved |= self.tags.moved(from, to);
                        }
                    }
                    if moved {
                        self.tags.save();
                    }
                    // A cut is only taken off the clipboard once its files have really moved.
                    if let Some(c) = self.cut.take() {
                        let moved = o
                            .done
                            .iter()
                            .any(|d| matches!(d, file_system::ops::Done::Moved { from, .. } if c.contains(from)));
                        if moved && !o.aborted {
                            transfer::clear_clipboard();
                        }
                    }
                    if !undoing {
                        match o.undo() {
                            Some(i) => {
                                self.undo.push(i);
                                if self.undo.len() > 50 {
                                    self.undo.remove(0);
                                }
                            }
                            None if !o.done.is_empty() => self.undo.clear(),
                            None => {}
                        }
                    }
                }
                Err(e) => self.status = e.message(),
            }
        }
        self.reload(false);
    }

    fn paste(&mut self) {
        if !self.real() {
            return;
        }
        let Some((items, cut)) = transfer::from_clipboard() else { return };
        let to = self.tab().path.clone();
        if cut {
            self.cut = Some(items.clone());
        }
        self.drop_files(items, to, cut);
    }

    pub fn drop_files(&mut self, items: Vec<PathBuf>, to: PathBuf, mv: bool) {
        if transfer::into_itself(&items, &to) {
            self.status = tr("A folder can't be moved or copied into itself.").into();
            self.dirty();
            return;
        }
        // Moving to where the items already are is a no-op.
        if mv && items.iter().all(|i| i.parent() == Some(to.as_path())) {
            return;
        }
        self.run_ops(vec![if mv { Op::Move { items, to } } else { Op::Copy { items, to } }], false);
    }

    /// Folder a drop at this client position goes to. Never a pseudo path.
    pub fn drop_dir(&self, x: i32, y: i32) -> Option<PathBuf> {
        let p = self.drop_at(x, y);
        (!places::is_overview(&p) && p.as_os_str() != places::TRASH).then_some(p)
    }
    fn drop_at(&self, x: i32, y: i32) -> PathBuf {
        match self.ui.hit(self, x, y) {
            Hot::Other(i) => {
                let Some(t) = &self.tab().peer else { return self.tab().path.clone() };
                match i.filter(|i| t.at(*i).is_some_and(|e| e.is_dir())).and_then(|i| t.path_at(i)) {
                    Some(p) => p,
                    None => t.path.clone(),
                }
            }
            Hot::Item(i) if self.tab().at(i).is_some_and(|e| e.is_dir()) => {
                self.tab().path_at(i).unwrap_or_else(|| self.tab().path.clone())
            }
            Hot::Place(i) => self.ui.data.places.get(i).map(|p| p.path.clone()).unwrap_or_default(),
            Hot::Crumb(p) => p,
            _ => self.tab().path.clone(),
        }
    }

    fn start_field(&mut self, f: Field, text: &str, select: usize) {
        self.edit = Edit::default();
        self.edit.insert(text);
        self.edit.home(false);
        // Select up to the extension so typing keeps it.
        self.edit.caret = select.min(self.edit.text.len());
        self.set_field(f);
        self.dirty();
    }
    /// The IME is off outside text fields: list shortcuts and type-ahead need raw letters.
    fn set_field(&mut self, f: Field) {
        self.field = f;
        ui::ime::enable(self.hwnd, f != Field::None);
    }
    fn close_field(&mut self) {
        if self.field == Field::Filter {
            self.edit = Edit::default();
            if !self.tab().view.filter.is_empty() {
                self.tab_mut().view.filter.clear();
                self.rearrange();
            }
        }
        self.set_field(Field::None);
        self.dirty();
    }
    fn rename(&mut self) {
        if self.tab().selected.len() > 1 {
            return self.start_field(Field::Batch, "", 0);
        }
        let Some(pos) = self.tab().focus else { return };
        let Some(e) = self.tab().at(pos).cloned() else { return };
        let stem = if e.is_dir() { e.name.len() } else { e.name.rfind('.').filter(|i| *i > 0).unwrap_or(e.name.len()) };
        self.renaming = Some((e.name.clone(), self.tab().path_at(pos).and_then(|p| file_system::identity(&p))));
        self.tab_mut().click(pos, false, false);
        self.start_field(Field::Rename(pos), &e.name, stem);
    }
    fn commit(&mut self) {
        let text = self.edit.text.trim_end().to_string();
        match self.field {
            Field::Rename(_) => {
                let Some((old, id)) = self.renaming.clone() else { return self.close_field() };
                let p = match self.field {
                    Field::Rename(i) if places::is_search(&self.tab().path) => {
                        self.tab().path_at(i).unwrap_or_default()
                    }
                    _ => self.tab().path.join(&old),
                };
                // The list may have changed meanwhile; only the item F2 was pressed on is renamed.
                if file_system::identity(&p) != id || id.is_none() {
                    self.status = tr("The item was changed or removed meanwhile; nothing was renamed.").into();
                    return self.close_field();
                }
                if let Some(e) = file_system::name_error(&text) {
                    self.status = tr(e).into();
                    self.dirty();
                    return;
                }
                self.close_field();
                if text != old {
                    self.tab_mut().pending = Some(text.clone());
                    self.run_ops(vec![Op::Rename { item: p, name: text }], false);
                }
            }
            Field::Address => {
                let p = PathBuf::from(text.trim().trim_matches('"'));
                // Existence of network paths can block; the loader reports errors instead.
                if p.is_absolute() {
                    self.navigate(&p);
                } else {
                    self.status = tr("Enter a full path.").into();
                }
                self.close_field();
            }
            Field::Filter => {
                self.set_field(Field::None);
                self.dirty();
            }
            Field::Batch => self.commit_batch(),
            Field::None => {}
        }
    }
    fn field_changed(&mut self) {
        if self.field == Field::Filter && self.everywhere {
            // SAFETY: own timer; restarted with every key.
            unsafe {
                let _ = SetTimer(Some(self.hwnd), T_SEARCH, 180, None);
            }
            return self.dirty();
        }
        if self.field == Field::Filter {
            let f = search_engine::fold::fold(self.edit.text.trim());
            self.tab_mut().view.filter = f;
            self.tab_mut().scroll = 0.0;
            self.rearrange();
        }
        self.dirty();
    }

    /// Asks the search process for files and folders everywhere.
    fn search_everywhere(&mut self) {
        let q = self.edit.text.trim().to_string();
        if q.is_empty() {
            return;
        }
        let Some(s) = ui::appearance::find("VitrineSearch") else {
            self.status = tr("Search everywhere needs Vitrine Search running.").into();
            return self.dirty();
        };
        self.asked = q.clone();
        let w = platform_windows::wide(&q);
        let c = windows::Win32::System::DataExchange::COPYDATASTRUCT {
            dwData: FILES,
            cbData: (w.len() * 2) as u32,
            lpData: w.as_ptr() as *mut _,
        };
        // SAFETY: data lives for the synchronous call; a hung receiver times out.
        unsafe {
            SendMessageTimeoutW(
                s,
                WM_COPYDATA,
                WPARAM(self.hwnd.0 as usize),
                LPARAM(&raw const c as isize),
                SMTO_ABORTIFHUNG,
                1000,
                None,
            );
        }
        self.status = tr("Searching…").into();
        self.dirty();
    }
    /// Results from the search process: shown as a listing of their own, which Back leaves.
    fn found(&mut self, json: &str) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return };
        let q = v["q"].as_str().unwrap_or_default().to_string();
        if q != self.asked {
            return;
        }
        let paths: Vec<PathBuf> =
            v["hits"].as_array().into_iter().flatten().filter_map(|h| h.get(1)?.as_str().map(PathBuf::from)).collect();
        let mut entries = vec![];
        let mut origins = vec![];
        for p in paths {
            use std::os::windows::fs::MetadataExt;
            // symlink_metadata never follows links to offline places.
            let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
            let Some(name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
            entries.push(file_system::Entry {
                name,
                size: m.file_size(),
                modified: m.last_write_time(),
                attrs: m.file_attributes(),
            });
            origins.push(p);
        }
        let target = PathBuf::from(format!("{}{q}", places::SEARCH));
        if self.tab().path != target {
            // One results page in the history, however often the text changes.
            if places::is_search(&self.tab().path) {
                self.tab_mut().path = target;
            } else {
                self.tab_mut().navigate(&target);
            }
            (self.loader, self.watch) = (None, None);
            self.set_title();
        }
        let t = self.tab_mut();
        // Hidden files stay hidden here too, unless they are shown everywhere.
        let order = file_system::arrange(&entries, &t.view);
        let n = order.len();
        t.origins = origins;
        t.set(entries, order);
        t.loading = !v["done"].as_bool().unwrap_or(true);
        t.error = None;
        self.status = fill("{} results", &[&n]);
        self.reveal();
        self.dirty();
    }

    fn open_tab(&mut self, p: &Path) {
        let mut t = Tab::new(p);
        t.view = self.tab().view.clone();
        t.view.filter.clear();
        self.cur += 1;
        self.tabs.insert(self.cur, t);
        self.sync();
        self.reload(true);
        self.reload_peer(true);
    }
    fn switch(&mut self, i: usize) {
        if i < self.tabs.len() && i != self.cur {
            self.close_field();
            self.cur = i;
            self.sync();
            self.reload(true);
            self.reload_peer(true);
        }
    }
    fn close_tab(&mut self, i: usize) {
        if self.tabs.len() == 1 {
            // SAFETY: own window; posted so the borrow ends first.
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            return;
        }
        let t = self.tabs.remove(i);
        self.closed.push(t.path);
        if self.closed.len() > 20 {
            self.closed.remove(0);
        }
        let was = self.cur;
        if self.cur > i || self.cur == self.tabs.len() {
            self.cur -= 1;
        }
        self.sync();
        if was == i || self.cur != was {
            self.reload(true);
            self.reload_peer(true);
        }
        self.dirty();
    }
    fn sort(&mut self, by: SortBy) {
        let v = &mut self.tab_mut().view;
        v.descending = if v.by == by { !v.descending } else { matches!(by, SortBy::Modified | SortBy::Size) };
        v.by = by;
        let (by, down) = (v.by, v.descending);
        // Remembered for this folder only.
        let key = self.tab().path.to_string_lossy().to_lowercase();
        let code =
            [SortBy::Name, SortBy::Modified, SortBy::Kind, SortBy::Size].iter().position(|b| *b == by).unwrap_or(0);
        let l = &mut self.ui.layout;
        if code == 0 && !down {
            l.sorts.remove(&key);
        } else {
            l.sorts.insert(key, (code as u8, down));
        }
        while l.sorts.len() > 500 {
            let Some(k) = l.sorts.keys().next().cloned() else { break };
            l.sorts.remove(&k);
        }
        l.save();
        self.rearrange();
    }
    /// The order this folder was last shown in, or by name.
    fn remembered_sort(&mut self) {
        let key = self.tab().path.to_string_lossy().to_lowercase();
        let (code, down) = self.ui.layout.sorts.get(&key).copied().unwrap_or((0, false));
        let v = &mut self.tab_mut().view;
        v.by = [SortBy::Name, SortBy::Modified, SortBy::Kind, SortBy::Size][(code as usize).min(3)];
        v.descending = down;
    }
    fn set_mode(&mut self, m: Mode) {
        self.mode = m;
        if m == Mode::Columns {
            self.load_columns();
        }
        self.reveal();
        self.dirty();
    }
    fn delete(&mut self, recycle: bool) {
        let items = self.tab().selection();
        if !items.is_empty() {
            self.run_ops(vec![Op::Delete { items, recycle }], false);
        }
    }
    fn new_folder(&mut self) {
        if !self.real() {
            return;
        }
        let dir = self.tab().path.clone();
        let name = file_system::free_name(&dir, tr("New folder"));
        self.tab_mut().pending = Some(name.clone());
        self.run_ops(vec![Op::NewFolder { dir, name }], false);
    }
    fn go(&mut self, forward: bool) {
        let ok = if forward { self.tab_mut().go_forward() } else { self.tab_mut().go_back() };
        if ok {
            self.close_field();
            self.reload(true);
        }
    }
    fn up(&mut self) {
        if let Some(p) = self.tab().up() {
            self.navigate(&p);
        }
    }

    fn field_key(&mut self, k: VIRTUAL_KEY, ctrl: bool, shift: bool) -> bool {
        let before = self.edit.text.clone();
        match k {
            VK_ESCAPE => {
                self.close_field();
                return true;
            }
            VK_RETURN => {
                self.commit();
                return true;
            }
            // Ctrl moves and selects by words, as in Windows edit fields.
            VK_LEFT if ctrl => self.edit.word_left_move(shift),
            VK_RIGHT if ctrl => self.edit.word_right_move(shift),
            VK_LEFT => self.edit.left(shift),
            VK_RIGHT => self.edit.right(shift),
            VK_HOME => self.edit.home(shift),
            VK_END => self.edit.end(shift),
            VK_BACK => self.edit.backspace(ctrl),
            VK_DELETE if ctrl => self.edit.delete_word(),
            VK_DELETE => self.edit.delete(),
            VK_A if ctrl => self.edit.select_all(),
            VK_Z if ctrl => self.edit.undo(),
            VK_V if ctrl => {
                if let Some(t) = ui::clip::paste(self.hwnd) {
                    self.edit.insert(&t);
                }
            }
            VK_C if ctrl => ui::clip::copy(self.hwnd, self.edit.selected()),
            VK_X if ctrl => {
                ui::clip::copy(self.hwnd, self.edit.selected());
                if !self.edit.selected().is_empty() {
                    self.edit.delete();
                }
            }
            // Filtering keeps list navigation available.
            VK_DOWN | VK_UP if self.field == Field::Filter => {
                self.set_field(Field::None);
                return false;
            }
            _ => return false,
        }
        if self.edit.text != before {
            self.field_changed()
        } else {
            self.dirty()
        }
        true
    }

    fn key(&mut self, w: WPARAM) -> bool {
        let (k, ctrl, shift, alt) = ui::key(w);
        let k = VIRTUAL_KEY(k);
        if let Some(s) = &mut self.sheet {
            match k {
                VK_ESCAPE | VK_F9 => self.sheet = None,
                VK_RETURN => self.sheet_press(compare::Button::Copy),
                VK_DOWN => s.scroll(30.0),
                VK_UP => s.scroll(-30.0),
                VK_NEXT => s.scroll(300.0),
                VK_PRIOR => s.scroll(-300.0),
                _ => {}
            }
            self.dirty();
            return true;
        }
        if self.field != Field::None && !alt && self.field_key(k, ctrl, shift) {
            return true;
        }
        if self.field != Field::None && !ctrl && !alt && !matches!(k, VK_F5 | VK_DOWN | VK_UP) {
            return false;
        }
        let g = self.ui.geo(self.mode, self.preview, self.tabs.len());
        let page = ((g.h / g.cell_h) as usize).max(1) * g.cols;
        self.status.clear();
        match k {
            VK_RETURN if alt => {
                for p in self.tab().selection().into_iter().take(1) {
                    shell::run(Action::Properties, p.to_string_lossy().into_owned());
                }
            }
            VK_LEFT if alt => self.go(false),
            VK_RIGHT if alt => self.go(true),
            VK_UP if alt => self.up(),
            VK_D if alt => self.start_address(),
            VK_P if alt => {
                self.preview = !self.preview;
                self.reveal();
            }
            VK_BACK => self.go(false),
            VK_F2 => self.rename(),
            VK_F3 => self.toggle_split(),
            VK_F6 => self.focus_peer(),
            VK_TAB if !ctrl && !alt && self.tab().peer.is_some() => self.focus_peer(),
            VK_F7 => self.across(false),
            VK_F8 => self.across(true),
            VK_F9 => self.compare(),
            VK_B if ctrl => self.toggle_sidebar(),
            VK_HOME if alt => self.navigate(Path::new(places::OVERVIEW)),
            VK_F5 => {
                self.reload(true);
                self.reload_peer(true);
                self.ui.reload_places();
            }
            VK_DELETE => self.delete(!shift),
            VK_RETURN => {
                let sel: Vec<usize> = self.tab().selected.iter().copied().collect();
                match sel[..] {
                    [one] => self.open_pos(one),
                    _ => {
                        for i in sel.into_iter().take(15) {
                            if self.tab().at(i).is_some_and(|e| !e.is_dir())
                                && let Some(p) = self.tab().path_at(i)
                            {
                                shell::run(Action::Open, p.to_string_lossy().into_owned());
                            }
                        }
                    }
                }
            }
            VK_ESCAPE if self.quick => self.quick = false,
            VK_ESCAPE => {
                self.tab_mut().clear();
                self.close_filter();
            }
            VK_DOWN | VK_UP | VK_LEFT | VK_RIGHT | VK_NEXT | VK_PRIOR | VK_HOME | VK_END => {
                let n = self.tab().len() as isize;
                let d = match k {
                    VK_DOWN => g.cols as isize,
                    VK_UP => -(g.cols as isize),
                    VK_RIGHT if g.cols > 1 => 1,
                    VK_LEFT if g.cols > 1 => -1,
                    VK_NEXT => page as isize,
                    VK_PRIOR => -(page as isize),
                    VK_HOME => -n,
                    VK_END => n,
                    _ => return false,
                };
                self.tab_mut().step(d, shift);
                self.reveal();
            }
            VK_A if ctrl => self.tab_mut().select_all(),
            VK_C if ctrl && shift => self.copy_paths(),
            VK_C | VK_X if ctrl => {
                let s = self.tab().selection();
                if !s.is_empty()
                    && let Err(e) = transfer::to_clipboard(&s, k == VK_X)
                {
                    self.status = e.message();
                }
            }
            VK_V if ctrl => self.paste(),
            VK_Z if ctrl => match self.undo.pop() {
                Some(u) if !u.changed().is_empty() => {
                    // Something else is there now; undoing would act on it.
                    self.status = fill("{} item(s) changed since; undo skipped to protect them", &[&u.changed().len()]);
                }
                Some(u) => self.run_ops(u.ops, true),
                None => self.status = tr("Nothing to undo").into(),
            },
            VK_N if ctrl && shift => self.new_folder(),
            VK_N if ctrl => {
                let p = self.tab().path.clone();
                // SAFETY: own window; the new one is created after this borrow ends.
                unsafe {
                    let _ = PostMessageW(Some(self.hwnd), WM_COMMAND, WPARAM(1), LPARAM(0));
                }
                drop(p);
            }
            VK_SPACE if !ctrl && !alt => self.quick = !self.quick && self.tab().focus.is_some(),
            VK_T if ctrl && shift => self.reopen(),
            VK_F4 if !alt => self.terminal(),
            VK_0 if ctrl && alt => self.tag(None),
            _ if ctrl && alt && (VK_1.0..=VK_7.0).contains(&k.0) => self.tag(Some((k.0 - VK_1.0) as usize)),
            VK_T if ctrl => {
                let p = self.tab().path.clone();
                self.open_tab(&p);
            }
            VK_W if ctrl => self.close_tab(self.cur),
            VK_TAB if ctrl => {
                let n = self.tabs.len();
                self.switch((self.cur + if shift { n - 1 } else { 1 }) % n);
            }
            VK_L if ctrl => self.start_address(),
            VK_F if ctrl => {
                self.everywhere = shift;
                self.start_field(Field::Filter, "", 0);
            }
            VK_H if ctrl => {
                let v = &mut self.tab_mut().view;
                v.hidden = !v.hidden;
                self.rearrange();
            }
            VK_E if ctrl && self.real() => shell::run(Action::Reveal, self.tab().path.to_string_lossy().into_owned()),
            VK_1 if ctrl && !alt => self.set_mode(Mode::List),
            VK_2 if ctrl => self.set_mode(Mode::Grid),
            VK_3 if ctrl => self.set_mode(Mode::Columns),
            _ => return false,
        }
        self.dirty();
        true
    }
    fn close_filter(&mut self) {
        if !self.tab().view.filter.is_empty() {
            self.tab_mut().view.filter.clear();
            self.edit = Edit::default();
            self.rearrange();
        }
    }
    /// Right click on the address: copy it, or edit it.
    fn address_menu(&mut self, x: i32, y: i32) {
        let mut p = POINT { x, y };
        // SAFETY: own window.
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(self.hwnd, &mut p);
        }
        let entries = vec![ui::menu::item(1, tr("Copy address")), ui::menu::item(2, tr("Edit address"))];
        match ui::menu::popup(self.hwnd, p, entries) {
            Some(1) if self.real() => ui::clip::copy(self.hwnd, &self.tab().path.to_string_lossy()),
            Some(2) => self.start_address(),
            _ => {}
        }
    }
    fn start_address(&mut self) {
        let p = if self.real() { self.tab().path.to_string_lossy().into_owned() } else { String::new() };
        self.start_field(Field::Address, &p, p.len());
    }

    fn char(&mut self, c: char) {
        if c.is_control() {
            return;
        }
        if self.field != Field::None {
            self.edit.insert(c.encode_utf8(&mut [0; 4]));
            self.field_changed();
            return;
        }
        if c == ' ' {
            return;
        }
        // Type-ahead selection; a pause starts a new prefix.
        if self.typed.1.elapsed().as_millis() > 900 {
            self.typed.0.clear();
        }
        self.typed.1 = std::time::Instant::now();
        self.typed.0.push(c);
        if let Some(p) = self.tab().find(&self.typed.0.clone()) {
            self.tab_mut().click(p, false, false);
            self.reveal();
        }
        self.dirty();
    }

    fn press(&mut self, x: i32, y: i32, right: bool) {
        // SAFETY: own window and thread.
        unsafe {
            let _ = SetFocus(Some(self.hwnd));
        }
        let (_, ctrl, shift, _) = ui::key(WPARAM(0));
        let hot = self.ui.hit(self, x, y);
        self.cancel_slow_rename();
        if !right
            && matches!(hot, Hot::Field)
            && let Some(at) = self.ui.caret_at(&self.edit, x)
        {
            // A third click, soon after a double click: all of it.
            // SAFETY: plain query.
            let triple = self
                .word_click
                .take()
                .is_some_and(|t| t.elapsed().as_millis() <= unsafe { GetDoubleClickTime() } as u128);
            if triple {
                self.edit.select_all();
                return self.dirty();
            }
            // In the field: the caret goes where clicked, Shift extends, dragging selects.
            self.edit.caret = at;
            if !shift {
                self.edit.anchor = at;
            }
            self.selecting = true;
            // SAFETY: own window; released on button up.
            unsafe { SetCapture(self.hwnd) };
            return self.dirty();
        }
        if self.field != Field::None && !matches!(hot, Hot::Field) {
            if matches!(self.field, Field::Rename(_)) { self.commit() } else { self.set_field(Field::None) }
        }
        self.status.clear();
        // A click in the other pane first makes it the active one, then means what it says.
        if matches!(hot, Hot::Other(_)) {
            self.focus_peer();
            return self.press(x, y, right);
        }
        match hot.clone() {
            Hot::Item(i) => {
                let was = self.tab().selected.contains(&i);
                // Pressing an already selected item must not break a multi-selection before a drag.
                if !(was && !ctrl && !shift) {
                    self.tab_mut().click(i, ctrl, shift);
                }
                if !right {
                    // Beside the name, dragging an unselected row sweeps instead of moving the file.
                    let name = self.mode != Mode::List || was || self.ui.on_name(self, x);
                    if name {
                        self.press = Some((x, y, i, was && !ctrl && !shift));
                    } else {
                        self.start_band(x, y, ctrl);
                    }
                }
            }
            Hot::Blank => {
                if !ctrl && !shift {
                    self.tab_mut().clear();
                }
                if !right {
                    self.start_band(x, y, ctrl || shift);
                }
            }
            Hot::Tag(c) => {
                let mut pt = POINT { x, y };
                // SAFETY: own window.
                unsafe {
                    let _ = windows::Win32::Graphics::Gdi::ClientToScreen(self.hwnd, &mut pt);
                }
                self.modal = Some(Modal::Tagged { x: pt.x, y: pt.y, items: self.tags.with(c) });
                // SAFETY: own window; run after this borrow ends.
                unsafe {
                    let _ = PostMessageW(Some(self.hwnd), WM_MODAL, WPARAM(0), LPARAM(0));
                }
            }
            Hot::Quick => self.quick = false,
            Hot::NewFolder if !right => self.new_folder(),
            Hot::More if !right => {
                // The folder's own menu (New, Paste, View, Properties...), as from its empty space.
                let mut pt = POINT { x, y };
                // SAFETY: own window.
                unsafe {
                    let _ = windows::Win32::Graphics::Gdi::ClientToScreen(self.hwnd, &mut pt);
                }
                self.tab_mut().clear();
                self.context_menu(pt, shift);
            }
            Hot::Compare if !right => self.compare(),
            Hot::Sheet(b) if !right => self.sheet_press(b),
            _ if right => {}
            Hot::Close => chrome::press(self.hwnd, chrome::Button::Close),
            Hot::Minimize => chrome::press(self.hwnd, chrome::Button::Minimize),
            Hot::Maximize => chrome::press(self.hwnd, chrome::Button::Maximize),
            Hot::Back => self.go(false),
            Hot::Forward => self.go(true),
            Hot::Mode(m) => self.set_mode(m),
            Hot::Preview => {
                self.preview = !self.preview;
                self.reveal();
            }
            Hot::Crumb(_) | Hot::Address if right => self.address_menu(x, y),
            Hot::Crumb(p) => self.navigate(&p),
            Hot::Address => self.start_address(),
            Hot::Filter => self.start_field(Field::Filter, "", 0),
            Hot::Scope if !right => {
                self.everywhere = !self.everywhere;
                self.start_field(Field::Filter, "", 0);
            }
            Hot::Sort(s) => self.sort(s),
            Hot::Tab(i) => self.switch(i),
            Hot::CloseTab(i) => self.close_tab(i),
            Hot::NewTab => {
                let p = self.tab().path.clone();
                self.open_tab(&p);
            }
            Hot::Place(i) => self.go_place(i),
            Hot::Section(n) => {
                let c = &mut self.ui.layout.collapsed;
                if !c.remove(n) {
                    c.insert(n.into());
                }
                self.ui.layout.save();
            }
            Hot::Recent(i) => {
                if let Some(r) = self.ui.data.recent.get(i).cloned() {
                    if r.path.is_dir() {
                        self.navigate(&r.path)
                    } else {
                        shell::run(Action::Open, r.path.to_string_lossy().into_owned())
                    }
                }
            }
            Hot::Sidebar => self.toggle_sidebar(),
            Hot::Split | Hot::ClosePane => self.toggle_split(),
            Hot::SwapPanes => self.swap_panes(),
            Hot::CopyAcross => self.across(false),
            Hot::MoveAcross => self.across(true),
            Hot::OtherUp => {
                self.focus_peer();
                self.up();
            }
            Hot::SideEdge | Hot::PaneEdge => {
                self.edge = Some(hot.clone());
                // SAFETY: own window; released on button up.
                unsafe { SetCapture(self.hwnd) };
            }
            Hot::Column(p) => self.navigate(&p),
            _ => {}
        }
        if right
            && let Hot::Place(i) = hot
            && let Some(p) = self.ui.data.places.get(i).filter(|p| p.path.is_dir()).cloned()
        {
            let mut pt = POINT { x, y };
            // SAFETY: own window.
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::ClientToScreen(self.hwnd, &mut pt);
            }
            let dir = p.path.parent().map(Into::into).unwrap_or_else(|| p.path.clone());
            self.modal = Some(Modal::Menu { x: pt.x, y: pt.y, items: vec![p.path], dir, extended: shift, place: true });
            // SAFETY: own window.
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_MODAL, WPARAM(0), LPARAM(0));
            }
        }
        if right && matches!(hot, Hot::Item(_) | Hot::Blank) {
            let mut pt = POINT { x, y };
            // SAFETY: own window.
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::ClientToScreen(self.hwnd, &mut pt);
            }
            self.context_menu(pt, shift);
        }
        self.dirty();
    }

    fn cancel_slow_rename(&mut self) {
        if self.slow.take().is_some() {
            // SAFETY: own timer.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), T_RENAME);
            }
        }
    }

    fn start_band(&mut self, x: i32, y: i32, keep: bool) {
        let at = self.content(x, y);
        let base = if keep { self.tab().selected.clone() } else { Default::default() };
        self.band = Some(Band { from: at, to: at, base });
        // SAFETY: own window; released on button up.
        unsafe { SetCapture(self.hwnd) };
    }

    fn context_menu(&mut self, pt: POINT, extended: bool) {
        self.modal = Some(Modal::Menu {
            x: pt.x,
            y: pt.y,
            items: self.tab().selection(),
            dir: self.tab().path.clone(),
            extended,
            place: false,
        });
        // SAFETY: own window.
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_MODAL, WPARAM(0), LPARAM(0));
        }
    }

    fn moved(&mut self, x: i32, y: i32, held: bool) {
        if self.selecting {
            if held && let Some(at) = self.ui.caret_at(&self.edit, x) {
                self.edit.caret = at;
                self.dirty();
            }
            return;
        }
        if let Some(e) = self.edge.clone() {
            if held {
                self.ui.drag_edge(&e, x, self.preview);
                self.sync();
                self.reveal();
                return self.dirty();
            }
            self.edge = None;
        }
        if self.band.is_some() {
            if held {
                let far = self.band.as_ref().is_some_and(|b| {
                    let c = self.content(x, y);
                    (c.0 - b.from.0).abs() + (c.1 - b.from.1).abs() > 5.0 || b.to != b.from
                });
                if far {
                    self.sweep(x, y);
                }
                return;
            }
            self.band = None;
        }
        if let Some((px, py, _, _)) = self.press
            && held
        {
            // SAFETY: metrics query.
            let t = unsafe { GetSystemMetrics(SM_CXDRAG) }.max(4);
            if (x - px).abs() > t || (y - py).abs() > t {
                self.press = None;
                self.modal = Some(Modal::Drag(self.tab().selection()));
                // SAFETY: own window.
                unsafe {
                    let _ = PostMessageW(Some(self.hwnd), WM_MODAL, WPARAM(0), LPARAM(0));
                }
            }
        }
        let hot = self.ui.hit(self, x, y);
        if hot != self.ui.hot {
            self.ui.hot = hot;
            self.dirty();
        }
    }

    fn release(&mut self) {
        if std::mem::take(&mut self.selecting) {
            // SAFETY: capture taken in press.
            unsafe {
                let _ = ReleaseCapture();
            }
            return;
        }
        if self.edge.take().is_some() {
            self.ui.layout.save();
            // SAFETY: capture taken in press.
            unsafe {
                let _ = ReleaseCapture();
            }
            return;
        }
        if self.band.take().is_some() {
            // SAFETY: capture taken in start_band.
            unsafe {
                let _ = ReleaseCapture();
            }
            self.dirty();
            return;
        }
        if let Some((_, _, i, collapse)) = self.press.take() {
            if collapse {
                self.tab_mut().click(i, false, false);
            }
            // A second, slow click on the name of the one selected item renames it, as in Windows.
            if collapse && self.tab().selected.len() == 1 && self.field == Field::None && self.real() {
                self.slow = Some(i);
                // SAFETY: own window; plain query.
                unsafe {
                    let _ = SetTimer(Some(self.hwnd), T_RENAME, GetDoubleClickTime() + 60, None);
                }
            }
            // Column view opens folders on a single click.
            if self.mode == Mode::Columns
                && self.tab().selected.len() == 1
                && self.tab().at(i).is_some_and(|e| e.is_dir())
            {
                self.open_pos(i);
            }
            self.dirty();
        }
    }

    /// Verbs we implement ourselves so that undo and inline rename work.
    fn menu_verb(&mut self, v: &str) -> bool {
        match v {
            "rename" => self.rename(),
            "delete" => self.delete(true),
            "paste" => self.paste(),
            "cut" | "copy" => {
                let s = self.tab().selection();
                let _ = transfer::to_clipboard(&s, v == "cut");
            }
            "open" if self.tab().selected.len() == 1 => {
                let i = self.tab().selected.iter().next().copied().unwrap_or(0);
                self.open_pos(i);
            }
            _ => return false,
        }
        true
    }
}

/// Jumps to one of the tagged items.
fn tagged(h: HWND, x: i32, y: i32, items: &[PathBuf]) {
    // SAFETY: menu destroyed; owner is ours.
    let id = unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        for (i, p) in items.iter().take(40).enumerate() {
            let w = wide(&p.to_string_lossy().replace('&', "&&"));
            let _ = AppendMenuW(m, MF_STRING, i + 1, PCWSTR(w.as_ptr()));
        }
        let r = ui::menu::track(h, m, x, y);
        let _ = DestroyMenu(m);
        r.0 as usize
    };
    if let Some(p) = id.checked_sub(1).and_then(|i| items.get(i)) {
        with(h, |w| {
            if let Some(d) = p.parent() {
                w.navigate(d);
                w.tab_mut().pending = p.file_name().map(|n| n.to_string_lossy().into_owned());
            }
        });
    }
}

fn run_modal(h: HWND) {
    let Some(Some(m)) = with(h, |w| w.modal.take()) else { return };
    match m {
        Modal::Tagged { x, y, items } => tagged(h, x, y, &items),
        Modal::Drag(items) => {
            if !items.is_empty() {
                let _ = transfer::drag(h, &items);
            }
        }
        Modal::Menu { x, y, items, dir, extended, place } => {
            let Ok(menu) = transfer::Menu::new(h, &dir, &items, extended) else { return };
            let n = items.len();
            let tag = with(h, |w| (n == 1).then(|| w.tags.get(&items[0])).flatten()).flatten();
            if n > 0 && !place {
                let mut own: Vec<(u32, &str)> =
                    tags::COLORS.iter().enumerate().map(|(i, c)| (M_TAG + i as u32, tr(c.0))).collect();
                own.push((M_UNTAG, tr("None")));
                menu.submenu(tr("Tag"), &own, tag.map(|t| M_TAG + t as u32));
            }
            let mut own = vec![];
            if n == 1 && !place {
                own.push((M_QUICK, tr("Quick Look\tSpace")));
                if items[0].is_dir() {
                    own.push((M_TAB, tr("Open in new tab")));
                }
            }
            if place || (n == 1 && items[0].is_dir()) {
                own.push((M_PEER, tr("Open in other pane")));
            }
            if n > 0 && !place && with(h, |w| w.tab().peer.is_some()) == Some(true) {
                own.push((M_COPY, tr("Copy to other pane\tF7")));
                own.push((M_MOVE, tr("Move to other pane\tF8")));
                own.push((M_COMPARE, tr("Compare panes…\tF9")));
            }
            if n > 1 {
                own.push((M_BATCH, tr("Rename items…\tF2")));
            }
            own.push((M_PATH, tr("Copy path\tCtrl+Shift+C")));
            own.push((M_TERMINAL, tr("Open terminal here\tF4")));
            menu.prepend(&own);
            let menu = Rc::new(menu);
            MENU.set(Some(menu.clone()));
            // Drawn like the rest of Vitrine; the shell's items and their actions are unchanged.
            let id = match ui::menu::from_hmenu(menu.handle(), &|s| menu.init(s)) {
                Some(e) => ui::menu::popup(h, POINT { x, y }, e).filter(|v| *v > 0),
                None => menu.track(h, x, y),
            };
            MENU.set(None);
            let Some(id) = id else { return };
            if id >= transfer::OWN {
                with(h, |w| {
                    match id {
                        M_TAB => {
                            if let Some(p) = items.first() {
                                w.open_tab(p)
                            }
                        }
                        M_PEER => {
                            if let Some(p) = items.first() {
                                w.open_in_peer(p)
                            }
                        }
                        M_COPY => w.across(false),
                        M_MOVE => w.across(true),
                        M_COMPARE => w.compare(),
                        M_PATH => w.copy_paths(),
                        M_TERMINAL => w.terminal(),
                        M_BATCH => w.rename(),
                        M_QUICK => w.quick = true,
                        M_UNTAG => w.tag(None),
                        _ => w.tag(Some((id - M_TAG) as usize)),
                    }
                    w.dirty();
                });
                return;
            }
            let verb = menu.verb(id).unwrap_or_default();
            if !place && with(h, |w| w.menu_verb(&verb)) == Some(true) {
                return;
            }
            if let Err(e) = menu.invoke(h, id) {
                with(h, |w| {
                    w.status = e.message();
                    w.dirty();
                });
            }
        }
    }
}

fn xy(l: LPARAM) -> (i32, i32) {
    ((l.0 & 0xFFFF) as i16 as i32, (l.0 >> 16 & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let def = || unsafe { DefWindowProcW(h, m, w, l) };
    match m {
        WM_PAINT => {
            with(h, |x| {
                x.look();
                view::paint(x)
            });
            // SAFETY: own window; validated after painting so a failed borrow cannot spin.
            unsafe {
                let _ = ValidateRect(Some(h), None);
            }
            // Scroll animation keeps itself going, paced by DWM.
            with(h, |x| {
                if x.ui.animating() {
                    x.ui.wait_frame();
                    x.dirty();
                }
            });
            access::tell(h);
        }
        WM_GETOBJECT => {
            let a = with(h, |x| x.access.clone());
            return a.and_then(|a| a.get_object(w, l)).unwrap_or_else(def);
        }
        access::WM_ACT => {
            with(h, |x| access::act(x, w.0, l.0 as u64));
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCCALCSIZE | WM_NCACTIVATE | WM_NCPAINT | WM_NCHITTEST => {
            let drag = |x, y| with(h, |s| matches!(s.ui.hit(s, x, y), Hot::Drag)) == Some(true);
            return ui::chrome::message(h, m, w, l, drag).unwrap_or_else(def);
        }
        // WM_NCMOUSEMOVE: the pointer is over the caption, nothing is hovered.
        0x00A0 | 0x02A3 => {
            with(h, |s| {
                if s.ui.hot != Hot::None {
                    s.ui.hot = Hot::None;
                    s.dirty();
                }
            });
            return def();
        }
        WM_ACTIVATE => {
            with(h, |s| s.dirty());
            return def();
        }
        WM_BG => {
            with(h, |x| x.dirty());
        }
        WM_LISTING => {
            with(h, Win::on_listing);
        }
        WM_CHANGED => {
            with(h, |x| {
                x.reload(false);
                x.reload_peer(false);
            });
        }
        WM_IMAGE => {
            with(h, |x| {
                while let Ok(i) = x.image_rx.try_recv() {
                    x.ui.add_image(i);
                }
                x.dirty();
            });
        }
        WM_PLACES => {
            with(h, |x| {
                while let Ok(p) = x.place_rx.try_recv() {
                    x.ui.data = p;
                    x.dirty();
                }
            });
        }
        WM_COLUMN => {
            with(h, |x| {
                while let Ok(c) = x.col_rx.try_recv() {
                    if let Some(slot) = x.columns.get_mut(&c.path) {
                        *slot = (c.entries, c.order);
                    }
                }
                x.dirty();
            });
        }
        WM_COMPARE => {
            with(h, |s| {
                if let Some(c) = &mut s.sheet {
                    c.receive();
                }
                s.dirty();
            });
        }
        WM_PEEK => {
            with(h, Win::on_peek);
        }
        WM_OPDONE => {
            with(h, Win::on_op_done);
        }
        WM_MODAL => run_modal(h),
        WM_COMMAND if w.0 == 1 => {
            let p = with(h, |x| x.tab().path.clone());
            if let Some(p) = p {
                let _ = create(&p);
            }
        }
        WM_SIZE => {
            with(h, |x| {
                let (cw, ch) = ((l.0 & 0xFFFF) as u32, (l.0 >> 16 & 0xFFFF) as u32);
                if cw > 0 && ch > 0 {
                    // SAFETY: own window query.
                    let zoomed = unsafe { IsZoomed(h) }.as_bool();
                    x.ui.resize(cw, ch, zoomed);
                    x.reveal();
                    view::paint(x);
                }
            });
        }
        WM_MOVE => {
            with(h, |x| {
                x.ui.moved();
                x.dirty();
            });
        }
        WM_IME_SETCONTEXT => {
            // SAFETY: forwarding with the composition-window bit cleared.
            return unsafe { DefWindowProcW(h, m, w, LPARAM(l.0 & !0x8000_0000)) };
        }
        WM_IME_STARTCOMPOSITION => {}
        WM_IME_COMPOSITION | WM_IME_ENDCOMPOSITION => {
            with(h, |x| {
                if x.field != Field::None {
                    if ui::ime::apply(h, m, l, &mut x.edit) {
                        x.field_changed();
                    }
                    x.dirty();
                } else if let Some(t) = ui::ime::result(h, m, l) {
                    t.chars().for_each(|c| x.char(c));
                }
            });
        }
        WM_CHAR => {
            with(h, |x| {
                if let Some(c) = x.utf16.push(w.0 as u16) {
                    x.char(c);
                }
            });
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if !with(h, |x| x.key(w)).unwrap_or(false) {
                return def();
            }
        }
        // Alt+letter handled above must not beep.
        WM_SYSCHAR if matches!(w.0 as u8, b'd' | b'p' | b'D' | b'P' | 13) => {}
        WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
            let (x, y) = xy(l);
            with(h, |s| s.press(x, y, m == WM_RBUTTONDOWN));
        }
        WM_LBUTTONUP => {
            with(h, Win::release);
        }
        WM_TIMER if w.0 == T_SEARCH => {
            // SAFETY: own timer.
            unsafe {
                let _ = KillTimer(Some(h), T_SEARCH);
            }
            with(h, Win::search_everywhere);
        }
        WM_TIMER if w.0 == T_RENAME => {
            // SAFETY: own timer.
            unsafe {
                let _ = KillTimer(Some(h), T_RENAME);
            }
            with(h, |s| {
                if let Some(i) = s.slow.take()
                    && s.tab().focus == Some(i)
                    && s.tab().selected.len() == 1
                {
                    s.rename();
                    s.dirty();
                }
            });
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = xy(l);
            with(h, |s| s.cancel_slow_rename());
            with(h, |s| match s.ui.hit(s, x, y) {
                Hot::Item(i) => {
                    s.press = None;
                    s.open_pos(i)
                }
                // In a field: the word under the pointer, as in Windows edit fields.
                Hot::Field if s.field != Field::None => {
                    if let Some(at) = s.ui.caret_at(&s.edit, x) {
                        s.edit.select_word(at);
                        s.word_click = Some(std::time::Instant::now());
                        s.selecting = false;
                        s.dirty();
                    }
                }
                _ => s.press(x, y, false),
            });
        }
        WM_MBUTTONDOWN => {
            let (x, y) = xy(l);
            with(h, |s| match s.ui.hit(s, x, y) {
                Hot::Tab(i) => s.close_tab(i),
                Hot::Item(i) if s.tab().at(i).is_some_and(|e| e.is_dir()) => {
                    if let Some(p) = s.tab().path_at(i) {
                        s.open_tab(&p);
                    }
                }
                _ => {}
            });
        }
        WM_XBUTTONDOWN => {
            with(h, |s| s.go(w.0 >> 16 & 0xFFFF == 2));
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(l);
            with(h, |s| s.moved(x, y, w.0 & 1 != 0));
        }
        WM_MOUSEWHEEL => {
            let d = (w.0 >> 16) as i16 as f32 / 120.0 * -84.0;
            let (x, y) = xy(l);
            let (x, y) = client(h, POINTL { x, y });
            with(h, |s| {
                if let Some(c) = &mut s.sheet {
                    c.scroll(d);
                } else if s.ui.over_sidebar(x, y) {
                    let n = s.tags.used().len();
                    s.ui.scroll_side(d, n);
                } else if matches!(s.ui.hit(s, x, y), Hot::Other(_)) {
                    let g = s.ui.other_geo(s);
                    if let Some(t) = s.tabs[s.cur].peer.as_mut() {
                        t.scroll = (t.scroll + d).clamp(0.0, g.max_scroll(t.len()));
                    }
                } else if !s.real() {
                    s.ui.scroll_over(d);
                } else {
                    let g = s.ui.geo(s.mode, s.preview, s.tabs.len());
                    let n = s.tab().len();
                    s.ui.scroll_by(&mut s.tabs[s.cur], d, g.max_scroll(n));
                }
                s.dirty();
            });
        }
        // Dividers show that they can be dragged.
        WM_SETCURSOR if l.0 as u16 == HTCLIENT as u16 => {
            let hot = with(h, |s| s.edge.clone().unwrap_or_else(|| s.ui.hot.clone()));
            if matches!(hot, Some(Hot::SideEdge | Hot::PaneEdge)) {
                // SAFETY: system cursor.
                unsafe {
                    SetCursor(LoadCursorW(None, IDC_SIZEWE).ok());
                }
                return LRESULT(1);
            }
            return def();
        }
        WM_CONTEXTMENU if l.0 == -1 => {
            let mut p = POINT::default();
            // SAFETY: own window.
            unsafe {
                let _ = GetCursorPos(&mut p);
            }
            with(h, |s| s.context_menu(p, false));
        }
        WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR => {
            let menu = MENU.with_borrow(|m| m.clone());
            if let Some(r) = menu.and_then(|c| c.message(m, w, l)) {
                return r;
            }
            return def();
        }
        WM_COPYDATA => {
            let json = unsafe {
                let c = &*(l.0 as *const windows::Win32::System::DataExchange::COPYDATASTRUCT);
                (c.dwData == FOUND && c.cbData < (8 << 20) && !c.lpData.is_null()).then(|| {
                    String::from_utf8_lossy(std::slice::from_raw_parts(c.lpData as *const u8, c.cbData as usize))
                        .into_owned()
                })
            };
            if let Some(j) = json {
                with(h, |s| s.found(&j));
                return LRESULT(1);
            }
            open_request(l);
            return LRESULT(1);
        }
        _ if m == ui::appearance::changed() => {
            with(h, |x| {
                x.ui.restyle(h);
                x.dirty();
            });
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED => {
            with(h, |x| {
                x.ui.restyle(h);
                x.dirty();
            });
        }
        WM_DEVICECHANGE => {
            with(h, |x| x.ui.reload_places());
        }
        WM_DPICHANGED => {
            // SAFETY: suggested rectangle supplied by the system.
            unsafe {
                let r = &*(l.0 as *const RECT);
                let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER);
            }
            with(h, |x| {
                x.ui.scale = (w.0 & 0xFFFF) as f32 / 96.0;
                x.dirty();
            });
        }
        WM_GETMINMAXINFO => {
            // SAFETY: valid MINMAXINFO for this message.
            unsafe {
                (*(l.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: 760, y: 420 };
            }
        }
        WM_CLOSE => {
            let busy = with(h, |x| x.running).unwrap_or(0);
            // A running copy keeps its own progress dialog; its owner must stay until it ends.
            if busy > 0 {
                with(h, |x| {
                    x.status = tr("A file operation is still running.").into();
                    x.dirty();
                });
                return LRESULT(0);
            }
            // SAFETY: own window.
            unsafe {
                let _ = RevokeDragDrop(h);
                let _ = DestroyWindow(h);
            }
        }
        WM_DESTROY => {
            uia::List::release(h);
            let last = WINS.with_borrow_mut(|w| {
                w.remove(&(h.0 as isize));
                w.is_empty()
            });
            // A resident process (started in the background by Vitrine) waits for the next window.
            if last && !RESIDENT.get() {
                // SAFETY: ends our loop.
                unsafe { PostQuitMessage(0) };
            }
        }
        _ => return def(),
    }
    LRESULT(0)
}

pub fn client(h: HWND, pt: POINTL) -> (i32, i32) {
    let mut p = POINT { x: pt.x, y: pt.y };
    // SAFETY: own window.
    unsafe {
        let _ = ScreenToClient(h, &mut p);
    }
    (p.x, p.y)
}

fn create(path: &Path) -> std::result::Result<HWND, Box<dyn std::error::Error>> {
    // SAFETY: window owned by this thread; state registered before it becomes visible.
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            CLASS,
            w!("Vitrine"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1160,
            740,
            None,
            None,
            Some(inst),
            None,
        )?;
        // The frame change applies WM_NCCALCSIZE.
        let frame = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        SetWindowPos(hwnd, None, 0, 0, 0, 0, frame)?;
        let mut rc = RECT::default();
        GetClientRect(hwnd, &mut rc)?;
        let (itx, image_rx) = channel();
        let (ptx, place_rx) = channel();
        let wake = |m| work::Wake(hwnd.0 as isize, m);
        let ui = Ui::new(
            hwnd,
            rc.right as u32,
            rc.bottom as u32,
            ui::dpi(hwnd) as f32 / 96.0,
            work::Images::start(itx, wake(WM_IMAGE)),
            (ptx, wake(WM_PLACES)),
        )?;
        platform_windows::log::mark("explorer: ui made");
        let dark = BOOL::from(ui.dark());
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4);
        let (list_tx, list_rx) = channel();
        let (op_tx, op_rx) = channel();
        let (col_tx, col_rx) = channel();
        let (peek_tx, peek_rx) = channel();
        let w = Win {
            hwnd,
            ui,
            tabs: vec![Tab::new(path)],
            cur: 0,
            mode: Mode::List,
            preview: false,
            edit: Edit::default(),
            field: Field::None,
            utf16: Utf16::default(),
            status: String::new(),
            generation: 0,
            loader: None,
            watch: None,
            peer_load: (None, None),
            edge: None,
            list_tx,
            list_rx,
            image_rx,
            op_tx,
            op_rx,
            place_rx,
            col_tx,
            col_rx,
            undo: vec![],
            renaming: None,
            cut: None,
            running: 0,
            modal: None,
            press: None,
            typed: (String::new(), std::time::Instant::now()),
            target: None,
            tags: tags::Tags::load(),
            closed: vec![],
            band: None,
            quick: false,
            selecting: false,
            word_click: None,
            everywhere: false,
            asked: String::new(),
            slow: None,
            sheet: None,
            peek: None,
            job: None,
            peek_tx,
            peek_rx,
            access: uia::List::new(hwnd, access::Access(hwnd)),
            told: (None, 0),
            columns: HashMap::new(),
        };
        platform_windows::log::mark("explorer: state made");
        WINS.with_borrow_mut(|m| m.insert(hwnd.0 as isize, Rc::new(RefCell::new(w))));
        let target = drop::target(hwnd);
        if RegisterDragDrop(hwnd, &target).is_ok() {
            with(hwnd, |w| w.target = Some(target));
        }
        platform_windows::log::mark("explorer: drop target");
        with(hwnd, |w| {
            w.set_field(Field::None);
            w.reload(true);
            view::paint(w);
        });
        platform_windows::log::mark("explorer: painted");
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
        with(hwnd, |w| w.ui.reload_places());
        Ok(hwnd)
    }
}

/// Hidden window of a resident process: receives open requests while no folder window exists.
const HOST: PCWSTR = w!("VitrineExplorerHost");

thread_local!(static RESIDENT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// An open request from another process (WM_COPYDATA): a new window for the path.
fn open_request(l: LPARAM) {
    // SAFETY: lparam points to a COPYDATASTRUCT for the duration of the call.
    let p = unsafe {
        let c = &*(l.0 as *const COPYDATASTRUCT);
        (c.dwData == COPYDATA_OPEN && c.cbData.is_multiple_of(2) && c.cbData < 70_000).then(|| {
            platform_windows::from_wide(std::slice::from_raw_parts(c.lpData as *const u16, c.cbData as usize / 2))
        })
    };
    if let Some(p) = p {
        platform_windows::log::mark("explorer: open request");
        view::FIRST_TOLD.set(false);
        let _ = create(Path::new(&p));
        platform_windows::log::mark("explorer: window made");
    }
}

unsafe extern "system" fn hostproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_COPYDATA => {
            open_request(l);
            LRESULT(1)
        }
        // From `--quit`: gone now, or once the last window the user still has open is closed.
        WM_CLOSE => {
            RESIDENT.set(false);
            if WINS.with_borrow(|w| w.is_empty()) {
                // SAFETY: ends our loop.
                unsafe { PostQuitMessage(0) };
            }
            LRESULT(0)
        }
        // SAFETY: forwarding.
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}

fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    let path = match args.iter().find(|a| !a.starts_with("--")) {
        // From the shell (Files is the default file manager): "C:\" arrives as C:" there.
        Some(p) if has("--from-shell") => std::path::absolute(ui::default_files::folder_argument(p))?,
        Some(p) => std::path::absolute(p)?,
        None => PathBuf::from(places::OVERVIEW),
    };
    // A folder Files cannot show (a shell place such as Control Panel) goes to Explorer, so nothing is ever lost.
    if has("--from-shell") && !path.as_os_str().is_empty() && !path.exists() && path != Path::new(places::OVERVIEW) {
        explorer(&args);
        return Ok(());
    }
    // SAFETY: OLE and all windows live on this thread.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mutex = Handle(CreateMutexW(None, false, w!("Local\\VitrineExplorer"))?);
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        if has("--quit") {
            if exists && let Ok(host) = FindWindowW(HOST, None) {
                let _ = PostMessageW(Some(host), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            return Ok(());
        }
        if exists && has("--background") {
            return Ok(());
        }
        if exists && let Ok(other) = FindWindowW(CLASS, None).or_else(|_| FindWindowW(HOST, None)) {
            let mut pid = 0;
            GetWindowThreadProcessId(other, Some(&mut pid));
            let _ = AllowSetForegroundWindow(pid);
            let p = wide(&path.to_string_lossy());
            let c =
                COPYDATASTRUCT { dwData: COPYDATA_OPEN, cbData: (p.len() * 2) as u32, lpData: p.as_ptr() as *mut _ };
            SendMessageW(other, WM_COPYDATA, None, Some(LPARAM(&raw const c as isize)));
            return Ok(());
        }
        // The graphics device takes longest to make: it starts now, alongside the rest.
        glass_engine::Gpu::prewarm();
        OleInitialize(None)?;
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: GetModuleHandleW(None)?.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            // The program's own icon (resource 1, see build.rs) in the title bar, taskbar and Alt+Tab.
            hIcon: LoadIconW(GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0)), PCWSTR(1 as _))
                .or_else(|_| LoadIconW(None, IDI_APPLICATION))?,
            ..Default::default()
        };
        RegisterClassW(&wc);
        // Resident (started by Vitrine): a hidden window takes the requests, folder windows come and go.
        let hc = WNDCLASSW { lpfnWndProc: Some(hostproc), lpszClassName: HOST, ..Default::default() };
        RegisterClassW(&hc);
        let _host = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            HOST,
            w!(""),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(GetModuleHandleW(None)?.into()),
            None,
        )?;
        if has("--background") {
            RESIDENT.set(true);
            // The device is wanted ready for the first window.
            let _ = glass_engine::Gpu::shared();
        } else {
            create(&path)?;
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        OleUninitialize();
        std::mem::drop(mutex);
    }
    Ok(())
}

/// Explorer opens what Files was asked to (when it is the default file manager and cannot).
fn explorer(args: &[String]) {
    let mut c = std::process::Command::new(
        std::env::var("WINDIR").map_or("explorer.exe".into(), |w| format!(r"{w}\explorer.exe")),
    );
    if let Some(p) = args.iter().find(|a| !a.starts_with("--")) {
        c.arg(ui::default_files::folder_argument(p));
    }
    let _ = c.spawn();
}

fn main() {
    platform_windows::log::start("vitrine-explorer", ui::appearance::data_dir());
    if let Err(e) = run() {
        // Opened as the default file manager: the folder still opens, in Explorer (before the exit below).
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.iter().any(|a| a == "--from-shell") {
            explorer(&args);
        }
        platform_windows::log::fail(&e);
    }
}
