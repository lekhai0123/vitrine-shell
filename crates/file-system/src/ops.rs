//! Shell file operations (IFileOperation: native progress, conflict and elevation dialogs) with an
//! undo journal built from what the shell reports it actually did.
use crate::fail;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;
use windows::core::{HRESULT, HSTRING, PCWSTR, PWSTR, Ref, Result, implement};

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Copy {
        items: Vec<PathBuf>,
        to: PathBuf,
    },
    Move {
        items: Vec<PathBuf>,
        to: PathBuf,
    },
    Rename {
        item: PathBuf,
        name: String,
    },
    /// To the Recycle Bin when `recycle`, otherwise permanently.
    Delete {
        items: Vec<PathBuf>,
        recycle: bool,
    },
    NewFolder {
        dir: PathBuf,
        name: String,
    },
    /// Recycle-bin file back to its original location.
    Restore {
        from: PathBuf,
        to: PathBuf,
    },
}

/// What really happened to one item.
#[derive(Debug, Clone, PartialEq)]
pub enum Done {
    Created(PathBuf),
    Moved { from: PathBuf, to: PathBuf },
    Recycled { original: PathBuf, bin: PathBuf },
    Gone,
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub done: Vec<Done>,
    pub aborted: bool,
    /// Items that failed although the operation as a whole continued.
    pub failed: usize,
    /// Copies and moves that replaced a file which was there before: its old content is gone for good.
    pub replaced: usize,
    pub(crate) taken: std::collections::HashSet<PathBuf>,
}

/// What an undo needs to find again, so it never acts on a file that came later under the same name.
#[derive(Debug, Clone, PartialEq)]
pub struct Undo {
    pub ops: Vec<Op>,
    pub expect: Vec<(PathBuf, Option<(u32, u64)>)>,
}

impl Undo {
    /// Paths that no longer hold what the operation left there.
    pub fn changed(&self) -> Vec<PathBuf> {
        self.expect.iter().filter(|(p, id)| crate::identity(p) != *id).map(|x| x.0.clone()).collect()
    }
}

impl Outcome {
    /// The inverse plus the identities it relies on.
    pub fn undo(&self) -> Option<Undo> {
        let ops = self.inverse()?;
        let expect = self
            .done
            .iter()
            .filter_map(|d| match d {
                Done::Created(p) | Done::Moved { to: p, .. } => Some(p.clone()),
                _ => None,
            })
            .map(|p| {
                let id = crate::identity(&p);
                (p, id)
            })
            .collect();
        Some(Undo { ops, expect })
    }

    /// Operations that revert this outcome, or `None` when something cannot be reverted.
    pub fn inverse(&self) -> Option<Vec<Op>> {
        if self.replaced > 0 {
            return None;
        }
        let mut out = vec![];
        let mut created = vec![];
        // Strictly backwards: what a later step created may stand where an earlier one took something away.
        let flush = |created: &mut Vec<PathBuf>, out: &mut Vec<Op>| {
            if !created.is_empty() {
                // Undoing a copy goes to the Recycle Bin, never permanent.
                out.push(Op::Delete { items: std::mem::take(created), recycle: true });
            }
        };
        for d in self.done.iter().rev() {
            if !matches!(d, Done::Created(_)) {
                flush(&mut created, &mut out);
            }
            match d {
                Done::Created(p) => created.push(p.clone()),
                Done::Moved { from, to } if from.parent() == to.parent() => {
                    out.push(Op::Rename { item: to.clone(), name: from.file_name()?.to_string_lossy().into_owned() })
                }
                Done::Moved { from, to } if from.file_name() == to.file_name() => {
                    out.push(Op::Move { items: vec![to.clone()], to: from.parent()?.into() })
                }
                Done::Moved { from, to } => out.push(Op::Restore { from: to.clone(), to: from.clone() }),
                Done::Recycled { original, bin } => out.push(Op::Restore { from: bin.clone(), to: original.clone() }),
                Done::Gone => return None,
            }
        }
        flush(&mut created, &mut out);
        (!out.is_empty()).then_some(out)
    }
}

fn path_of(i: Ref<IShellItem>) -> Option<PathBuf> {
    let i = i.ok().ok()?;
    // SAFETY: shell string freed once.
    unsafe {
        let p: PWSTR = i.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast()));
        s.map(Into::into)
    }
}

/// `p` with long names instead of 8.3 short ones ("C:\\Users\\RUNNER~1" is "C:\\Users\\runneradmin"), as the shell reports
/// paths; unchanged if it does not exist.
pub(crate) fn long_path(p: &Path) -> PathBuf {
    let h = HSTRING::from(p.as_os_str());
    let mut buf = vec![0u16; 2048];
    // SAFETY: NUL-terminated input, output buffer of the given length.
    let n = unsafe { windows::Win32::Storage::FileSystem::GetLongPathNameW(&h, Some(&mut buf)) } as usize;
    if n > 0 && n < buf.len() { PathBuf::from(String::from_utf16_lossy(&buf[..n])) } else { p.to_path_buf() }
}

