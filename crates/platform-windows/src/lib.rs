//! Thin, RAII-oriented helpers over Win32 shared by every crate.
pub mod log;
pub mod metrics;
pub mod registry;
pub mod window;
pub mod wsearch;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Com::{COINIT, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

/// NUL-terminated UTF-16.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// UTF-16 buffer up to the first NUL.
pub fn from_wide(b: &[u16]) -> String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf16_lossy(&b[..n])
}

/// Seconds on the QPC clock (comparable across processes).
pub fn qpc() -> f64 {
    let (mut c, mut f) = (0i64, 0i64);
    // SAFETY: valid out pointers; documented never to fail on XP+.
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
        let _ = QueryPerformanceFrequency(&mut f);
    }
    c as f64 / f as f64
}

pub fn ms_since(t: f64) -> f64 {
    (qpc() - t) * 1000.0
}

/// Owned kernel handle.
pub struct Handle(pub HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: we own the handle.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// COM apartment for the current thread.
pub struct ComApartment(());
impl ComApartment {
    pub fn new(kind: COINIT) -> windows::core::Result<Self> {
        // SAFETY: balanced by Drop.
        unsafe { CoInitializeEx(None, kind).ok()? };
        Ok(Self(()))
    }
}
impl Drop for ComApartment {
    fn drop(&mut self) {
        // SAFETY: balances a successful CoInitializeEx.
        unsafe { CoUninitialize() }
    }
}
