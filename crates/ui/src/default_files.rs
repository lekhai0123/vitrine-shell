//! Vitrine's Files as the default file manager, for this user only (HKCU), on request and fully reversible:
//! folders and drives opened from the desktop and from other programs, Win+E and This PC open in Files.
//!
//! What stays Windows': the Open and Save dialogs inside programs, folders a program opens through Explorer
//! directly ("Show in folder" in some browsers), and special places such as Control Panel or the Recycle Bin.
//! Files hands a folder it cannot open to Explorer (`--from-shell`).
use std::path::Path;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
use windows::core::{HSTRING, PCWSTR};

/// Our verb's name under Directory\shell and Drive\shell.
const VERB: &str = "vitrine";
/// "File Explorer", which Win+E and This PC open.
const EXPLORER: &str = r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}";
const KINDS: [&str; 2] = [r"Software\Classes\Directory\shell", r"Software\Classes\Drive\shell"];

/// The command a folder is opened with. Windows writes a drive as "C:\", whose backslash would escape the quote
/// after it in an argument list; Files takes the stray quote off (see `folder_argument`).
pub fn command(exe: &Path, folder: bool) -> String {
    let exe = exe.to_string_lossy();
    if folder { format!("\"{exe}\" --from-shell \"%1\"") } else { format!("\"{exe}\" --from-shell") }
}

/// A folder as the shell passed it: "C:\" comes through as `C:"`.
pub fn folder_argument(a: &str) -> String {
    let a = a.trim_end_matches('"');
    if a.len() == 2 && a.ends_with(':') { format!("{a}\\") } else { a.to_string() }
}

fn set(key: &str, name: Option<&str>, value: &str) -> windows::core::Result<()> {
    let mut k = HKEY::default();
    let (key, value) = (HSTRING::from(key), HSTRING::from(value));
    let name = name.map(HSTRING::from);
    // SAFETY: valid strings; the key is closed below.
    unsafe {
        RegCreateKeyExW(HKEY_CURRENT_USER, &key, None, None, REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut k, None)
            .ok()?;
        let bytes = std::slice::from_raw_parts(value.as_ptr().cast::<u8>(), (value.len() + 1) * 2);
        let r =
            RegSetValueExW(k, name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr())), None, REG_SZ, Some(bytes));
        let _ = RegCloseKey(k);
        r.ok()
    }
}

fn get(key: &str, name: Option<&str>) -> Option<String> {
    let (key, name) = (HSTRING::from(key), name.map(HSTRING::from));
    let mut buf = [0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: buffer and its size in bytes.
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr())),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        )
    };
    (r == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]))
}

/// Files is the default now (our verb is the folders' default).
pub fn active() -> bool {
    get(KINDS[0], None).as_deref() == Some(VERB)
}

/// Makes `exe` (vitrine-explorer.exe) the default file manager.
pub fn apply(exe: &Path) -> windows::core::Result<()> {
    for k in KINDS {
        set(&format!(r"{k}\{VERB}"), None, "Open in Vitrine Files")?;
        set(&format!(r"{k}\{VERB}\command"), None, &command(exe, true))?;
        set(k, None, VERB)?;
    }
    let open = format!(r"{EXPLORER}\shell\opennewwindow\command");
    set(&open, None, &command(exe, false))?;
    // An empty DelegateExecute makes Windows run the command instead of Explorer's own handler.
    set(&open, Some("DelegateExecute"), "")?;
    changed();
    Ok(())
}

/// Gives folders back to Explorer: only what `apply` wrote is removed.
pub fn remove() {
    // SAFETY: plain registry calls on our own keys.
    unsafe {
        for k in KINDS {
            if get(k, None).as_deref() == Some(VERB) {
                let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(k), PCWSTR::null());
            }
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(format!(r"{k}\{VERB}")));
        }
        let open = format!(r"{EXPLORER}\shell\opennewwindow\command");
        if get(&open, None).is_some_and(|c| c.to_lowercase().contains("vitrine-explorer.exe")) {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(EXPLORER));
        }
    }
    changed();
}

/// Brings the registry in line with the setting, for the copy that runs: its Files, if it exists.
pub fn sync(want: bool) {
    let exe = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("vitrine-explorer.exe")));
    match exe.filter(|e| want && e.exists()) {
        Some(e) => {
            let current = active() && get(&format!(r"{}\{VERB}\command", KINDS[0]), None) == Some(command(&e, true));
            if !current && let Err(err) = apply(&e) {
                platform_windows::log::write(&format!("default file manager: {err}"));
                remove();
            }
        }
        None if active() => remove(),
        None => {}
    }
}

fn changed() {
    // SAFETY: documented notification without items.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn commands_and_arguments() {
        let exe = Path::new(r"C:\Program Files\Vitrine\vitrine-explorer.exe");
        assert_eq!(command(exe, true), r#""C:\Program Files\Vitrine\vitrine-explorer.exe" --from-shell "%1""#);
        assert_eq!(command(exe, false), r#""C:\Program Files\Vitrine\vitrine-explorer.exe" --from-shell"#);
        // A drive: "C:\" arrives as C:" after the usual argument splitting.
        assert_eq!(folder_argument("C:\""), r"C:\");
        assert_eq!(folder_argument(r"D:\Ảnh chụp"), r"D:\Ảnh chụp");
    }
}
