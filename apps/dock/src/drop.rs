//! Files dragged onto the dock: open with an app, move into a folder, recycle, or pin.
use file_system::ops::{self, Op};
use file_system::transfer;
use platform_windows::ComApartment;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::POINTL;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, IDataObject};
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::{MK_CONTROL, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, Ref, Result, implement};

/// What a drop at the current position would do.
#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    None,
    Open(String),
    Into(PathBuf),
    Recycle,
    Pin,
}

/// Pure decision: `target` is the item under the pointer, if any.
pub fn plan(files: &[PathBuf], target: Option<(&str, bool)>) -> Plan {
    let Some((t, trash)) = target else {
        return if files.len() == 1 && pinnable(&files[0]) { Plan::Pin } else { Plan::None };
    };
    if files.is_empty() {
        return Plan::None;
    }
    if trash {
        return Plan::Recycle;
    }
    let p = Path::new(t);
    if p.is_dir() {
        return if transfer::into_itself(files, p) { Plan::None } else { Plan::Into(p.into()) };
    }
    // Packaged apps take files only through their own activation contract.
    if t.starts_with("shell:") { Plan::None } else { Plan::Open(t.into()) }
}

fn pinnable(p: &Path) -> bool {
    p.is_dir() || p.extension().is_some_and(|e| ["exe", "lnk"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

#[implement(IDropTarget)]
struct Target {
    files: RefCell<Vec<PathBuf>>,
}

pub fn target() -> IDropTarget {
    Target { files: RefCell::new(vec![]) }.into()
}

impl Target {
    fn effect(&self, pt: &POINTL, keys: MODIFIERKEYS_FLAGS, allowed: DROPEFFECT) -> (DROPEFFECT, Plan) {
        let files = self.files.borrow();
        let Some(p) = crate::with(|d| d.drag_over(pt.x, pt.y, &files)) else { return (DROPEFFECT_NONE, Plan::None) };
        let copy = keys.0 & MK_CONTROL.0 != 0;
        let want = match &p {
            Plan::None => DROPEFFECT_NONE,
            Plan::Open(_) => DROPEFFECT_COPY,
            Plan::Pin => DROPEFFECT_LINK,
            Plan::Recycle => DROPEFFECT_MOVE,
            Plan::Into(dir) if copy || !transfer::same_volume(&files[0], dir) => DROPEFFECT_COPY,
            Plan::Into(_) => DROPEFFECT_MOVE,
        };
        // A source that only allows copying still allows opening and pinning.
        let ok = want.0 & allowed.0 != 0 || matches!(p, Plan::Open(_) | Plan::Pin);
        if ok && want != DROPEFFECT_NONE {
            (if want.0 & allowed.0 != 0 { want } else { DROPEFFECT(allowed.0 & DROPEFFECT_COPY.0) }, p)
        } else {
            (DROPEFFECT_NONE, Plan::None)
        }
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, d: Ref<IDataObject>, k: MODIFIERKEYS_FLAGS, pt: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        *self.files.borrow_mut() = d.as_ref().and_then(transfer::files).map(|f| f.0).unwrap_or_default();
        self.DragOver(k, pt, e)
    }
    fn DragOver(&self, k: MODIFIERKEYS_FLAGS, pt: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        // SAFETY: OLE passes a valid in/out pointer.
        unsafe { *e = self.effect(pt, k, *e).0 };
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        self.files.borrow_mut().clear();
        crate::with(|d| d.leave());
        Ok(())
    }
    fn Drop(&self, _: Ref<IDataObject>, k: MODIFIERKEYS_FLAGS, pt: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        // SAFETY: OLE passes a valid in/out pointer.
        let (eff, p) = self.effect(pt, k, unsafe { *e });
        let files = std::mem::take(&mut *self.files.borrow_mut());
        match p {
            Plan::None => {}
            Plan::Pin => {
                crate::with(|d| d.pin_path(&files[0]));
            }
            Plan::Open(t) => open_with(t, files),
            Plan::Into(to) if eff == DROPEFFECT_MOVE => run(Op::Move { items: files, to }),
            Plan::Into(to) => run(Op::Copy { items: files, to }),
            Plan::Recycle => run(Op::Delete { items: files, recycle: true }),
        }
        crate::with(|d| d.leave());
        // We move files ourselves; reporting MOVE would make the source delete them again.
        unsafe { *e = if eff == DROPEFFECT_MOVE { DROPEFFECT_COPY } else { eff } };
        Ok(())
    }
}

fn run(op: Op) {
    let _ = std::thread::Builder::new().name("dock-drop".into()).spawn(move || {
        let Ok(_com) = ComApartment::new(COINIT_APARTMENTTHREADED) else { return };
        // The shell shows its own progress and error UI.
        let _ = ops::perform(&[op], None, false);
    });
}

fn open_with(app: String, files: Vec<PathBuf>) {
    let _ = std::thread::Builder::new().name("dock-open".into()).spawn(move || {
        let Ok(_com) = ComApartment::new(COINIT_APARTMENTTHREADED) else { return };
        let args: Vec<String> = files.iter().map(|f| format!("\"{}\"", f.display())).collect();
        let (a, p) = (HSTRING::from(app), HSTRING::from(args.join(" ")));
        let mut i = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC,
            lpFile: PCWSTR(a.as_ptr()),
            lpParameters: PCWSTR(p.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        // SAFETY: strings outlive the call; the shell reports failures itself.
        unsafe {
            let _ = ShellExecuteExW(&mut i);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drop_rules() {
        let dir = std::env::temp_dir();
        let f = [dir.join("a.txt")];
        let t = dir.to_string_lossy().into_owned();
        assert_eq!(plan(&f, Some(("x.exe", false))), Plan::Open("x.exe".into()));
        assert_eq!(plan(&f, Some(("shell:RecycleBinFolder", true))), Plan::Recycle);
        assert_eq!(plan(&f, Some(("shell:AppsFolder\\x", false))), Plan::None);
        assert_eq!(plan(&f, None), Plan::None);
        assert_eq!(plan(&["C:\\x\\a.exe".into()], None), Plan::Pin);
        assert_eq!(plan(&[], Some((&t, false))), Plan::None);
        // A folder cannot be dropped into itself.
        assert_eq!(plan(std::slice::from_ref(&dir), Some((&t, false))), Plan::None);
    }
}
