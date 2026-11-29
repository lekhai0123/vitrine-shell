//! Things a hot corner or shortcut can do.
use crate::appearance::launch;
use theme::Corner;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::UI::Shell::{IShellDispatch4, Shell};

pub fn run(c: Corner) {
    match c {
        Corner::None => {}
        Corner::Overview => launch("overview.exe", &["--show"]),
        Corner::AppWindows => launch("overview.exe", &["--show", "--app"]),
        Corner::Launchpad => launch("launchpad.exe", &["--show"]),
        Corner::Search => launch("search.exe", &["--show"]),
        Corner::Desktop => show_desktop(),
        // SAFETY: documented call.
        Corner::Lock => unsafe {
            let _ = windows::Win32::System::Shutdown::LockWorkStation();
        },
    }
}

/// Toggles "show desktop" through the shell's own automation object. COM must be up on this thread.
pub fn show_desktop() {
    // SAFETY: documented automation object.
    unsafe {
        if let Ok(s) = CoCreateInstance::<_, IShellDispatch4>(&Shell, None, CLSCTX_ALL) {
            let _ = s.ToggleDesktop();
        }
    }
}
