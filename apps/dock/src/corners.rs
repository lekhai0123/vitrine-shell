//! Hot corners and global shortcuts. Each active corner is a one-pixel invisible window, so nothing polls
//! the pointer and no input hook is installed.
use std::cell::RefCell;
use theme::{Appearance, Corner};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const CLASS: PCWSTR = w!("VitrineCorner");
/// The pointer must rest this long, so crossing a corner does nothing.
const DWELL: u32 = 180;
const KEYS: [(VIRTUAL_KEY, Corner); 4] =
    [(VK_UP, Corner::Overview), (VK_DOWN, Corner::AppWindows), (VK_A, Corner::Launchpad), (VK_D, Corner::Desktop)];

#[derive(Default)]
pub struct Corners {
    wins: Vec<HWND>,
    keys: bool,
}

thread_local!(static ACTIONS: RefCell<Vec<(isize, Corner)>> = const { RefCell::new(vec![]) });

impl Corners {
    pub fn reset(&mut self) {
        for h in self.wins.drain(..) {
            // SAFETY: own window.
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
        ACTIONS.take();
    }

    pub fn apply(&mut self, owner: HWND, ap: &Appearance) {
        self.reset();
        // SAFETY: own windows and hotkeys of this thread.
        unsafe {
            if ap.shortcuts != self.keys {
                for (i, (k, _)) in KEYS.iter().enumerate() {
                    if ap.shortcuts {
                        // A taken combination simply stays with its owner.
                        let m = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
                        if RegisterHotKey(Some(owner), i as i32 + 1, m, k.0 as u32).is_err() {
                            platform_windows::log::write(&format!(
                                "shortcut Ctrl+Alt+{:?} is taken by another program",
                                k
                            ));
                        }
                    } else {
                        let _ = UnregisterHotKey(Some(owner), i as i32 + 1);
                    }
                }
                self.keys = ap.shortcuts;
            }
            let Ok(inst) = GetModuleHandleW(None) else { return };
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: inst.into(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY), &mut mi);
            let r = mi.rcMonitor;
            let at = [(r.left, r.top), (r.right - 1, r.top), (r.left, r.bottom - 1), (r.right - 1, r.bottom - 1)];
            for (c, (x, y)) in ap.corners.iter().zip(at) {
                if *c == Corner::None {
                    continue;
                }
                let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
                let inst = Some(inst.into());
                if let Ok(h) = CreateWindowExW(ex, CLASS, w!(""), WS_POPUP, x, y, 1, 1, None, None, inst, None) {
                    // Alpha 0 would let the pointer through.
                    let _ = SetLayeredWindowAttributes(h, COLORREF(0), 1, LWA_ALPHA);
                    let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                    ACTIONS.with_borrow_mut(|a| a.push((h.0 as isize, *c)));
                    self.wins.push(h);
                }
            }
        }
    }
}

pub fn hotkey(id: usize) {
    if let Some((_, c)) = id.checked_sub(1).and_then(|i| KEYS.get(i)) {
        ui::actions::run(*c);
    }
}

/// Something covers the whole screen (game, video): leave it alone.
fn fullscreen() -> bool {
    let mut r = RECT::default();
    // SAFETY: plain queries; sized struct.
    unsafe {
        let f = GetForegroundWindow();
        let mut b = [0u16; 32];
        let n = GetClassNameW(f, &mut b);
        let c = platform_windows::from_wide(&b[..n.max(0) as usize]);
        if matches!(c.as_str(), "Progman" | "WorkerW") || c.starts_with("Vitrine") {
            return false;
        }
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY), &mut mi);
        let m = mi.rcMonitor;
        !f.0.is_null()
            && GetWindowRect(f, &mut r).is_ok()
            && GetWindowLongW(f, GWL_STYLE) as u32 & WS_CAPTION.0 != WS_CAPTION.0
            && (r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom)
    }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: own window.
    unsafe {
        match m {
            WM_MOUSEMOVE => {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    ..Default::default()
                };
                let _ = TrackMouseEvent(&mut t);
                // Further moves inside the pixel must not restart the wait, nor fire twice.
                if GetPropW(h, w!("in")).0.is_null() {
                    let _ = SetPropW(h, w!("in"), Some(HANDLE(1 as _)));
                    let _ = SetTimer(Some(h), 1, DWELL, None);
                }
            }
            // WM_MOUSELEAVE
            0x02A3 => {
                let _ = RemovePropW(h, w!("in"));
                let _ = KillTimer(Some(h), 1);
            }
            WM_TIMER => {
                let _ = KillTimer(Some(h), 1);
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                let dragging = [VK_LBUTTON, VK_RBUTTON].iter().any(|k| GetAsyncKeyState(k.0 as i32) < 0);
                if WindowFromPoint(p) == h && !dragging && !fullscreen() {
                    let c = ACTIONS.with_borrow(|a| a.iter().find(|x| x.0 == h.0 as isize).map(|x| x.1));
                    if let Some(c) = c {
                        ui::actions::run(c);
                    }
                }
            }
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            _ => return DefWindowProcW(h, m, w, l),
        }
    }
    LRESULT(0)
}