/// The same file however its path is written: long names, case ignored.
fn same_file(p: &Path) -> PathBuf {
    PathBuf::from(long_path(p).to_string_lossy().to_lowercase())
}

fn join(dir: Ref<IShellItem>, name: &PCWSTR) -> Option<PathBuf> {
    // SAFETY: shell-provided NUL-terminated name.
    let n = if name.is_null() { String::new() } else { unsafe { name.to_string().ok()? } };
    (!n.is_empty()).then_some(path_of(dir)?.join(n))
}

#[implement(IFileOperationProgressSink)]
struct Sink(Arc<Mutex<Outcome>>);

impl Sink_Impl {
    /// A successful copy or move onto a path that was taken before the operation replaced a file.
    fn replaced_if(&self, hr: HRESULT, p: Option<&PathBuf>) {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if hr.is_ok() && p.is_some_and(|p| g.taken.contains(&same_file(p))) {
            g.replaced += 1;
        }
    }
    fn note(&self, hr: HRESULT, d: Option<Done>) -> Result<()> {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match (hr.is_ok(), d) {
            (true, Some(d)) => g.done.push(d),
            (true, None) => g.done.push(Done::Gone),
            (false, _) => g.failed += 1,
        }
        Ok(())
    }
}

#[allow(non_snake_case, clippy::too_many_arguments)]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        item: Ref<IShellItem>,
        _: &PCWSTR,
        hr: HRESULT,
        new: Ref<IShellItem>,
    ) -> Result<()> {
        let d = path_of(item).zip(path_of(new)).map(|(from, to)| Done::Moved { from, to });
        self.note(hr, d)
    }
    fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        item: Ref<IShellItem>,
        dir: Ref<IShellItem>,
        name: &PCWSTR,
        hr: HRESULT,
        new: Ref<IShellItem>,
    ) -> Result<()> {
        let to = path_of(new).or_else(|| join(dir, name));
        self.replaced_if(hr, to.as_ref());
        self.note(hr, path_of(item).zip(to).map(|(from, to)| Done::Moved { from, to }))
    }
    fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        dir: Ref<IShellItem>,
        name: &PCWSTR,
        hr: HRESULT,
        new: Ref<IShellItem>,
    ) -> Result<()> {
        let p = path_of(new).or_else(|| join(dir, name));
        self.replaced_if(hr, p.as_ref());
        self.note(hr, p.map(Done::Created))
    }
    fn PreDeleteItem(&self, _: u32, _: Ref<IShellItem>) -> Result<()> {
        Ok(())
    }
    fn PostDeleteItem(&self, _: u32, item: Ref<IShellItem>, hr: HRESULT, new: Ref<IShellItem>) -> Result<()> {
        let d = path_of(item).zip(path_of(new)).map(|(original, bin)| Done::Recycled { original, bin });
        self.note(hr, d)
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        dir: Ref<IShellItem>,
        name: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        hr: HRESULT,
        new: Ref<IShellItem>,
    ) -> Result<()> {
        self.note(hr, path_of(new).or_else(|| join(dir, name)).map(Done::Created))
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}

pub fn item(p: &Path) -> Result<IShellItem> {
    // The shell parser rejects forward slashes.
    let s = p.to_string_lossy().replace('/', "\\");
    // SAFETY: NUL-terminated string.
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(s), None) }
}

