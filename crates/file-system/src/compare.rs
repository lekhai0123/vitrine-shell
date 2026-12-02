//! Compares two folder trees by name, size and time of change, and plans copies between them. It never plans a
//! deletion: a file that is replaced goes to the Recycle Bin first, so everything can be undone.
use crate::ops::Op;
use crate::{Entry, enumerate, natural_key};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// FAT keeps times to two seconds.
const CLOCK: u64 = 2 * 10_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    OnlyLeft,
    OnlyRight,
    NewerLeft,
    NewerRight,
    /// Same time but another size, or a file here and a folder there: no side is obviously right.
    Differs,
    Unreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Skip,
    ToRight,
    ToLeft,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Diff {
    /// Relative to both roots.
    pub path: PathBuf,
    pub dir: bool,
    pub state: State,
    /// Sizes where the file exists; folders that exist on one side only count as 0.
    pub left: Option<u64>,
    pub right: Option<u64>,
    /// Times of change when compared, to notice changes before copying.
    pub stamps: (Option<u64>, Option<u64>),
}

/// Size and time of change now, as `compare` saw them.
fn stamp(p: &Path) -> Option<(u64, u64)> {
    let parent = p.parent()?;
    let name = p.file_name()?.to_string_lossy().to_lowercase();
    let mut out = None;
    enumerate(parent, 4096, &AtomicBool::new(false), |v| {
        if let Some(e) = v.into_iter().find(|e| e.name.to_lowercase() == name) {
            out = Some((if e.is_dir() { 0 } else { e.size }, e.modified));
            return false;
        }
        true
    })
    .ok()?;
    out
}

impl Diff {
    /// Whether either side changed since the comparison.
    pub fn stale(&self, left: &Path, right: &Path) -> bool {
        let now = |root: &Path, size: Option<u64>, t: Option<u64>| {
            let s = stamp(&root.join(&self.path));
            match (size, t) {
                (None, _) => s.is_some(),
                (Some(_), _) if self.dir => s.is_none(),
                (Some(z), Some(t)) => s != Some((z, t)),
                (Some(_), None) => s.is_none(),
            }
        };
        now(left, self.left, self.stamps.0) || now(right, self.right, self.stamps.1)
    }
}

