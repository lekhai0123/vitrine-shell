//! Clipboard, drag and drop and native context menus, all through shell data objects.
use crate::ops::item;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::*;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, Interface, PCSTR, Result, w};

struct Pidl(*mut ITEMIDLIST);
impl Drop for Pidl {
    fn drop(&mut self) {
        // SAFETY: shell-allocated.
        unsafe { ILFree(Some(self.0)) }
    }
}

fn pidl(p: &Path) -> Result<Pidl> {
    // SAFETY: returned list is owned by Pidl.
    unsafe { Ok(Pidl(SHGetIDListFromObject(&item(p)?)?)) }
}

/// Items must share one parent directory (a selection always does).
pub fn data_object(items: &[PathBuf]) -> Result<IDataObject> {
    let parent = pidl(items.first().and_then(|p| p.parent()).ok_or_else(crate::fail)?)?;
    let full: Vec<Pidl> = items.iter().map(|p| pidl(p)).collect::<Result<_>>()?;
    // SAFETY: child ids point into `full`, alive for the call.
    unsafe {
        let kids: Vec<*const ITEMIDLIST> = full.iter().map(|p| ILFindLastID(p.0) as *const _).collect();
        SHCreateDataObject(Some(parent.0), Some(&kids), None)
    }
}

fn effect_format() -> FORMATETC {
    // SAFETY: registration is idempotent.
    let cf = unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) };
    FORMATETC {
        cfFormat: cf as u16,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

pub fn to_clipboard(items: &[PathBuf], cut: bool) -> Result<()> {
    let d = data_object(items)?;
    // SAFETY: ownership of the global passes to the data object (fRelease = true).
    unsafe {
        let g = GlobalAlloc(GMEM_MOVEABLE, 4)?;
        let p = GlobalLock(g) as *mut u32;
        if p.is_null() {
            let _ = GlobalFree(Some(g));
            return Err(crate::fail());
        }
        *p = if cut { DROPEFFECT_MOVE.0 } else { DROPEFFECT_COPY.0 };
        let _ = GlobalUnlock(g);
        let m = STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: g }, ..Default::default() };
        d.SetData(&effect_format(), &m, true)?;
        OleSetClipboard(&d)
    }
}

/// Files in a data object and whether the source asked for a move.
pub fn files(d: &IDataObject) -> Option<(Vec<PathBuf>, bool)> {
    let f = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    // SAFETY: media released after reading; buffers sized by the API.
    unsafe {
        let mut m = d.GetData(&f).ok()?;
        let h = HDROP(m.u.hGlobal.0);
        let n = DragQueryFileW(h, u32::MAX, None);
        let mut out = vec![];
        for i in 0..n {
            let len = DragQueryFileW(h, i, None) as usize;
            let mut b = vec![0u16; len + 1];
            DragQueryFileW(h, i, Some(&mut b));
            out.push(PathBuf::from(platform_windows::from_wide(&b)));
        }
        ReleaseStgMedium(&mut m);
        let mut cut = false;
        if let Ok(mut e) = d.GetData(&effect_format()) {
            let p = GlobalLock(e.u.hGlobal) as *const u32;
            if !p.is_null() && GlobalSize(e.u.hGlobal) >= 4 {
                cut = *p & DROPEFFECT_MOVE.0 != 0 && *p & DROPEFFECT_COPY.0 == 0;
            }
            let _ = GlobalUnlock(e.u.hGlobal);
            ReleaseStgMedium(&mut e);
        }
        (!out.is_empty()).then_some((out, cut))
    }
}

pub fn from_clipboard() -> Option<(Vec<PathBuf>, bool)> {
    // SAFETY: OLE initialised by the caller.
    files(&unsafe { OleGetClipboard().ok()? })
}

pub fn clear_clipboard() {
    // SAFETY: OLE initialised by the caller.
    unsafe {
        let _ = OleSetClipboard(None);
    }
}

