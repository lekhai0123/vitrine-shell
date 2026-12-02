//! Tab state without any drawing: navigation history, selection, layout arithmetic.
use file_system::{Entry, View};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    List,
    Grid,
    Columns,
}

#[derive(Default)]
pub struct Tab {
    pub path: PathBuf,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    pub entries: Vec<Entry>,
    /// Display order: indices into `entries`.
    pub order: Vec<u32>,
    /// Where each entry is, when they come from many folders (search results).
    pub origins: Vec<PathBuf>,
    /// Positions in `order`.
    pub selected: HashSet<usize>,
    pub focus: Option<usize>,
    anchor: usize,
    pub scroll: f32,
    pub view: View,
    pub loading: bool,
    pub error: Option<String>,
    pub generation: u64,
    /// Select this name once it shows up (rename, new folder, going up).
    pub pending: Option<String>,
    /// The other pane in split view, and whether this (active) one is on the right.
    pub peer: Option<Box<Tab>>,
    pub right: bool,
}

impl Tab {
    pub fn new(p: &Path) -> Self {
        Self { path: p.into(), ..Default::default() }
    }
    pub fn title(&self) -> String {
        if crate::places::is_overview(&self.path) {
            return ui::lang::t("Overview").into();
        }
        if crate::places::is_search(&self.path) {
            let q = self.path.to_string_lossy().trim_start_matches(crate::places::SEARCH).to_string();
            return ui::lang::fill("Results for “{}”", &[&q]);
        }
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }
    /// Returns false when already there.
    pub fn navigate(&mut self, to: &Path) -> bool {
        if self.path == to {
            return false;
        }
        // Going to an ancestor selects the child we came from.
        self.pending =
            self.path.strip_prefix(to).ok().and_then(|r| r.iter().next()).map(|n| n.to_string_lossy().into_owned());
        self.back.push(std::mem::replace(&mut self.path, to.into()));
        self.forward.clear();
        self.reset();
        true
    }
    fn reset(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.origins.clear();
        self.selected.clear();
        self.focus = None;
        self.anchor = 0;
        self.scroll = 0.0;
        self.view.filter.clear();
        self.error = None;
    }
    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }
    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }
    pub fn go_back(&mut self) -> bool {
        let Some(p) = self.back.pop() else { return false };
        self.pending =
            self.path.strip_prefix(&p).ok().and_then(|r| r.iter().next()).map(|n| n.to_string_lossy().into_owned());
        self.forward.push(std::mem::replace(&mut self.path, p));
        self.reset();
        true
    }
    pub fn go_forward(&mut self) -> bool {
        let Some(p) = self.forward.pop() else { return false };
        self.back.push(std::mem::replace(&mut self.path, p));
        self.reset();
        true
    }
    pub fn up(&self) -> Option<PathBuf> {
        if crate::places::is_overview(&self.path) || crate::places::is_search(&self.path) {
            return None;
        }
        // Above a drive is the overview of all drives.
        let up = self.path.parent().filter(|p| !p.as_os_str().is_empty());
        Some(up.map_or_else(|| crate::places::OVERVIEW.into(), Into::into))
    }
    pub fn len(&self) -> usize {
        self.order.len()
    }
    pub fn at(&self, pos: usize) -> Option<&Entry> {
        self.entries.get(*self.order.get(pos)? as usize)
    }
    pub fn path_at(&self, pos: usize) -> Option<PathBuf> {
        if !self.origins.is_empty() {
            return self.origins.get(*self.order.get(pos)? as usize).cloned();
        }
        Some(self.path.join(&self.at(pos)?.name))
    }
    /// Selected paths in display order.
    pub fn selection(&self) -> Vec<PathBuf> {
        let mut s: Vec<usize> = self.selected.iter().copied().collect();
        s.sort_unstable();
        s.into_iter().filter_map(|i| self.path_at(i)).collect()
    }
    pub fn selected_bytes(&self) -> u64 {
        self.selected.iter().filter_map(|i| self.at(*i)).map(|e| e.size).sum()
    }

    /// Replaces the listing; selection and focus survive by name.
    pub fn set(&mut self, entries: Vec<Entry>, order: Vec<u32>) {
        let names: HashSet<String> = self.selected.iter().filter_map(|i| self.at(*i)).map(|e| e.name.clone()).collect();
        let focus = self.focus.and_then(|i| self.at(i)).map(|e| e.name.clone());
        self.entries = entries;
        self.order = order;
        let pos = |n: &str| self.order.iter().position(|i| self.entries[*i as usize].name == n);
        self.focus = focus.as_deref().and_then(pos);
        let wanted = self.pending.as_deref().and_then(pos);
        self.selected = if names.is_empty() {
            HashSet::new()
        } else {
            (0..self.order.len()).filter(|i| names.contains(&self.entries[self.order[*i] as usize].name)).collect()
        };
        if let Some(p) = wanted {
            self.pending = None;
            self.click(p, false, false);
        }
        self.anchor = self.anchor.min(self.order.len().saturating_sub(1));
    }

    pub fn click(&mut self, pos: usize, ctrl: bool, shift: bool) {
        if shift {
            if !ctrl {
                self.selected.clear();
            }
            self.selected.extend(self.anchor.min(pos)..=self.anchor.max(pos));
        } else if ctrl {
            if !self.selected.remove(&pos) {
                self.selected.insert(pos);
            }
            self.anchor = pos;
        } else {
            self.selected = HashSet::from([pos]);
            self.anchor = pos;
        }
        self.focus = Some(pos);
    }
    pub fn select_all(&mut self) {
        self.selected = (0..self.len()).collect();
    }
    pub fn clear(&mut self) {
        self.selected.clear();
    }
    /// Arrow-key movement by `d` positions.
    pub fn step(&mut self, d: isize, shift: bool) {
        if self.len() == 0 {
            return;
        }
        let to = match self.focus {
            Some(f) => (f as isize + d).clamp(0, self.len() as isize - 1) as usize,
            // Home/End arrive as steps of the full length.
            None if d >= self.len() as isize || (d < 0 && -d < self.len() as isize) => self.len() - 1,
            None => 0,
        };
        self.click(to, false, shift);
    }
    /// Type-ahead: next entry whose folded name starts with `prefix`, after the focus.
    pub fn find(&self, prefix: &str) -> Option<usize> {
        let p = search_engine::fold::fold(prefix);
        let n = self.len();
        // A longer prefix may keep matching the focused entry itself.
        let start = self.focus.map_or(0, |f| f + usize::from(p.chars().count() == 1));
        (0..n)
            .map(|k| (start + k) % n)
            .find(|i| self.at(*i).is_some_and(|e| search_engine::fold::fold(&e.name).starts_with(&p)))
    }
}