impl Diff {
    /// Actions that make sense for this difference.
    pub fn choices(&self) -> &'static [Action] {
        use Action::*;
        match self.state {
            State::OnlyLeft => &[Skip, ToRight],
            State::OnlyRight => &[Skip, ToLeft],
            State::NewerLeft | State::NewerRight => &[Skip, ToRight, ToLeft],
            // Replacing a folder by a file or the reverse is left to the user.
            State::Differs if self.dir => &[Skip],
            State::Differs => &[Skip, ToRight, ToLeft],
            State::Unreadable => &[Skip],
        }
    }
    /// What bringing one side up to date, or both, means here.
    pub fn suggest(&self, right: bool, left: bool) -> Action {
        match self.state {
            State::OnlyLeft | State::NewerLeft if right => Action::ToRight,
            State::OnlyRight | State::NewerRight if left => Action::ToLeft,
            _ => Action::Skip,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub diffs: Vec<Diff>,
    pub same: usize,
    /// The walk was cut short at `LIMIT` differences.
    pub partial: bool,
}

pub const LIMIT: usize = 20_000;

fn list(dir: &Path, stop: &AtomicBool) -> Option<HashMap<String, Entry>> {
    let mut m = HashMap::new();
    enumerate(dir, 1024, stop, |v| {
        // Links could lead out of the tree or in circles.
        m.extend(v.into_iter().filter(|e| !e.is_link()).map(|e| (e.name.to_lowercase(), e)));
        true
    })
    .ok()?;
    Some(m)
}

pub fn compare(left: &Path, right: &Path, stop: &AtomicBool) -> Report {
    let mut r = Report::default();
    let mut todo = vec![PathBuf::new()];
    while let Some(rel) = todo.pop() {
        if stop.load(Relaxed) {
            break;
        }
        if r.diffs.len() >= LIMIT {
            r.partial = true;
            break;
        }
        let (Some(a), Some(mut b)) = (list(&left.join(&rel), stop), list(&right.join(&rel), stop)) else {
            r.diffs.push(Diff {
                path: rel,
                dir: true,
                state: State::Unreadable,
                left: None,
                right: None,
                stamps: (None, None),
            });
            continue;
        };
        let size = |e: &Entry| if e.is_dir() { 0 } else { e.size };
        for (k, x) in a {
            let path = rel.join(&x.name);
            let Some(y) = b.remove(&k) else {
                let d = Diff {
                    path,
                    dir: x.is_dir(),
                    state: State::OnlyLeft,
                    left: Some(size(&x)),
                    right: None,
                    stamps: (Some(x.modified), None),
                };
                r.diffs.push(d);
                continue;
            };
            match (x.is_dir(), y.is_dir()) {
                (true, true) => todo.push(path),
                (false, false) => {
                    let state = match (x.size == y.size, x.modified.abs_diff(y.modified) <= CLOCK) {
                        (true, true) => {
                            r.same += 1;
                            continue;
                        }
                        (false, true) => State::Differs,
                        _ if x.modified > y.modified => State::NewerLeft,
                        _ => State::NewerRight,
                    };
                    r.diffs.push(Diff {
                        path,
                        dir: false,
                        state,
                        left: Some(x.size),
                        right: Some(y.size),
                        stamps: (Some(x.modified), Some(y.modified)),
                    });
                }
                _ => r.diffs.push(Diff {
                    path,
                    dir: true,
                    state: State::Differs,
                    left: Some(size(&x)),
                    right: Some(size(&y)),
                    stamps: (Some(x.modified), Some(y.modified)),
                }),
            }
        }
        for y in b.into_values() {
            let d = Diff {
                path: rel.join(&y.name),
                dir: y.is_dir(),
                state: State::OnlyRight,
                left: None,
                right: Some(size(&y)),
                stamps: (None, Some(y.modified)),
            };
            r.diffs.push(d);
        }
    }
    r.diffs.sort_by_cached_key(|d| natural_key(&d.path.to_string_lossy().to_lowercase()));
    r
}

/// Operations for the chosen actions: replaced files to the Recycle Bin, then the copies, folder by folder.
pub fn plan(left: &Path, right: &Path, chosen: &[(Diff, Action)]) -> Vec<Op> {
    let mut old = vec![];
    let mut copies: Vec<(PathBuf, Vec<PathBuf>)> = vec![];
    for (d, a) in chosen {
        let (from, to) = match a {
            Action::Skip => continue,
            Action::ToRight => (left, right),
            Action::ToLeft => (right, left),
        };
        let target = to.join(&d.path);
        if d.left.is_some() && d.right.is_some() {
            old.push(target.clone());
        }
        let Some(dir) = target.parent() else { continue };
        match copies.iter_mut().find(|c| c.0 == dir) {
            Some(c) => c.1.push(from.join(&d.path)),
            None => copies.push((dir.into(), vec![from.join(&d.path)])),
        }
    }
    let mut out = vec![];
    if !old.is_empty() {
        out.push(Op::Delete { items: old, recycle: true });
    }
    out.extend(copies.into_iter().map(|(to, items)| Op::Copy { items, to }));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    struct Dirs(PathBuf);
    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn dirs(name: &str) -> (Dirs, PathBuf, PathBuf) {
        let d = std::env::temp_dir().join(format!("vitrine-cmp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (a, b) = (d.join("a"), d.join("b"));
        for p in [a.join("sub"), b.join("sub"), a.join("only"), b.join("mixed")] {
            std::fs::create_dir_all(p).expect("dir");
        }
        (Dirs(d), a, b)
    }
    fn write(p: PathBuf, text: &str, age: u64) {
        std::fs::write(&p, text).expect("write");
        let f = std::fs::File::options().write(true).open(p).expect("open");
        f.set_modified(SystemTime::now() - Duration::from_secs(age)).expect("time");
    }
    fn fixture(name: &str) -> (Dirs, PathBuf, PathBuf) {
        let (d, a, b) = dirs(name);
        for (f, x, y) in [
            ("same.txt", Some(("1", 100)), Some(("1", 101))),
            ("sub/newer-left.txt", Some(("new", 10)), Some(("old", 500))),
            ("sub/newer-right.txt", Some(("old", 500)), Some(("newer", 10))),
            ("size.txt", Some(("12", 100)), Some(("123", 100))),
            ("left.txt", Some(("x", 5)), None),
            ("sub/phải.txt", None, Some(("y", 5))),
            ("only/deep.txt", Some(("z", 5)), None),
            ("mixed", Some(("file", 5)), None),
        ] {
            if let Some((t, age)) = x {
                write(a.join(f), t, age);
            }
            if let Some((t, age)) = y {
                write(b.join(f), t, age);
            }
        }
        (d, a, b)
    }

    #[test]
    fn finds_every_kind() {
        let (_d, a, b) = fixture("kinds");
        let r = compare(&a, &b, &AtomicBool::new(false));
        let got: Vec<(String, State)> =
            r.diffs.iter().map(|d| (d.path.to_string_lossy().replace('\\', "/"), d.state)).collect();
        use State::*;
        assert_eq!(r.same, 1);
        assert!(!r.partial);
        let want = [
            ("left.txt", OnlyLeft),
            ("mixed", Differs),
            ("only", OnlyLeft),
            ("size.txt", Differs),
            ("sub/newer-left.txt", NewerLeft),
            ("sub/newer-right.txt", NewerRight),
            ("sub/phải.txt", OnlyRight),
        ];
        assert_eq!(got, want.map(|(p, s)| (p.to_string(), s)));
        assert_eq!(r.diffs[1].choices(), [Action::Skip]);
        let c = compare(&a, &a, &AtomicBool::new(false));
        assert!(c.diffs.is_empty() && c.same == 7, "{c:?}");
    }

    #[test]
    fn notices_changes_after_comparing() {
        let (_d, a, b) = fixture("stale");
        let r = compare(&a, &b, &AtomicBool::new(false));
        assert!(r.diffs.iter().all(|d| !d.stale(&a, &b)));
        let d = r.diffs.iter().find(|d| d.path.ends_with("newer-left.txt")).expect("diff");
        write(b.join("sub/newer-left.txt"), "edited meanwhile", 1);
        assert!(d.stale(&a, &b));
        let only = r.diffs.iter().find(|d| d.path.ends_with("left.txt") && d.state == State::OnlyLeft).expect("only");
        std::fs::remove_file(a.join("left.txt")).expect("rm");
        assert!(only.stale(&a, &b));
    }

    #[test]
    fn missing_folder_is_reported() {
        let (_d, a, b) = dirs("missing");
        let r = compare(&a, &b.join("nowhere"), &AtomicBool::new(false));
        assert_eq!(r.diffs.len(), 1);
        assert_eq!(r.diffs[0].state, State::Unreadable);
    }

    #[test]
    fn plans_only_copies_and_recycling() {
        let (_d, a, b) = fixture("plan");
        let r = compare(&a, &b, &AtomicBool::new(false));
        let chosen: Vec<(Diff, Action)> = r.diffs.iter().map(|d| (d.clone(), d.suggest(true, false))).collect();
        let ops = plan(&a, &b, &chosen);
        assert_eq!(ops.len(), 3, "{ops:?}");
        assert_eq!(ops[0], Op::Delete { items: vec![b.join("sub/newer-left.txt")], recycle: true });
        assert!(ops.iter().skip(1).all(|o| matches!(o, Op::Copy { to, .. } if to.starts_with(&b))));
        assert!(plan(&a, &b, &[]).is_empty());
    }

    #[test]
    fn update_both_then_undo() {
        use crate::ops::perform;
        use windows::Win32::System::Com::*;
        let (_d, a, b) = fixture("sync");
        let read = |p: PathBuf| std::fs::read_to_string(p).ok();
        let before = compare(&a, &b, &AtomicBool::new(false));
        let chosen: Vec<(Diff, Action)> = before.diffs.iter().map(|d| (d.clone(), d.suggest(true, true))).collect();
        // SAFETY: balanced on this test thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let o = perform(&plan(&a, &b, &chosen), None, true).expect("perform");
        assert_eq!((o.failed, o.aborted), (0, false));
        let after = compare(&a, &b, &AtomicBool::new(false));
        assert!(after.diffs.iter().all(|d| d.state == State::Differs), "{:?}", after.diffs);
        assert_eq!(read(b.join("sub/newer-left.txt")).as_deref(), Some("new"));
        assert_eq!(read(a.join("sub/newer-right.txt")).as_deref(), Some("newer"));
        assert_eq!(read(b.join("only/deep.txt")).as_deref(), Some("z"));
        let u = perform(&o.inverse().expect("undoable"), None, true).expect("undo");
        assert_eq!((u.failed, u.aborted), (0, false));
        assert_eq!(read(b.join("sub/newer-left.txt")).as_deref(), Some("old"));
        assert_eq!(read(a.join("sub/newer-right.txt")).as_deref(), Some("old"));
        // Folders get a new time of change from the round trip; everything else is as before.
        let shape = |r: Report| r.diffs.into_iter().map(|d| (d.path, d.state, d.left, d.right)).collect::<Vec<_>>();
        assert_eq!(shape(compare(&a, &b, &AtomicBool::new(false))), shape(before));
        // SAFETY: matches CoInitializeEx.
        unsafe { CoUninitialize() };
    }
}