/// Modal drag loop. Returns the effect the target reported.
pub fn drag(hwnd: HWND, items: &[PathBuf]) -> Result<DROPEFFECT> {
    let d = data_object(items)?;
    // SAFETY: OLE initialised; default shell drop source and images.
    unsafe { SHDoDragDrop(Some(hwnd), &d, None, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK) }
}

/// True when both paths are on the same volume root.
pub fn same_volume(a: &Path, b: &Path) -> bool {
    let root = |p: &Path| p.ancestors().last().map(|r| r.to_string_lossy().to_lowercase());
    root(a) == root(b)
}

/// Dropping or moving a folder into itself or a descendant must be refused.
pub fn into_itself(items: &[PathBuf], to: &Path) -> bool {
    items.iter().any(|i| to.starts_with(i))
}

/// First id that cannot belong to the shell.
pub const OWN: u32 = 0x9000;

pub struct Menu {
    cm: IContextMenu,
    cm2: Option<IContextMenu2>,
    cm3: Option<IContextMenu3>,
    hmenu: HMENU,
}

impl Menu {
    /// Native shell menu for `items`, or the folder background menu when empty.
    pub fn new(hwnd: HWND, dir: &Path, items: &[PathBuf], extended: bool) -> Result<Self> {
        // SAFETY: COM on the UI thread; menu destroyed on drop.
        unsafe {
            let cm: IContextMenu = if items.is_empty() {
                let f: IShellFolder = item(dir)?.BindToHandler(None, &BHID_SFObject)?;
                f.CreateViewObject(hwnd)?
            } else {
                let full: Vec<Pidl> = items.iter().map(|p| pidl(p)).collect::<Result<_>>()?;
                // A drive's parent is not a path, so the shell is asked for it.
                let f: IShellFolder = match items[0].parent() {
                    Some(_) => item(dir)?.BindToHandler(None, &BHID_SFObject)?,
                    None => SHBindToParent(full[0].0, None)?,
                };
                let kids: Vec<*const ITEMIDLIST> = full.iter().map(|p| ILFindLastID(p.0) as *const _).collect();
                f.GetUIObjectOf(hwnd, &kids, None)?
            };
            let hmenu = CreatePopupMenu()?;
            let mut flags = CMF_NORMAL | if items.is_empty() { 0 } else { CMF_CANRENAME };
            if extended {
                flags |= CMF_EXTENDEDVERBS;
            }
            let me = Self { cm2: cm.cast().ok(), cm3: cm.cast().ok(), cm, hmenu };
            me.cm.QueryContextMenu(me.hmenu, 0, 1, 0x7FFF, flags).ok()?;
            Ok(me)
        }
    }

    /// Adds our own commands above the shell's; ids must be at least `OWN`.
    pub fn prepend(&self, own: &[(u32, &str)]) {
        // SAFETY: own menu; strings live for the calls.
        unsafe {
            let _ = InsertMenuW(self.hmenu, 0, MF_BYPOSITION | MF_SEPARATOR, 0, None);
            for (id, label) in own.iter().rev() {
                let l = HSTRING::from(*label);
                let _ = InsertMenuW(self.hmenu, 0, MF_BYPOSITION | MF_STRING, *id as usize, &l);
            }
        }
    }
    /// Adds a submenu above the shell's entries; the checked entry, if any, gets a mark.
    pub fn submenu(&self, label: &str, own: &[(u32, &str)], checked: Option<u32>) {
        // SAFETY: the submenu is owned by the menu once inserted.
        unsafe {
            let Ok(m) = CreatePopupMenu() else { return };
            for (id, l) in own {
                let l = HSTRING::from(*l);
                let f = if checked == Some(*id) { MF_STRING | MF_CHECKED } else { MF_STRING };
                let _ = AppendMenuW(m, f, *id as usize, &l);
            }
            let l = HSTRING::from(label);
            if InsertMenuW(self.hmenu, 0, MF_BYPOSITION | MF_POPUP, m.0 as usize, &l).is_err() {
                let _ = DestroyMenu(m);
            }
        }
    }

