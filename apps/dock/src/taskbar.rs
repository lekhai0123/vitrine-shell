//! Opt-in hiding of the native taskbar, using the documented auto-hide state plus hiding its window.
//! Explorer keeps running untouched. The state to return to is written down before anything changes, and
//! a guard process restores it when the dock ends in any way, so no crash can leave Windows without a taskbar.
use platform_windows::Handle;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

/// Explorer's taskbar. The menu bar may own a window of the same class (its copy of the notification icons),
/// so the one of explorer.exe is taken.
pub fn tray() -> Option<HWND> {
    let mut after: Option<HWND> = None;
    loop {
        // SAFETY: lookup only.
        let h = unsafe { FindWindowExW(None, after, w!("Shell_TrayWnd"), None) }.ok()?;
        let mut pid = 0;
        // SAFETY: plain query.
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        if crate::track::exe_of_pid(pid).ends_with("\\explorer.exe") {
            return Some(h);
        }
        after = Some(h);
    }
}

fn marker() -> PathBuf {
    ui::appearance::data_dir().join("taskbar.state")
}

/// The auto-hide state from before we changed it, if we did.
fn saved() -> Option<u32> {
    std::fs::read_to_string(marker()).ok().map(|s| s.trim().parse().unwrap_or(0))
}

fn data(t: HWND) -> APPBARDATA {
    APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: t, ..Default::default() }
}

fn set_state(t: HWND, s: u32) {
    let mut d = data(t);
    d.lParam = LPARAM(s as isize);
    // SAFETY: documented AppBar message.
    unsafe {
        SHAppBarMessage(ABM_SETSTATE, &mut d);
    }
}

/// Hides the taskbar. Does nothing unless the way back is secured first.
pub fn hide() -> bool {
    let Some(t) = tray() else { return false };
    // First the guard: a predecessor's guard may be restoring right now, and the state must be read after it.
    if !start_guard() {
        return false;
    }
    if saved().is_none() {
        // SAFETY: documented AppBar query.
        let s = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data(t)) } as u32;
        if std::fs::write(marker(), s.to_string()).is_err() {
            return false;
        }
    }
    set_state(t, saved().unwrap_or(0) | ABS_AUTOHIDE);
    conceal(t);
    true
}

/// Hides the window again, after Explorer showed it.
pub fn conceal(t: HWND) {
    // SAFETY: asynchronous, so a busy Explorer cannot block us.
    unsafe {
        let _ = ShowWindowAsync(t, SW_HIDE);
    }
}

/// Shows the hidden taskbar for a while, as it was before, so its notification area can be used.
pub fn peek(on: bool) {
    let (Some(t), Some(s)) = (tray(), saved()) else { return };
    if on {
        set_state(t, s);
        // SAFETY: asynchronous, as in conceal.
        unsafe {
            let _ = ShowWindowAsync(t, SW_SHOWNA);
        }
    } else {
        set_state(t, s | ABS_AUTOHIDE);
        conceal(t);
    }
}

/// Whether the pointer or the focus is with the taskbar or one of Explorer's pop-ups (tray menus, flyouts).
pub fn in_use() -> bool {
    let Some(t) = tray() else { return false };
    // SAFETY: plain queries.
    unsafe {
        let (mut p, mut r) = (POINT::default(), RECT::default());
        let _ = GetCursorPos(&mut p);
        let _ = GetWindowRect(t, &mut r);
        if (r.left..r.right).contains(&p.x) && (r.top..r.bottom).contains(&p.y) {
            return true;
        }
        // A menu of a tray icon (any program's) or the overflow of hidden icons is open.
        let f = GetForegroundWindow();
        let mut c = [0u16; 64];
        let n = GetClassNameW(f, &mut c) as usize;
        let class = String::from_utf16_lossy(&c[..n.min(c.len())]);
        matches!(class.as_str(), "#32768" | "NotifyIconOverflowWindow" | "TopLevelWindowForOverflowXamlIsland")
    }
}

/// Puts the taskbar back as it was; safe to call at any time.
pub fn restore() {
    let Some(s) = saved() else { return };
    let Some(t) = tray() else { return };
    // SAFETY: as in conceal.
    unsafe {
        let _ = ShowWindowAsync(t, SW_SHOWNA);
    }
    set_state(t, s);
    let _ = std::fs::remove_file(marker());
}

fn start_guard() -> bool {
    thread_local!(static GUARD: std::cell::RefCell<Option<std::process::Child>> = const { std::cell::RefCell::new(None) });
    GUARD.with_borrow_mut(|g| {
        if g.as_mut().is_some_and(|c| c.try_wait().is_ok_and(|s| s.is_none())) {
            return true;
        }
        // The guard of a crashed predecessor may be about to restore; let it finish first.
        // SAFETY: own mutex.
        unsafe {
            if let Ok(m) = CreateMutexW(None, false, w!("Local\\VitrineTaskbarGuard")) {
                let m = Handle(m);
                let r = WaitForSingleObject(m.0, 3000);
                if r == WAIT_OBJECT_0 || r == WAIT_ABANDONED {
                    let _ = ReleaseMutex(m.0);
                }
            }
        }
        let me = std::process::id();
        // SAFETY: own event; the guard sets it once it holds the guard mutex.
        let ready = unsafe { CreateEventW(None, true, false, &HSTRING::from(format!("Local\\VitrineGuardReady{me}"))) };
        *g = std::env::current_exe()
            .and_then(|e| std::process::Command::new(e).args(["--guard", &me.to_string()]).spawn())
            .ok();
        let Ok(ready) = ready else { return false };
        let ready = Handle(ready);
        // SAFETY: waits on our own event.
        g.is_some() && unsafe { WaitForSingleObject(ready.0, 5000) } == WAIT_OBJECT_0
    })
}

/// Body of the guard process: waits for the dock to end, then restores.
pub fn guard(pid: u32) {
    // SAFETY: handles closed by RAII; waits only.
    unsafe {
        let Ok(m) = CreateMutexW(None, false, w!("Local\\VitrineTaskbarGuard")) else { return };
        let m = Handle(m);
        WaitForSingleObject(m.0, 3000);
        if let Ok(e) = OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(format!("Local\\VitrineGuardReady{pid}"))) {
            let e = Handle(e);
            let _ = SetEvent(e.0);
        }
        if let Ok(p) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let p = Handle(p);
            WaitForSingleObject(p.0, INFINITE);
        }
        // Explorer may be restarting at the same moment.
        let t = Instant::now();
        while saved().is_some() && t.elapsed() < Duration::from_secs(60) {
            restore();
            if saved().is_some() {
                std::thread::sleep(Duration::from_millis(300));
            }
        }
        let _ = ReleaseMutex(m.0);
    }
}
