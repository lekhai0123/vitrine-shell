//! Notices the Windows screen snip (Win+Shift+S) in time to become visible in its picture. Measured on build
//! 19044: ScreenClippingHost creates its first window about 80 ms after the keys and takes the picture later,
//! before its overlay appears at about 570 ms. Only window events are observed, never the keyboard.
use platform_windows::{Handle, from_wide};
use std::cell::{Cell, RefCell};
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PWSTR;

const HOST: &str = "screenclippinghost.exe";

thread_local! {
    static TARGET: Cell<(isize, u32)> = const { Cell::new((0, 0)) };
    /// Processes looked at recently; window events come in bursts from the same few.
    static SEEN: RefCell<Vec<(u32, bool)>> = const { RefCell::new(vec![]) };
}

fn is_host(pid: u32) -> bool {
    let mut b = [0u16; 600];
    let mut n = b.len() as u32;
    // SAFETY: handle closed by RAII; buffer carries its length.
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let p = Handle(p);
        QueryFullProcessImageNameW(p.0, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n).is_ok()
            && from_wide(&b[..n as usize]).to_lowercase().ends_with(HOST)
    }
}

/// Whether the snip overlay is in front.
pub fn active() -> bool {
    let mut pid = 0;
    // SAFETY: plain queries.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
    pid != 0 && is_host(pid)
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, _: u32, h: HWND, obj: i32, _: i32, _: u32, _: u32) {
    if obj != OBJID_WINDOW.0 || h.0.is_null() {
        return;
    }
    let mut pid = 0;
    // SAFETY: plain query.
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    let hit = SEEN.with_borrow_mut(|v| {
        if let Some(x) = v.iter().find(|x| x.0 == pid) {
            return x.1;
        }
        let r = is_host(pid);
        if v.len() > 24 {
            v.clear();
        }
        v.push((pid, r));
        r
    });
    if hit {
        let (t, m) = TARGET.get();
        // SAFETY: own window.
        unsafe {
            let _ = PostMessageW(Some(HWND(t as _)), m, WPARAM(0), LPARAM(0));
        }
    }
}

/// While alive, posts `msg` to the window whenever the snip starts. One per thread.
pub struct Watch(HWINEVENTHOOK);

impl Watch {
    pub fn new(h: HWND, msg: u32) -> Self {
        TARGET.set((h.0 as isize, msg));
        // SAFETY: out-of-context hook on this thread, removed on drop.
        Self(unsafe {
            SetWinEventHook(
                EVENT_OBJECT_CREATE,
                EVENT_OBJECT_CREATE,
                None,
                Some(on_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: our hook.
        unsafe {
            let _ = UnhookWinEvent(self.0);
        }
    }
}