    pub fn handle(&self) -> HMENU {
        self.hmenu
    }
    /// Lets the shell fill a submenu before it is read (Send to, New).
    pub fn init(&self, sub: HMENU) {
        let _ = self.message(WM_INITMENUPOPUP, WPARAM(sub.0 as usize), LPARAM(0));
    }

    /// Modal. Returns the chosen command id.
    pub fn track(&self, hwnd: HWND, x: i32, y: i32) -> Option<u32> {
        // SAFETY: owner window belongs to this thread.
        let r = unsafe { TrackPopupMenuEx(self.hmenu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, x, y, hwnd, None) };
        (r.0 > 0).then_some(r.0 as u32)
    }

    /// Canonical verb such as "rename", "delete", "cut".
    pub fn verb(&self, id: u32) -> Option<String> {
        let mut b = [0u16; 128];
        // SAFETY: GCS_VERBW writes UTF-16 into the buffer.
        unsafe {
            self.cm
                .GetCommandString(id as usize - 1, GCS_VERBW, None, windows::core::PSTR(b.as_mut_ptr().cast()), 127)
                .ok()?;
        }
        Some(platform_windows::from_wide(&b).to_lowercase()).filter(|s| !s.is_empty())
    }

    pub fn invoke(&self, hwnd: HWND, id: u32) -> Result<()> {
        let info = CMINVOKECOMMANDINFO {
            cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
            hwnd,
            lpVerb: PCSTR((id as usize - 1) as *const u8),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        // SAFETY: integer verb as documented.
        unsafe { self.cm.InvokeCommand(&info) }
    }

    /// Owner-drawn submenus (Send to, Open with) need these messages while tracking.
    pub fn message(&self, m: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        // SAFETY: forwarding window-procedure arguments unchanged.
        unsafe {
            if let Some(c) = &self.cm3 {
                let mut r = LRESULT(0);
                c.HandleMenuMsg2(m, w, l, Some(&mut r)).ok()?;
                return Some(r);
            }
            self.cm2.as_ref()?.HandleMenuMsg(m, w, l).ok()?;
        }
        Some(LRESULT(0))
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        // SAFETY: owned menu.
        unsafe {
            let _ = DestroyMenu(self.hmenu);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_data_object_round_trip() {
        unsafe { OleInitialize(None).unwrap() };
        // Long names: the shell gives them back so even when TEMP is written with 8.3 names.
        let d = crate::ops::long_path(&std::env::temp_dir()).join(format!("vitrine-do-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let items = ["tệp 1.txt", "二.txt"].map(|n| d.join(n)).to_vec();
        for i in &items {
            std::fs::write(i, "x").unwrap();
        }
        // The data object itself, not the user's clipboard.
        let o = data_object(&items).unwrap();
        let (mut got, cut) = files(&o).unwrap();
        got.sort();
        let mut want = items.clone();
        want.sort();
        assert_eq!(got, want);
        assert!(!cut);
        let m = Menu::new(HWND::default(), &d, &items, false).unwrap();
        // SAFETY: live menu.
        assert!(unsafe { GetMenuItemCount(Some(m.hmenu)) } > 3);
        drop(m);
        std::fs::remove_dir_all(d).unwrap();
        unsafe { OleUninitialize() };
    }

    #[test]
    fn path_rules() {
        let p = |s: &str| PathBuf::from(s);
        assert!(into_itself(&[p("C:\\a")], &p("C:\\a\\b")));
        assert!(into_itself(&[p("C:\\a")], &p("C:\\a")));
        assert!(!into_itself(&[p("C:\\a")], &p("C:\\ab")));
        assert!(same_volume(&p("C:\\a"), &p("c:\\b\\c")));
        assert!(!same_volume(&p("C:\\a"), &p("D:\\a")));
    }
}
