//! Inline IME composition for self-drawn text fields.
use crate::edit::Edit;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::Input::Ime::*;
use windows::Win32::UI::WindowsAndMessaging::WM_IME_COMPOSITION;

fn text(h: HWND, what: IME_COMPOSITION_STRING) -> String {
    // SAFETY: two-call sizing; context released.
    unsafe {
        let c = ImmGetContext(h);
        let n = ImmGetCompositionStringW(c, what, None, 0).max(0) as usize;
        let mut b = vec![0u16; n / 2];
        if n > 0 {
            ImmGetCompositionStringW(c, what, Some(b.as_mut_ptr().cast()), n as u32);
        }
        let _ = ImmReleaseContext(h, c);
        String::from_utf16_lossy(&b)
    }
}

/// Handles WM_IME_COMPOSITION / WM_IME_ENDCOMPOSITION. Returns whether the text changed.
pub fn apply(h: HWND, m: u32, l: LPARAM, e: &mut Edit) -> bool {
    let before = e.text.clone();
    if m == WM_IME_COMPOSITION {
        if l.0 as u32 & GCS_RESULTSTR.0 != 0 {
            e.commit(&text(h, GCS_RESULTSTR));
        }
        if l.0 as u32 & GCS_COMPSTR.0 != 0 {
            e.compose(&text(h, GCS_COMPSTR));
        }
    } else {
        e.compose("");
    }
    e.text != before
}

/// Committed text when no field is being edited (type-ahead).
pub fn result(h: HWND, m: u32, l: LPARAM) -> Option<String> {
    (m == WM_IME_COMPOSITION && l.0 as u32 & GCS_RESULTSTR.0 != 0).then(|| text(h, GCS_RESULTSTR))
}

/// Turns IME input on or off for a window.
pub fn enable(h: HWND, on: bool) {
    // SAFETY: own window.
    unsafe {
        let _ = ImmAssociateContextEx(h, HIMC::default(), if on { IACE_DEFAULT } else { 0 });
    }
}
