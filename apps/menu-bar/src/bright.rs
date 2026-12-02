//! Display brightness over DDC/CI, the documented monitor configuration API. Each call to a monitor takes tens
//! of milliseconds, so a worker thread owns the monitors; the flyout only sends levels and receives readings.
//! Monitors without DDC/CI (or with it turned off in their own menu) are simply not offered.
use std::sync::mpsc::{Receiver, Sender, channel};
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::BOOL;

enum Cmd {
    /// Read the monitors again (they may have changed, or been adjusted with their own buttons).
    Refresh,
    /// Every capable monitor to this level, 0 to 1.
    Set(f32),
}

/// Handle to the worker. Dropping it ends the worker and releases the monitors.
pub struct Bright {
    tx: Sender<Cmd>,
}

impl Bright {
    /// Readings are posted to `hwnd` as `msg`: wParam the level in thousandths, or `usize::MAX` without any
    /// capable monitor.
    pub fn start(hwnd: HWND, msg: u32) -> Self {
        let (tx, rx) = channel();
        let h = hwnd.0 as isize;
        let _ = std::thread::Builder::new().name("brightness".into()).spawn(move || worker(rx, h, msg));
        let _ = tx.send(Cmd::Refresh);
        Self { tx }
    }
    pub fn refresh(&self) {
        let _ = self.tx.send(Cmd::Refresh);
    }
    pub fn set(&self, level: f32) {
        let _ = self.tx.send(Cmd::Set(level.clamp(0.0, 1.0)));
    }
}

/// One capable monitor: handle and its own range.
struct Screen {
    h: HANDLE,
    min: u32,
    max: u32,
}

fn worker(rx: Receiver<Cmd>, hwnd: isize, msg: u32) {
    let mut all: Vec<PHYSICAL_MONITOR> = vec![];
    let mut screens: Vec<Screen> = vec![];
    let tell = |v: Option<f32>| {
        let w = v.map_or(usize::MAX, |v| (v * 1000.0).round() as usize);
        // SAFETY: posting to a window that may be gone only fails.
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as _)), msg, WPARAM(w), LPARAM(0));
        }
    };
    while let Ok(c) = rx.recv() {
        match c {
            Cmd::Refresh => {
                release(&mut all);
                screens.clear();
                all = physical();
                for p in &all {
                    let (mut lo, mut cur, mut hi) = (0, 0, 0);
                    // SAFETY: live physical monitor handle.
                    if unsafe { GetMonitorBrightness(p.hPhysicalMonitor, &mut lo, &mut cur, &mut hi) } != 0 && hi > lo {
                        if screens.is_empty() {
                            tell(Some((cur.clamp(lo, hi) - lo) as f32 / (hi - lo) as f32));
                        }
                        screens.push(Screen { h: p.hPhysicalMonitor, min: lo, max: hi });
                    }
                }
                if screens.is_empty() {
                    tell(None);
                }
            }
            Cmd::Set(mut v) => {
                // Only the newest level matters while the slider moves.
                while let Ok(n) = rx.try_recv() {
                    match n {
                        Cmd::Set(x) => v = x,
                        Cmd::Refresh => {}
                    }
                }
                for s in &screens {
                    let level = s.min + ((s.max - s.min) as f32 * v).round() as u32;
                    // SAFETY: live physical monitor handle.
                    unsafe {
                        let _ = SetMonitorBrightness(s.h, level);
                    }
                }
            }
        }
    }
    release(&mut all);
}

fn physical() -> Vec<PHYSICAL_MONITOR> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, l: LPARAM) -> BOOL {
        // SAFETY: l is the Vec passed below, alive for the enumeration.
        let out = unsafe { &mut *(l.0 as *mut Vec<HMONITOR>) };
        out.push(m);
        true.into()
    }
    let mut monitors: Vec<HMONITOR> = vec![];
    let mut out = vec![];
    // SAFETY: synchronous enumeration into a local; arrays sized by the count the system gives.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut monitors as *mut _ as isize));
        for m in monitors {
            let mut n = 0;
            if GetNumberOfPhysicalMonitorsFromHMONITOR(m, &mut n).is_ok() && n > 0 {
                let mut a = vec![PHYSICAL_MONITOR::default(); n as usize];
                if GetPhysicalMonitorsFromHMONITOR(m, &mut a).is_ok() {
                    out.extend(a);
                }
            }
        }
    }
    out
}

fn release(all: &mut Vec<PHYSICAL_MONITOR>) {
    if !all.is_empty() {
        // SAFETY: handles from GetPhysicalMonitorsFromHMONITOR, released once.
        unsafe {
            let _ = DestroyPhysicalMonitors(all);
        }
        all.clear();
    }
}
