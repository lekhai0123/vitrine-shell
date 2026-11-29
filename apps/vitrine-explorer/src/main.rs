#![windows_subsystem = "windows"]
//! Finder-inspired file explorer. One process hosts all windows; a second launch opens a new window
//! in the running process.
//! vitrine-explorer [PATH] [--safe] [--exit-with-last]
mod access;
mod drop;
mod model;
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
use ui::edit::{Edit, Utf16};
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
const COPYDATA_OPEN: usize = 0x5654_5831;

/// Work that runs a nested message loop; executed with no borrow held.
enum Modal {
    Menu { x: i32, y: i32, items: Vec<PathBuf>, dir: PathBuf, extended: bool },
    Drag(Vec<PathBuf>),
}

pub struct Win {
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
    list_tx: Sender<work::Listing>,
    list_rx: Receiver<work::Listing>,
    image_rx: Receiver<work::Image>,
    op_tx: Sender<(Result<Outcome>, bool)>,
    op_rx: Receiver<(Result<Outcome>, bool)>,
    place_rx: Receiver<Vec<work::Place>>,
    col_tx: Sender<work::Column>,
    col_rx: Receiver<work::Column>,
    undo: Vec<Vec<Op>>,
    running: usize,
    modal: Option<Modal>,
    press: Option<(i32, i32, usize, bool)>,
    typed: (String, std::time::Instant),
    target: Option<IDropTarget>,
    access: uia::List,
    /// Last state told to screen readers: focused item and number of items.
    told: (Option<u64>, usize),
    /// Ancestor listings for column view.
    columns: HashMap<PathBuf, (Vec<file_system::Entry>, Vec<u32>)>,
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
        self.generation += 1;
        let g = self.generation;
        let (p, v) = (self.tab().path.clone(), self.tab().view.clone());
        let t = self.tab_mut();
        t.generation = g;
        t.loading = true;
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
            let Some(t) = self.tabs.iter_mut().find(|t| t.generation == l.generation) else { continue };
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
        self.reveal();
        self.dirty();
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
                    self.status = if o.failed > 0 {
                        format!("{} item(s) could not be processed", o.failed)
                    } else if undoing {
                        "Undone".into()
                    } else {
                        String::new()
                    };
                    if !undoing {
                        match o.inverse() {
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
        let Some((items, cut)) = transfer::from_clipboard() else { return };
        let to = self.tab().path.clone();
        if cut {
            transfer::clear_clipboard();
        }
        self.drop_files(items, to, cut);
    }

    pub fn drop_files(&mut self, items: Vec<PathBuf>, to: PathBuf, mv: bool) {
        if transfer::into_itself(&items, &to) {
            self.status = "A folder can't be moved or copied into itself.".into();
            self.dirty();
            return;
        }
        // Moving to where the items already are is a no-op.
        if mv && items.iter().all(|i| i.parent() == Some(to.as_path())) {
            return;
        }
        self.run_ops(vec![if mv { Op::Move { items, to } } else { Op::Copy { items, to } }], false);
    }

    /// Folder a drop at this client position goes to.
    pub fn drop_dir(&self, x: i32, y: i32) -> PathBuf {
        match self.ui.hit(self, x, y) {
            Hot::Item(i) if self.tab().at(i).is_some_and(|e| e.is_dir()) => {
                self.tab().path_at(i).unwrap_or_else(|| self.tab().path.clone())
            }
            Hot::Place(i) if !self.ui.places[i].header => self.ui.places[i].path.clone(),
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
        let Some(pos) = self.tab().focus else { return };
        let Some(e) = self.tab().at(pos).cloned() else { return };
        let stem = if e.is_dir() { e.name.len() } else { e.name.rfind('.').filter(|i| *i > 0).unwrap_or(e.name.len()) };
        self.tab_mut().click(pos, false, false);
        self.start_field(Field::Rename(pos), &e.name, stem);
    }
    fn commit(&mut self) {
        let text = self.edit.text.trim_end().to_string();
        match self.field {
            Field::Rename(pos) => {
                let (Some(old), Some(p)) = (self.tab().at(pos).map(|e| e.name.clone()), self.tab().path_at(pos)) else {
                    return self.close_field();
                };
                if let Some(e) = file_system::name_error(&text) {
                    self.status = e.into();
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
                    self.status = "Enter a full path.".into();
                }
                self.close_field();
            }
            Field::Filter => {
                self.set_field(Field::None);
                self.dirty();
            }
            Field::None => {}
        }
    }
    fn field_changed(&mut self) {
        if self.field == Field::Filter {
            let f = search_engine::fold::fold(self.edit.text.trim());
            self.tab_mut().view.filter = f;
            self.tab_mut().scroll = 0.0;
            self.rearrange();
        }
        self.dirty();
    }

    fn open_tab(&mut self, p: &Path) {
        let mut t = Tab::new(p);
        t.view = self.tab().view.clone();
        t.view.filter.clear();
        self.cur += 1;
        self.tabs.insert(self.cur, t);
        self.reload(true);
    }
    fn switch(&mut self, i: usize) {
        if i < self.tabs.len() && i != self.cur {
            self.close_field();
            self.cur = i;
            self.reload(true);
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
        self.tabs.remove(i);
        let was = self.cur;
        if self.cur > i || self.cur == self.tabs.len() {
            self.cur -= 1;
        }
        if was == i || self.cur != was {
            self.reload(true);
        }
        self.dirty();
    }
    fn sort(&mut self, by: SortBy) {
        let v = &mut self.tab_mut().view;
        v.descending = if v.by == by { !v.descending } else { matches!(by, SortBy::Modified | SortBy::Size) };
        v.by = by;
        self.rearrange();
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
        let dir = self.tab().path.clone();
        let name = file_system::free_name(&dir, "New folder");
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
            VK_LEFT => self.edit.left(shift),
            VK_RIGHT => self.edit.right(shift),
            VK_HOME => self.edit.home(shift),
            VK_END => self.edit.end(shift),
            VK_BACK => self.edit.backspace(ctrl),
            VK_DELETE => self.edit.delete(),
            VK_A if ctrl => self.edit.select_all(),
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
            VK_F5 => self.reload(true),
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
                Some(o) => self.run_ops(o, true),
                None => self.status = "Nothing to undo".into(),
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
            VK_F if ctrl => self.start_field(Field::Filter, "", 0),
            VK_H if ctrl => {
                let v = &mut self.tab_mut().view;
                v.hidden = !v.hidden;
                self.rearrange();
            }
            VK_E if ctrl => shell::run(Action::Reveal, self.tab().path.to_string_lossy().into_owned()),
            VK_1 if ctrl => self.set_mode(Mode::List),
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
    fn start_address(&mut self) {
        let p = self.tab().path.to_string_lossy().into_owned();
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
        if self.field != Field::None && !matches!(hot, Hot::Field) {
            if matches!(self.field, Field::Rename(_)) { self.commit() } else { self.set_field(Field::None) }
        }
        self.status.clear();
        match hot.clone() {
            Hot::Item(i) => {
                let was = self.tab().selected.contains(&i);
                // Pressing an already selected item must not break a multi-selection before a drag.
                if !(was && !ctrl && !shift) {
                    self.tab_mut().click(i, ctrl, shift);
                }
                if !right {
                    self.press = Some((x, y, i, was && !ctrl && !shift));
                }
            }
            Hot::Blank => {
                if !ctrl && !shift {
                    self.tab_mut().clear();
                }
            }
            _ if right => {}
            Hot::Close | Hot::Minimize | Hot::Maximize => {
                let c = match hot {
                    Hot::Close => SC_CLOSE,
                    Hot::Minimize => SC_MINIMIZE,
                    // SAFETY: own window query.
                    _ if unsafe { IsZoomed(self.hwnd) }.as_bool() => SC_RESTORE,
                    _ => SC_MAXIMIZE,
                };
                // SAFETY: posted, so the borrow ends first.
                unsafe {
                    let _ = PostMessageW(Some(self.hwnd), WM_SYSCOMMAND, WPARAM(c as usize), LPARAM(0));
                }
            }
            Hot::Back => self.go(false),
            Hot::Forward => self.go(true),
            Hot::Mode(m) => self.set_mode(m),
            Hot::Preview => {
                self.preview = !self.preview;
                self.reveal();
            }
            Hot::Crumb(p) => self.navigate(&p),
            Hot::Address => self.start_address(),
            Hot::Filter => self.start_field(Field::Filter, "", 0),
            Hot::Sort(s) => self.sort(s),
            Hot::Tab(i) => self.switch(i),
            Hot::CloseTab(i) => self.close_tab(i),
            Hot::NewTab => {
                let p = self.tab().path.clone();
                self.open_tab(&p);
            }
            Hot::Place(i) if !self.ui.places[i].header => {
                let p = self.ui.places[i].path.clone();
                self.navigate(&p);
            }
            Hot::Column(p) => self.navigate(&p),
            _ => {}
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

    fn context_menu(&mut self, pt: POINT, extended: bool) {
        self.modal = Some(Modal::Menu {
            x: pt.x,
            y: pt.y,
            items: self.tab().selection(),
            dir: self.tab().path.clone(),
            extended,
        });
        // SAFETY: own window.
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_MODAL, WPARAM(0), LPARAM(0));
        }
    }

    fn moved(&mut self, x: i32, y: i32, held: bool) {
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
        if let Some((_, _, i, collapse)) = self.press.take() {
            if collapse {
                self.tab_mut().click(i, false, false);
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

fn run_modal(h: HWND) {
    let Some(Some(m)) = with(h, |w| w.modal.take()) else { return };
    match m {
        Modal::Drag(items) => {
            if !items.is_empty() {
                let _ = transfer::drag(h, &items);
            }
        }
        Modal::Menu { x, y, items, dir, extended } => {
            let Ok(menu) = transfer::Menu::new(h, &dir, &items, extended) else { return };
            let menu = Rc::new(menu);
            MENU.set(Some(menu.clone()));
            let id = menu.track(h, x, y);
            MENU.set(None);
            let Some(id) = id else { return };
            let verb = menu.verb(id).unwrap_or_default();
            if with(h, |w| w.menu_verb(&verb)) == Some(true) {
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
            with(h, view::paint);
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
        // The client area covers the caption; resize borders stay native so snapping keeps working.
        WM_NCCALCSIZE if w.0 != 0 => {
            // SAFETY: NCCALCSIZE_PARAMS for wparam TRUE.
            unsafe {
                let p = &mut *(l.0 as *mut NCCALCSIZE_PARAMS);
                let top = p.rgrc[0].top;
                let _ = DefWindowProcW(h, m, w, l);
                p.rgrc[0].top = top;
                if IsZoomed(h).as_bool() {
                    let dpi = GetDpiForWindow(h);
                    p.rgrc[0].top +=
                        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                }
            }
            return LRESULT(0);
        }
        WM_NCHITTEST => {
            let r = def();
            if r.0 != HTCLIENT as isize {
                return r;
            }
            let (x, y) = xy(l);
            let (x, y) = client(h, POINTL { x, y });
            // SAFETY: own window query.
            let zoomed = unsafe { IsZoomed(h) }.as_bool();
            if y < 5 && !zoomed {
                return LRESULT(HTTOP as isize);
            }
            let drag = with(h, |s| matches!(s.ui.hit(s, x, y), Hot::Drag));
            return LRESULT(if drag == Some(true) { HTCAPTION } else { HTCLIENT } as isize);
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
            with(h, |x| x.reload(false));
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
                if let Ok(p) = x.place_rx.try_recv() {
                    x.ui.places = p;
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
                    x.ui.resize(cw, ch);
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
        WM_LBUTTONDBLCLK => {
            let (x, y) = xy(l);
            with(h, |s| match s.ui.hit(s, x, y) {
                Hot::Item(i) => {
                    s.press = None;
                    s.open_pos(i)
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
            let d = (w.0 >> 16) as i16 as f32 / 120.0;
            with(h, |s| {
                let g = s.ui.geo(s.mode, s.preview, s.tabs.len());
                let n = s.tab().len();
                s.ui.scroll_by(&mut s.tabs[s.cur], -d * 84.0, g.max_scroll(n));
                s.dirty();
            });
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
            // SAFETY: lparam points to a COPYDATASTRUCT for the duration of the call.
            let p = unsafe {
                let c = &*(l.0 as *const COPYDATASTRUCT);
                (c.dwData == COPYDATA_OPEN && c.cbData.is_multiple_of(2) && c.cbData < 70_000).then(|| {
                    platform_windows::from_wide(std::slice::from_raw_parts(
                        c.lpData as *const u16,
                        c.cbData as usize / 2,
                    ))
                })
            };
            if let Some(p) = p {
                let _ = create(Path::new(&p));
            }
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
                (*(l.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: 640, y: 360 };
            }
        }
        WM_CLOSE => {
            let busy = with(h, |x| x.running).unwrap_or(0);
            // A running copy keeps its own progress dialog; its owner must stay until it ends.
            if busy > 0 {
                with(h, |x| {
                    x.status = "A file operation is still running.".into();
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
            if last {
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
        // One-pixel frame keeps the DWM shadow; the frame change applies WM_NCCALCSIZE.
        let m = windows::Win32::UI::Controls::MARGINS { cyTopHeight: 1, ..Default::default() };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &m);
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
            GetDpiForWindow(hwnd) as f32 / 96.0,
            work::Images::start(itx, wake(WM_IMAGE)),
            (ptx, wake(WM_PLACES)),
        )?;
        let dark = BOOL::from(ui.dark());
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4);
        let (list_tx, list_rx) = channel();
        let (op_tx, op_rx) = channel();
        let (col_tx, col_rx) = channel();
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
            list_tx,
            list_rx,
            image_rx,
            op_tx,
            op_rx,
            place_rx,
            col_tx,
            col_rx,
            undo: vec![],
            running: 0,
            modal: None,
            press: None,
            typed: (String::new(), std::time::Instant::now()),
            target: None,
            access: uia::List::new(hwnd, access::Access(hwnd)),
            told: (None, 0),
            columns: HashMap::new(),
        };
        WINS.with_borrow_mut(|m| m.insert(hwnd.0 as isize, Rc::new(RefCell::new(w))));
        let target = drop::target(hwnd);
        if RegisterDragDrop(hwnd, &target).is_ok() {
            with(hwnd, |w| w.target = Some(target));
        }
        with(hwnd, |w| {
            w.set_field(Field::None);
            w.reload(true);
            view::paint(w);
        });
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
        with(hwnd, |w| w.ui.reload_places());
        Ok(hwnd)
    }
}

fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = match args.iter().find(|a| !a.starts_with("--")) {
        Some(p) => std::path::absolute(p)?,
        None => PathBuf::from(std::env::var("USERPROFILE")?),
    };
    // SAFETY: OLE and all windows live on this thread.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mutex = Handle(CreateMutexW(None, false, w!("Local\\VitrineExplorer"))?);
        if GetLastError() == ERROR_ALREADY_EXISTS
            && let Ok(other) = FindWindowW(CLASS, None)
        {
            let mut pid = 0;
            GetWindowThreadProcessId(other, Some(&mut pid));
            let _ = AllowSetForegroundWindow(pid);
            let p = wide(&path.to_string_lossy());
            let c =
                COPYDATASTRUCT { dwData: COPYDATA_OPEN, cbData: (p.len() * 2) as u32, lpData: p.as_ptr() as *mut _ };
            SendMessageW(other, WM_COPYDATA, None, Some(LPARAM(&raw const c as isize)));
            return Ok(());
        }
        OleInitialize(None)?;
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: GetModuleHandleW(None)?.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(None, IDI_APPLICATION)?,
            ..Default::default()
        };
        RegisterClassW(&wc);
        create(&path)?;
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

fn main() {
    if let Err(e) = run() {
        eprintln!("vitrine-explorer: {e}");
        std::process::exit(1);
    }
}