/// Performs `ops` as one shell operation. STA thread required. `quiet` suppresses all dialogs and is
/// meant for tests and undo of already confirmed work.
pub fn perform(ops: &[Op], owner: Option<HWND>, quiet: bool) -> Result<Outcome> {
    let state = Arc::new(Mutex::new(Outcome::default()));
    // SAFETY: COM calls on the creating apartment.
    let aborted = unsafe {
        let f: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        let recycle = ops.iter().any(|o| matches!(o, Op::Delete { recycle: true, .. }));
        // Recycled earlier in the same set, so a copy there replaces nothing (the comparison's updates).
        let cleared: std::collections::HashSet<&PathBuf> = ops
            .iter()
            .flat_map(|o| match o {
                Op::Delete { items, recycle: true } => items.iter().collect(),
                _ => vec![],
            })
            .collect();
        // Targets that exist already: a "replace" in the shell's dialog cannot be told apart from a new file later.
        let taken: std::collections::HashSet<PathBuf> = ops
            .iter()
            .flat_map(|o| match o {
                Op::Copy { items, to } | Op::Move { items, to } => items
                    .iter()
                    .filter(|p| p.parent() != Some(to.as_path()))
                    .filter_map(|p| Some(to.join(p.file_name()?)))
                    .filter(|t| t.exists() && !cleared.contains(t))
                    .map(|t| same_file(&t))
                    .collect(),
                _ => vec![],
            })
            .collect();
        state.lock().unwrap_or_else(|e| e.into_inner()).taken = taken;
        let permanent = ops.iter().any(|o| matches!(o, Op::Delete { recycle: false, .. }));
        if recycle && permanent {
            // The flag is per operation set; mixing would silently change one of them.
            return Err(fail());
        }
        let mut flags = FOF_NOCONFIRMMKDIR;
        if quiet {
            flags |= FOF_NO_UI;
        } else if permanent {
            flags |= FOF_WANTNUKEWARNING;
        }
        if recycle {
            // RECYCLEONDELETE fails instead of deleting when the volume has no Recycle Bin.
            flags |= FOFX_RECYCLEONDELETE;
            if !quiet {
                flags |= FOF_WANTNUKEWARNING;
            }
        }
        f.SetOperationFlags(flags)?;
        if let Some(h) = owner {
            f.SetOwnerWindow(h)?;
        }
        let sink: IFileOperationProgressSink = Sink(state.clone()).into();
        f.Advise(&sink)?;
        for o in ops {
            match o {
                Op::Copy { items, to } => {
                    let t = item(to)?;
                    for p in items {
                        // Copy next to itself: let the shell pick "name - Copy".
                        let same = p.parent() == Some(to.as_path());
                        let name = same.then(|| HSTRING::from(copy_name(p)));
                        match &name {
                            Some(n) => f.CopyItem(&item(p)?, &t, n, None)?,
                            None => f.CopyItem(&item(p)?, &t, None, None)?,
                        }
                    }
                }
                Op::Move { items, to } => {
                    let t = item(to)?;
                    for p in items {
                        f.MoveItem(&item(p)?, &t, None, None)?;
                    }
                }
                Op::Rename { item: p, name } => f.RenameItem(&item(p)?, &HSTRING::from(name.as_str()), None)?,
                Op::Delete { items, .. } => {
                    for p in items {
                        f.DeleteItem(&item(p)?, None)?;
                    }
                }
                Op::NewFolder { dir, name } => {
                    f.NewItem(&item(dir)?, 0x10, &HSTRING::from(name.as_str()), None, None)?
                }
                Op::Restore { from, to } => {
                    let (Some(d), Some(n)) = (to.parent(), to.file_name()) else { return Err(fail()) };
                    f.MoveItem(&item(from)?, &item(d)?, &HSTRING::from(n), None)?;
                }
            }
        }
        // E_ABORT-style failures still leave a partial, recorded outcome.
        let r = f.PerformOperations();
        let aborted = f.GetAnyOperationsAborted().is_ok_and(|b| b.as_bool());
        if let Err(e) = r
            && !aborted
            && state.lock().is_ok_and(|s| s.done.is_empty() && s.failed == 0)
        {
            return Err(e);
        }
        aborted
    };
    let mut out = std::mem::take(&mut *state.lock().unwrap_or_else(|e| e.into_inner()));
    out.aborted = aborted;
    Ok(out)
}

