//! Drop target: files dropped from any application.
use crate::{client, with};
use file_system::transfer;
use std::cell::RefCell;
use std::path::PathBuf;
use windows::Win32::Foundation::{HWND, POINTL};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_SHIFT, MODIFIERKEYS_FLAGS};
use windows::core::{Ref, Result, implement};

#[implement(IDropTarget)]
struct Target {
    hwnd: isize,
    files: RefCell<Vec<PathBuf>>,
}

pub fn target(h: HWND) -> IDropTarget {
    Target { hwnd: h.0 as isize, files: RefCell::new(vec![]) }.into()
}

impl Target {
    /// Explorer's rules: Ctrl copies, Shift moves, otherwise move on the same volume.
    fn effect(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, allowed: DROPEFFECT) -> (DROPEFFECT, Option<PathBuf>) {
        let files = self.files.borrow();
        let h = HWND(self.hwnd as _);
        let (x, y) = client(h, *pt);
        let Some(Some(dir)) = with(h, |w| w.drop_dir(x, y)) else { return (DROPEFFECT_NONE, None) };
        if files.is_empty() || transfer::into_itself(&files, &dir) {
            return (DROPEFFECT_NONE, None);
        }
        let want = if keys.0 & MK_CONTROL.0 != 0 {
            DROPEFFECT_COPY
        } else if keys.0 & MK_SHIFT.0 != 0 || transfer::same_volume(&files[0], &dir) {
            DROPEFFECT_MOVE
        } else {
            DROPEFFECT_COPY
        };
        let e = if want.0 & allowed.0 != 0 { want } else { DROPEFFECT(allowed.0 & DROPEFFECT_COPY.0) };
        (e, (e != DROPEFFECT_NONE).then_some(dir))
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, d: Ref<IDataObject>, k: MODIFIERKEYS_FLAGS, pt: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        *self.files.borrow_mut() = d.as_ref().and_then(transfer::files).map(|f| f.0).unwrap_or_default();
        self.DragOver(k, pt, e)
    }
    fn DragOver(&self, k: MODIFIERKEYS_FLAGS, pt: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        // SAFETY: OLE passes a valid in/out pointer.
        unsafe { *e = self.effect(k, pt, *e).0 };
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        self.files.borrow_mut().clear();
        Ok(())
    }
    fn Drop(&self, _: Ref<IDataObject>, k: MODIFIERKEYS_FLAGS, pt: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        // SAFETY: OLE passes a valid in/out pointer.
        let (eff, dir) = self.effect(k, pt, unsafe { *e });
        let files = std::mem::take(&mut *self.files.borrow_mut());
        if let Some(dir) = dir {
            with(HWND(self.hwnd as _), |w| w.drop_files(files, dir, eff == DROPEFFECT_MOVE));
        }
        // We move the files ourselves; reporting MOVE would make the source delete them again.
        unsafe { *e = if eff == DROPEFFECT_NONE { eff } else { DROPEFFECT_COPY } };
        Ok(())
    }
}