/// Virtualised geometry of one listing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geo {
    pub w: f32,
    pub h: f32,
    pub cell_w: f32,
    pub cell_h: f32,
    pub cols: usize,
}

impl Geo {
    pub fn new(mode: Mode, w: f32, h: f32) -> Self {
        match mode {
            Mode::List | Mode::Columns => Self { w, h, cell_w: w, cell_h: 30.0, cols: 1 },
            Mode::Grid => {
                let cols = ((w / 120.0) as usize).max(1);
                Self { w, h, cell_w: w / cols as f32, cell_h: 132.0, cols }
            }
        }
    }
    pub fn rows(&self, n: usize) -> usize {
        n.div_ceil(self.cols)
    }
    pub fn max_scroll(&self, n: usize) -> f32 {
        // Empty room under the last row: there the folder itself can be right-clicked.
        (self.rows(n) as f32 * self.cell_h + 72.0 - self.h).max(0.0)
    }
    /// Positions intersecting the viewport.
    pub fn visible(&self, n: usize, scroll: f32) -> std::ops::Range<usize> {
        let first = (scroll / self.cell_h).floor().max(0.0) as usize * self.cols;
        let last = ((scroll + self.h) / self.cell_h).ceil().max(0.0) as usize * self.cols;
        first.min(n)..last.min(n)
    }
    pub fn cell(&self, pos: usize, scroll: f32) -> (f32, f32) {
        ((pos % self.cols) as f32 * self.cell_w, (pos / self.cols) as f32 * self.cell_h - scroll)
    }
    pub fn hit(&self, n: usize, scroll: f32, x: f32, y: f32) -> Option<usize> {
        if x < 0.0 || y < 0.0 || x >= self.w || y >= self.h {
            return None;
        }
        let c = ((x / self.cell_w) as usize).min(self.cols - 1);
        let i = ((y + scroll) / self.cell_h) as usize * self.cols + c;
        (i < n).then_some(i)
    }
    /// Positions whose cells touch the rectangle between two content points.
    pub fn within(&self, n: usize, a: (f32, f32), b: (f32, f32)) -> Vec<usize> {
        let (x0, x1) = (a.0.min(b.0), a.0.max(b.0));
        let (y0, y1) = (a.1.min(b.1).max(0.0), a.1.max(b.1));
        if x1 < 0.0 || x0 > self.w || y1 < 0.0 {
            return vec![];
        }
        let c0 = ((x0.max(0.0) / self.cell_w) as usize).min(self.cols - 1);
        let c1 = ((x1 / self.cell_w) as usize).min(self.cols - 1);
        let (r0, r1) = ((y0 / self.cell_h) as usize, (y1 / self.cell_h) as usize);
        let last = r1.min(self.rows(n).saturating_sub(1));
        (r0..=last).flat_map(|r| (c0..=c1).map(move |c| r * self.cols + c)).filter(|i| *i < n).collect()
    }
    /// Scroll that makes `pos` fully visible.
    pub fn reveal(&self, pos: usize, scroll: f32) -> f32 {
        let y = (pos / self.cols) as f32 * self.cell_h;
        scroll.min(y).max(y + self.cell_h - self.h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(names: &[&str]) -> Tab {
        let mut t = Tab::new(Path::new("C:\\x"));
        put(&mut t, names);
        t
    }
    fn put(t: &mut Tab, names: &[&str]) {
        let e: Vec<Entry> =
            names.iter().map(|n| Entry { name: n.to_string(), size: 1, modified: 0, attrs: 0 }).collect();
        let o = (0..e.len() as u32).collect();
        t.set(e, o);
    }
    fn sel(t: &Tab) -> Vec<String> {
        t.selection().iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn history() {
        let mut t = tab(&["a"]);
        assert!(t.navigate(Path::new("C:\\x\\a")));
        assert!(!t.navigate(Path::new("C:\\x\\a")));
        assert!(t.can_back() && !t.can_forward());
        assert!(t.go_back());
        assert_eq!((t.path.as_path(), t.pending.as_deref()), (Path::new("C:\\x"), Some("a")));
        assert!(t.go_forward() && !t.go_forward());
        t.navigate(Path::new("D:\\"));
        assert!(!t.can_forward());
        assert_eq!(t.up(), Some(crate::places::OVERVIEW.into()));
        assert_eq!(t.title(), "D:\\");
    }
    #[test]
    fn selection_rules() {
        let mut t = tab(&["a", "b", "c", "d", "e"]);
        t.click(1, false, false);
        t.click(3, false, true);
        assert_eq!(sel(&t), ["b", "c", "d"]);
        t.click(2, true, false);
        assert_eq!(sel(&t), ["b", "d"]);
        t.click(0, false, true);
        assert_eq!(sel(&t), ["a", "b", "c"]);
        t.step(100, false);
        assert_eq!(sel(&t), ["e"]);
        t.step(-2, true);
        assert_eq!(sel(&t), ["c", "d", "e"]);
        t.select_all();
        assert_eq!(t.selected_bytes(), 5);
    }
    #[test]
    fn refresh_keeps_selection_by_name() {
        let mut t = tab(&["a", "b", "c"]);
        t.click(2, false, false);
        t.click(0, true, false);
        put(&mut t, &["0", "a", "c", "d"]);
        assert_eq!(sel(&t), ["a", "c"]);
        assert_eq!(t.focus, Some(1));
        t.clear();
        t.focus = None;
        t.step(-4, false);
        assert_eq!(sel(&t), ["0"]);
        t.focus = None;
        t.step(4, false);
        assert_eq!(sel(&t), ["d"]);
        put(&mut t, &[]);
        assert!(sel(&t).is_empty() && t.focus.is_none());
        t.step(1, false);
        t.pending = Some("new".into());
        put(&mut t, &["a", "new"]);
        assert_eq!(sel(&t), ["new"]);
    }
    #[test]
    fn type_ahead() {
        let mut t = tab(&["Anh", "Ánh", "Bo", "đồ án"]);
        assert_eq!(t.find("a"), Some(0));
        t.click(0, false, false);
        assert_eq!(t.find("a"), Some(1));
        assert_eq!(t.find("an"), Some(0));
        assert_eq!(t.find("do"), Some(3));
        assert_eq!(t.find("zz"), None);
        assert_eq!(tab(&[]).find("a"), None);
    }
    #[test]
    fn geometry_is_virtualised() {
        let g = Geo::new(Mode::List, 800.0, 600.0);
        assert_eq!(g.visible(100_000, 0.0), 0..20);
        assert_eq!(g.visible(100_000, 30.0 * 500.0 + 10.0), 500..521);
        assert!(g.visible(100_000, g.max_scroll(100_000)).end == 100_000);
        assert_eq!(g.visible(0, 0.0), 0..0);
        let g = Geo::new(Mode::Grid, 500.0, 400.0);
        assert_eq!(g.cols, 4);
        for pos in [0, 3, 4, 9] {
            let (x, y) = g.cell(pos, 50.0);
            let hit = g.hit(10, 50.0, x + 5.0, y + 60.0);
            if y + 60.0 >= 0.0 {
                assert_eq!(hit, Some(pos));
            }
        }
        assert_eq!(g.hit(10, 0.0, 450.0, 2.0 * 132.0 + 5.0), None);
        let s = g.reveal(9, 0.0);
        assert_eq!(s, 0.0_f32.max(3.0 * 132.0 - 400.0));
    }

    #[test]
    fn rubber_band() {
        let g = Geo::new(Mode::Grid, 360.0, 400.0);
        assert_eq!(g.cols, 3);
        assert_eq!(g.within(7, (10.0, 10.0), (130.0, 140.0)), [0, 1, 3, 4]);
        assert_eq!(g.within(7, (130.0, 140.0), (10.0, 10.0)), [0, 1, 3, 4]);
        assert_eq!(g.within(7, (-50.0, 270.0), (2000.0, 900.0)), [6]);
        assert!(g.within(7, (-50.0, 0.0), (-10.0, 400.0)).is_empty());
        assert!(g.within(0, (0.0, 0.0), (100.0, 100.0)).is_empty());
        let l = Geo::new(Mode::List, 500.0, 300.0);
        assert_eq!(l.within(100, (400.0, 35.0), (420.0, 95.0)), [1, 2, 3]);
    }
}