fn copy_name(p: &Path) -> String {
    let dir = p.parent().unwrap_or(Path::new(""));
    let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !p.is_dir() => (s.to_string(), format!(".{e}")),
        _ => (name, String::new()),
    };
    (1..)
        .map(|i| if i == 1 { format!("{stem} - Copy{ext}") } else { format!("{stem} - Copy ({i}){ext}") })
        .find(|n| std::fs::symlink_metadata(dir.join(n)).is_err())
        .unwrap_or(stem)
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_windows::ComApartment;

    struct Dir(PathBuf);
    impl Dir {
        fn new(tag: &str) -> Self {
            let d = long_path(&std::env::temp_dir()).join(format!("vitrine-ops-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            for s in ["a", "b"] {
                std::fs::create_dir_all(d.join(s)).unwrap();
            }
            for f in ["một.txt", "hai 二.bin"] {
                std::fs::write(d.join("a").join(f), f).unwrap();
            }
            Self(d)
        }
        fn tree(&self) -> Vec<(String, String)> {
            let mut v = vec![];
            let mut todo = vec![self.0.clone()];
            while let Some(d) = todo.pop() {
                for e in std::fs::read_dir(d).unwrap().flatten() {
                    let p = e.path();
                    let rel = p.strip_prefix(&self.0).unwrap().to_string_lossy().into_owned();
                    if p.is_dir() {
                        v.push((rel, "<dir>".into()));
                        todo.push(p);
                    } else {
                        v.push((rel, std::fs::read_to_string(&p).unwrap()));
                    }
                }
            }
            v.sort();
            v
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn com() -> ComApartment {
        ComApartment::new(COINIT_APARTMENTTHREADED).unwrap()
    }
    fn items(d: &Dir) -> Vec<PathBuf> {
        ["một.txt", "hai 二.bin"].map(|f| d.0.join("a").join(f)).to_vec()
    }
    fn round_trip(tag: &str, op: impl Fn(&Dir) -> Op, check: impl Fn(&Dir)) {
        let _c = com();
        let d = Dir::new(tag);
        let before = d.tree();
        let o = perform(&[op(&d)], None, true).unwrap();
        assert!(!o.aborted && o.failed == 0, "{o:?}");
        check(&d);
        let undo = o.inverse().expect("invertible");
        let u = perform(&undo, None, true).unwrap();
        assert!(!u.aborted && u.failed == 0, "{u:?}");
        assert_eq!(d.tree(), before);
    }

    #[test]
    fn move_and_undo() {
        round_trip(
            "mv",
            |d| Op::Move { items: items(d), to: d.0.join("b") },
            |d| {
                assert_eq!(std::fs::read_to_string(d.0.join("b/hai 二.bin")).unwrap(), "hai 二.bin");
                assert_eq!(std::fs::read_dir(d.0.join("a")).unwrap().count(), 0);
            },
        );
    }
    #[test]
    fn copy_and_undo() {
        round_trip(
            "cp",
            |d| Op::Copy { items: items(d), to: d.0.join("b") },
            |d| {
                assert_eq!(std::fs::read_to_string(d.0.join("b/một.txt")).unwrap(), "một.txt");
                assert_eq!(std::fs::read_dir(d.0.join("a")).unwrap().count(), 2);
            },
        );
    }
    #[test]
    fn copy_beside_itself() {
        round_trip(
            "dup",
            |d| Op::Copy { items: vec![d.0.join("a/một.txt")], to: d.0.join("a") },
            |d| {
                assert_eq!(std::fs::read_to_string(d.0.join("a/một - Copy.txt")).unwrap(), "một.txt");
            },
        );
    }
    #[test]
    fn replacing_is_not_undone_and_undo_checks_identity() {
        let _c = com();
        let d = Dir::new("rep");
        std::fs::write(d.0.join("b/một.txt"), "old content").unwrap();
        let o = perform(&[Op::Copy { items: vec![d.0.join("a/một.txt")], to: d.0.join("b") }], None, true).unwrap();
        assert_eq!(o.replaced, 1, "{o:?}");
        assert!(o.inverse().is_none() && o.undo().is_none());
        // A plain copy can be undone until something else takes the copy's place.
        let o = perform(&[Op::Copy { items: vec![d.0.join("a/hai 二.bin")], to: d.0.join("b") }], None, true).unwrap();
        let u = o.undo().expect("undoable");
        assert!(u.changed().is_empty());
        let copy = d.0.join("b/hai 二.bin");
        std::fs::remove_file(&copy).unwrap();
        std::fs::write(&copy, "someone else's file").unwrap();
        assert_eq!(u.changed(), vec![copy]);
    }
    #[test]
    fn rename_and_undo() {
        round_trip(
            "rn",
            |d| Op::Rename { item: d.0.join("a/một.txt"), name: "đổi.txt".into() },
            |d| {
                assert!(d.0.join("a/đổi.txt").exists() && !d.0.join("a/một.txt").exists());
            },
        );
    }
    #[test]
    fn new_folder_and_undo() {
        round_trip(
            "new",
            |d| Op::NewFolder { dir: d.0.clone(), name: "Thư mục".into() },
            |d| {
                assert!(d.0.join("Thư mục").is_dir());
            },
        );
    }
    /// Uses the real Recycle Bin, then restores, so nothing is left behind.
    #[test]
    fn recycle_and_undo() {
        round_trip(
            "del",
            |d| Op::Delete { items: items(d), recycle: true },
            |d| {
                assert_eq!(std::fs::read_dir(d.0.join("a")).unwrap().count(), 0);
            },
        );
    }
    #[test]
    fn permanent_delete_is_not_undoable() {
        let _c = com();
        let d = Dir::new("perm");
        let o = perform(&[Op::Delete { items: items(&d), recycle: false }], None, true).unwrap();
        assert_eq!(std::fs::read_dir(d.0.join("a")).unwrap().count(), 0);
        assert!(o.inverse().is_none(), "{o:?}");
    }
    #[test]
    fn missing_source_is_an_error() {
        let _c = com();
        let d = Dir::new("miss");
        assert!(perform(&[Op::Move { items: vec![d.0.join("nope")], to: d.0.join("b") }], None, true).is_err());
        let mixed = [Op::Delete { items: items(&d), recycle: true }, Op::Delete { items: items(&d), recycle: false }];
        assert!(perform(&mixed, None, true).is_err());
        assert_eq!(std::fs::read_dir(d.0.join("a")).unwrap().count(), 2);
    }
}
