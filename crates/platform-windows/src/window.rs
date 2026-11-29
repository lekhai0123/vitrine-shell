//! Minimal window creation + message pumping used by probes and test fixtures.
use crate::{qpc, wide};
use std::sync::Once;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};

static REG: Once = Once::new();

/// Top-level helper window destroyed on drop (same thread).
pub struct TestWindow(pub HWND);
impl TestWindow {
    pub fn new(ex: WINDOW_EX_STYLE, style: WINDOW_STYLE, title: &str, r: (i32, i32, i32, i32)) -> Result<Self> {
        // SAFETY: class registered once; DefWindowProc semantics only.
        unsafe {
            let inst: HINSTANCE = GetModuleHandleW(None)?.into();
            REG.call_once(|| {
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(def_proc),
                    hInstance: inst,
                    lpszClassName: w!("VitrineTestWindow"),
                    hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                    ..Default::default()
                };
                RegisterClassW(&wc);
            });
            let t = wide(title);
            let h = CreateWindowExW(
                ex,
                w!("VitrineTestWindow"),
                PCWSTR(t.as_ptr()),
                style,
                r.0,
                r.1,
                r.2,
                r.3,
                None,
                None,
                Some(inst),
                None,
            )?;
            Ok(Self(h))
        }
    }
}
impl Drop for TestWindow {
    fn drop(&mut self) {
        // SAFETY: created on this thread.
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

unsafe extern "system" fn def_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: forwarding unchanged arguments.
    unsafe { DefWindowProcW(h, m, w, l) }
}

/// Pump messages until `done` returns true or the timeout elapses. Returns whether `done` fired.
pub fn pump_until(timeout_ms: f64, mut done: impl FnMut() -> bool) -> bool {
    let t = qpc();
    loop {
        // SAFETY: standard message loop.
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        if done() {
            return true;
        }
        if crate::ms_since(t) > timeout_ms {
            return false;
        }
        // SAFETY: no handles; wakes early on input.
        unsafe {
            MsgWaitForMultipleObjects(None, false, 1, QS_ALLINPUT);
        }
    }
}

/// The rules the Windows taskbar documents for showing a button.
pub fn on_taskbar(h: HWND) -> bool {
    // SAFETY: read-only queries.
    unsafe {
        if !IsWindowVisible(h).as_bool() || GetWindowTextLengthW(h) == 0 {
            return false;
        }
        let ex = WINDOW_EX_STYLE(GetWindowLongW(h, GWL_EXSTYLE) as u32);
        if ex.contains(WS_EX_APPWINDOW) {
        } else if ex.contains(WS_EX_TOOLWINDOW)
            || ex.contains(WS_EX_NOACTIVATE)
            || GetWindow(h, GW_OWNER).is_ok_and(|o| !o.0.is_null())
        {
            return false;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
        cloaked == 0
    }
}
