//! The Windows key on its own opens Launchpad instead of Start, when chosen in Settings (off by default).
//!
//! A low-level keyboard hook (documented, nothing injected into another process) on its own thread watches the
//! key. Combinations such as Win+E or Win+D pass through untouched. When the key is released without another
//! key in between, the release is held back and sent again behind an unassigned "mask" key: Windows then sees
//! a combination and does not open Start, the way keyboard remappers do it. Ctrl+Esc still opens Start, and
//! windows of programs running as administrator keep the normal behaviour (the hook does not see their keys).
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Unassigned virtual key used as the mask.
const MASK: u16 = 0xE8;
/// Marks our own input, so the hook lets it through.
const OURS: usize = 0x5649_5452; // "VITR"
const WM_OPEN: u32 = WM_APP + 1;

static ON: AtomicBool = AtomicBool::new(false);
static THREAD: AtomicU32 = AtomicU32::new(0);

/// What the hook does with a key event.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Then {
    Pass,
    /// Hold back this release, mask it and open Launchpad.
    Launchpad,
}

/// Whether the Windows key is down and whether anything else was pressed meanwhile. Pure, for the tests.
#[derive(Default, Clone, Copy)]
pub struct Keys {
    win: bool,
    combo: bool,
}

impl Keys {
    pub fn key(&mut self, vk: u16, up: bool, on: bool) -> Then {
        let win = vk == VK_LWIN.0 || vk == VK_RWIN.0;
        if win && !up {
            // Auto-repeat while held keeps the state.
            if !self.win {
                (self.win, self.combo) = (true, false);
            }
            return Then::Pass;
        }
        if win {
            let alone = self.win && !self.combo;
            (self.win, self.combo) = (false, false);
            return if alone && on { Then::Launchpad } else { Then::Pass };
        }
        if self.win && !up {
            self.combo = true;
        }
        Then::Pass
    }
    /// A mouse button while the key is down also makes a combination.
    pub fn click(&mut self) {
        if self.win {
            self.combo = true;
        }
    }
}

thread_local!(static KEYS: Cell<Keys> = Cell::new(Keys::default()));

unsafe extern "system" fn keyboard(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: lParam of WH_KEYBOARD_LL is a KBDLLHOOKSTRUCT for HC_ACTION.
    unsafe {
        if code == HC_ACTION as i32 {
            let k = &*(l.0 as *const KBDLLHOOKSTRUCT);
            // Injected input (ours, or other tools') is never counted or held back.
            if !k.flags.contains(LLKHF_INJECTED) {
                let up = matches!(w.0 as u32, WM_KEYUP | WM_SYSKEYUP);
                let mut s = KEYS.get();
                let then = s.key(k.vkCode as u16, up, ON.load(Relaxed));
                KEYS.set(s);
                if then == Then::Launchpad {
                    let vk = VIRTUAL_KEY(k.vkCode as u16);
                    let ev = |vk: VIRTUAL_KEY, up: bool| INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: vk,
                                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                                dwExtraInfo: OURS,
                                ..Default::default()
                            },
                        },
                    };
                    let seq = [ev(VIRTUAL_KEY(MASK), false), ev(VIRTUAL_KEY(MASK), true), ev(vk, true)];
                    SendInput(&seq, size_of::<INPUT>() as i32);
                    let _ = PostThreadMessageW(THREAD.load(Relaxed), WM_OPEN, WPARAM(0), LPARAM(0));
                    return LRESULT(1);
                }
            }
        }
        CallNextHookEx(None, code, w, l)
    }
}

unsafe extern "system" fn mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && matches!(w.0 as u32, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN) {
        let mut s = KEYS.get();
        s.click();
        KEYS.set(s);
    }
    // SAFETY: passing the event on.
    unsafe { CallNextHookEx(None, code, w, l) }
}

fn refresh() {
    ON.store(ui::appearance::load().win_launchpad && !ui::appearance::safe_mode(), Relaxed);
}

/// Starts the watcher; it follows the setting by itself. Ends with `stop`.
pub fn start() {
    let _ = std::thread::Builder::new().name("windows-key".into()).spawn(|| {
        // SAFETY: hooks and timer belong to this thread and end with it.
        unsafe {
            THREAD.store(GetCurrentThreadId(), Relaxed);
            refresh();
            let inst = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
            let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), inst, 0);
            // Only needed to see Win+click; a failure leaves the keyboard part working.
            let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), inst, 0).ok();
            if kb.is_err() {
                platform_windows::log::write("windows key: hook unavailable");
                return;
            }
            // The setting is read again now and then: no window here to receive the change broadcast.
            SetTimer(None, 0, 1500, None);
            let mut m = MSG::default();
            while GetMessageW(&mut m, None, 0, 0).as_bool() {
                match m.message {
                    WM_TIMER => refresh(),
                    WM_OPEN => ui::appearance::launch("launchpad.exe", &["--show"]),
                    _ => {
                        DispatchMessageW(&m);
                    }
                }
            }
            if let Ok(h) = kb {
                let _ = UnhookWindowsHookEx(h);
            }
            if let Some(h) = ms {
                let _ = UnhookWindowsHookEx(h);
            }
        }
    });
}

pub fn stop() {
    let t = THREAD.load(Relaxed);
    if t != 0 {
        // SAFETY: plain message to our thread.
        unsafe {
            let _ = PostThreadMessageW(t, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const W: u16 = 0x5B; // VK_LWIN
    const E: u16 = 0x45;

    #[test]
    fn alone_opens_launchpad_combinations_pass() {
        let mut k = Keys::default();
        assert_eq!(k.key(W, false, true), Then::Pass);
        assert_eq!(k.key(W, false, true), Then::Pass); // auto-repeat
        assert_eq!(k.key(W, true, true), Then::Launchpad);
        // Win+E
        k.key(W, false, true);
        assert_eq!(k.key(E, false, true), Then::Pass);
        k.key(E, true, true);
        assert_eq!(k.key(W, true, true), Then::Pass);
        // Win+click
        k.key(W, false, true);
        k.click();
        assert_eq!(k.key(W, true, true), Then::Pass);
        // Off: Start as usual.
        k.key(W, false, false);
        assert_eq!(k.key(W, true, false), Then::Pass);
        // A release without its press (pressed before the hook started) is left alone.
        assert_eq!(Keys::default().key(W, true, true), Then::Pass);
        // Other keys alone never do anything.
        assert_eq!(Keys::default().key(E, true, true), Then::Pass);
    }
}
