//! Shared appearance file and change broadcast. Every app reloads when the Settings app saves.
use platform_windows::wide;
use std::path::PathBuf;
use std::sync::OnceLock;
use theme::{Appearance, Preset};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, HWND_BROADCAST, PostMessageW, RegisterWindowMessageW,
};
use windows::core::{PCWSTR, w};

/// %LOCALAPPDATA%\Vitrine, or VITRINE_DATA for tests and portable use.
pub fn data_dir() -> PathBuf {
    match std::env::var_os("VITRINE_DATA") {
        Some(d) => d.into(),
        None => PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_else(|| ".".into())).join("Vitrine"),
    }
}

/// `--safe` on the command line or in the environment: opaque, no capture.
pub fn safe_mode() -> bool {
    static S: OnceLock<bool> = OnceLock::new();
    *S.get_or_init(|| std::env::var_os("VITRINE_SAFE").is_some() || std::env::args().any(|a| a == "--safe"))
}

pub fn load() -> Appearance {
    let read = std::fs::read(data_dir().join("appearance.json"));
    let mut a: Appearance = read.ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if safe_mode() {
        a.preset = Preset::NoEffects;
    }
    a.sanitized()
}

/// Changes some settings: the file is read, changed and written under one lock, so two programs changing
/// different settings at the same time both keep their change.
pub fn update(f: impl FnOnce(&mut Appearance)) -> std::io::Result<Appearance> {
    use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
    // SAFETY: own named mutex, released on every path.
    let m = unsafe { CreateMutexW(None, false, w!("Local\\VitrineAppearance")) }.ok();
    if let Some(m) = m {
        // SAFETY: waits on our own mutex; a holder that died leaves it abandoned, which still grants it.
        unsafe { WaitForSingleObject(m, 2000) };
    }
    let mut a = load();
    f(&mut a);
    let a = a.sanitized();
    let r = save(&a);
    if let Some(m) = m {
        // SAFETY: as above.
        unsafe {
            let _ = ReleaseMutex(m);
            let _ = windows::Win32::Foundation::CloseHandle(m);
        }
    }
    r.map(|()| a)
}

/// Written to a sibling and renamed, so readers never see half a file. Prefer `update`.
pub fn save(a: &Appearance) -> std::io::Result<()> {
    let d = data_dir();
    std::fs::create_dir_all(&d)?;
    let tmp = d.join(format!("appearance.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(a)?)?;
    std::fs::rename(tmp, d.join("appearance.json"))?;
    announce();
    Ok(())
}

/// Tells every component to read the appearance again.
pub fn announce() {
    // SAFETY: registered message without pointers.
    unsafe {
        let _ = PostMessageW(Some(HWND_BROADCAST), changed(), WPARAM(0), LPARAM(0));
    }
}

/// Window message announcing a new appearance.
pub fn changed() -> u32 {
    static M: OnceLock<u32> = OnceLock::new();
    // SAFETY: literal name.
    *M.get_or_init(|| unsafe { RegisterWindowMessageW(w!("VitrineAppearanceChanged")) })
}

/// Starts a sibling executable of the current one.
pub fn launch(exe: &str, args: &[&str]) {
    // The click that led here allows us to set the foreground; pass that on, or the new window opens behind.
    // SAFETY: no pointers; refused harmlessly when we hold no such right.
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    if let Ok(p) = std::env::current_exe() {
        let _ = std::process::Command::new(p.with_file_name(exe)).args(args).spawn();
    }
}

/// Sent to the resident Launchpad: shows it, or hides it when it is on screen.
pub const LAUNCHPAD_TOGGLE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 4;
/// Sent to the resident Launchpad: ends it.
pub const LAUNCHPAD_EXIT: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 5;

/// Opens or closes Launchpad. A running one gets a message, which is instant; otherwise it is started.
pub fn launchpad() {
    match find("VitrineLaunchpad") {
        Some(h) => {
            // SAFETY: plain queries and a posted message; the foreground right we hold is passed on.
            unsafe {
                let mut pid = 0;
                windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(h, Some(&mut pid));
                let _ = AllowSetForegroundWindow(pid);
                let _ = PostMessageW(Some(h), LAUNCHPAD_TOGGLE, WPARAM(0), LPARAM(0));
            }
        }
        None => launch("launchpad.exe", &["--show"]),
    }
}

/// Finds a window by class name.
pub fn find(class: &str) -> Option<windows::Win32::Foundation::HWND> {
    let c = wide(class);
    // SAFETY: NUL-terminated class name.
    unsafe { windows::Win32::UI::WindowsAndMessaging::FindWindowW(PCWSTR(c.as_ptr()), None).ok() }
}

#[cfg(test)]
mod tests {
    #[test]
    fn concurrent_updates_keep_both() {
        let d = std::env::temp_dir().join(format!("vitrine-ap-{}", std::process::id()));
        // SAFETY: this test is the only user of the variable in this crate.
        unsafe { std::env::set_var("VITRINE_DATA", &d) };
        let a = std::thread::spawn(|| (0..40).for_each(|i| drop(super::update(|a| a.radius = 10.0 + i as f32 * 0.1))));
        let b = std::thread::spawn(|| (0..40).for_each(|i| drop(super::update(|a| a.dock_size = 40.0 + i as f32))));
        let _ = (a.join(), b.join());
        let r = super::load();
        assert!((r.radius - 13.9).abs() < 1e-3 && (r.dock_size - 79.0).abs() < 1e-3, "{} {}", r.radius, r.dock_size);
        let _ = std::fs::remove_dir_all(d);
    }
}
