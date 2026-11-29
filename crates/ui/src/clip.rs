//! Plain-text clipboard.
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::CF_UNICODETEXT;

pub fn copy(h: HWND, s: &str) {
    if s.is_empty() {
        return;
    }
    let w = platform_windows::wide(s);
    // SAFETY: ownership of the global block passes to the clipboard on success.
    unsafe {
        if OpenClipboard(Some(h)).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2) {
            let p = GlobalLock(g) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                let _ = GlobalUnlock(g);
                if SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(g.0))).is_err() {
                    let _ = GlobalFree(Some(g));
                }
            }
        }
        let _ = CloseClipboard();
    }
}

pub fn paste(h: HWND) -> Option<String> {
    // SAFETY: clipboard memory is locked while read and bounded by GlobalSize.
    unsafe {
        OpenClipboard(Some(h)).ok()?;
        let r = (|| {
            let d = GetClipboardData(CF_UNICODETEXT.0 as u32).ok()?;
            let g = HGLOBAL(d.0);
            let p = GlobalLock(g) as *const u16;
            if p.is_null() {
                return None;
            }
            let n = (GlobalSize(g) / 2).min(1000);
            let s = platform_windows::from_wide(std::slice::from_raw_parts(p, n));
            let _ = GlobalUnlock(g);
            Some(s)
        })();
        let _ = CloseClipboard();
        r
    }
}
