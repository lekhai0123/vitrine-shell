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

/// Written to a sibling and renamed, so readers never see half a file.
pub fn save(a: &Appearance) -> std::io::Result<()> {
    let d = data_dir();
    std::fs::create_dir_all(&d)?;
    let tmp = d.join("appearance.tmp");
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

/// Finds a window by class name.
pub fn find(class: &str) -> Option<windows::Win32::Foundation::HWND> {
    let c = wide(class);
    // SAFETY: NUL-terminated class name.
    unsafe { windows::Win32::UI::WindowsAndMessaging::FindWindowW(PCWSTR(c.as_ptr()), None).ok() }
}
