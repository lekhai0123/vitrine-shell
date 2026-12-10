#![windows_subsystem = "windows"]
//! Installs Vitrine for the current user, without administrator rights, and removes it again.
//!
//! vitrine-setup                     install into %LOCALAPPDATA%\Programs\Vitrine
//! vitrine-setup --uninstall         remove it (what *Settings › Apps* runs)
//! options: --quiet (no questions)  --start (start Vitrine after a quiet install)  --dir PATH (another folder)  --no-register (no shortcut, no Apps entry; tests)
//!
//! Installing writes the programs, a Start menu shortcut and an entry under
//! HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Vitrine. Removing takes all of that away, and the
//! sign-in task if *Start with Windows* was on; the user's settings in %LOCALAPPDATA%\Vitrine are kept.
mod wizard;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::core::{HSTRING, Interface, PCWSTR};

/// The bundled programs; see build.rs and scripts/package.ps1.
const PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.bin"));
const VERSION: &str = env!("CARGO_PKG_VERSION");
const KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Vitrine";
const SELF_NAME: &str = "vitrine-setup.exe";

/// Files of the bundle: "VTP1", count, then (name length u16, name, size u32, bytes) each, little-endian.
fn files(b: &[u8]) -> Option<Vec<(String, &[u8])>> {
    let mut at = 8;
    if b.get(..4)? != b"VTP1" {
        return None;
    }
    let n = u32::from_le_bytes(b.get(4..8)?.try_into().ok()?) as usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let len = u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize;
        let name = std::str::from_utf8(b.get(at + 2..at + 2 + len)?).ok()?.to_string();
        at += 2 + len;
        let size = u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize;
        let data = b.get(at + 4..at + 4 + size)?;
        at += 4 + size;
        // Plain file names only: nothing may land outside the install folder.
        if name.is_empty() || name.contains(['\\', '/', ':']) || name.starts_with('.') {
            return None;
        }
        out.push((name, data));
    }
    (at == b.len()).then_some(out)
}

struct Opts {
    quiet: bool,
    /// After a quiet install, start Vitrine (an update made from Vitrine itself).
    start: bool,
    register: bool,
    dir: PathBuf,
}

fn failed(text: &str, o: &Opts) {
    if o.quiet {
        eprintln!("{text}");
    } else {
        wizard::show(&wizard::Page {
            instruction: "Setup could not finish",
            content: text,
            error: true,
            ..Default::default()
        });
    }
}

fn start_menu() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Microsoft\\Windows\\Start Menu\\Programs")
}

/// Ends a running Vitrine (the copy in `dir` or any other: they share their quit signal) and waits until the
/// files in `dir` can be replaced.
fn stop(dir: &Path, names: &[String]) {
    let exe = dir.join("vitrine.exe");
    if exe.exists() {
        let _ = Command::new(&exe).arg("--quit").status();
    }
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(8) {
        let busy = names.iter().map(|n| dir.join(n)).filter(|p| p.exists()).any(|p| {
            // Renaming a running program fails; renaming it back leaves everything as it was.
            let probe = p.with_extension("probe");
            let ok = std::fs::rename(&p, &probe).is_ok();
            if ok {
                let _ = std::fs::rename(&probe, &p);
            }
            !ok
        });
        if !busy {
            return;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// Retries for a while: `vitrine.exe --quit` starts short-lived helpers from the same folder, which hold their
/// files for a moment after it returns.
fn patiently(mut f: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
    let t = Instant::now();
    loop {
        match f() {
            Ok(()) => return Ok(()),
            Err(e) if t.elapsed() > Duration::from_secs(10) => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

fn shortcut(link: &Path, target: &Path, about: &str) -> windows::core::Result<()> {
    // SAFETY: COM initialised in main; strings live for the calls.
    unsafe {
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        l.SetPath(&HSTRING::from(target.as_os_str()))?;
        if let Some(d) = target.parent() {
            l.SetWorkingDirectory(&HSTRING::from(d.as_os_str()))?;
        }
        l.SetDescription(&HSTRING::from(about))?;
        l.cast::<IPersistFile>()?.Save(&HSTRING::from(link.as_os_str()), true)
    }
}

fn set_str(k: HKEY, name: &str, v: &str) -> windows::core::Result<()> {
    let w: Vec<u16> = v.encode_utf16().chain([0]).collect();
    // SAFETY: open key; the buffer is NUL-terminated and lives for the call.
    unsafe {
        RegSetValueExW(
            k,
            &HSTRING::from(name),
            None,
            REG_SZ,
            Some(std::slice::from_raw_parts(w.as_ptr().cast(), w.len() * 2)),
        )
        .ok()
    }
}
fn set_dword(k: HKEY, name: &str, v: u32) -> windows::core::Result<()> {
    // SAFETY: as above.
    unsafe { RegSetValueExW(k, &HSTRING::from(name), None, REG_DWORD, Some(&v.to_le_bytes())).ok() }
}

/// The entry in *Settings › Apps*, for this user only.
fn register(dir: &Path, bytes: u64) -> windows::core::Result<()> {
    let mut k = HKEY::default();
    // SAFETY: out parameter; the key is closed below.
    unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(KEY),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut k,
            None,
        )
        .ok()?;
    }
    let setup = dir.join(SELF_NAME);
    let r = (|| {
        set_str(k, "DisplayName", "Vitrine")?;
        set_str(k, "DisplayVersion", VERSION)?;
        set_str(k, "Publisher", "Vitrine contributors")?;
        set_str(k, "InstallLocation", &dir.to_string_lossy())?;
        set_str(k, "DisplayIcon", &dir.join("vitrine.exe").to_string_lossy())?;
        set_str(k, "UninstallString", &format!("\"{}\" --uninstall", setup.display()))?;
        set_str(k, "QuietUninstallString", &format!("\"{}\" --uninstall --quiet", setup.display()))?;
        set_str(k, "URLInfoAbout", "https://github.com/lekhai0123/vitrine-shell")?;
        set_dword(k, "NoModify", 1)?;
        set_dword(k, "NoRepair", 1)?;
        set_dword(k, "EstimatedSize", (bytes / 1024) as u32)
    })();
    // SAFETY: opened above.
    unsafe {
        let _ = RegCloseKey(k);
    }
    r
}

fn install(o: &Opts) -> Result<(), String> {
    let Some(list) = files(PAYLOAD).filter(|l| !l.is_empty()) else {
        return Err("This setup carries no programs. Build it with scripts\\package.ps1.".into());
    };
    let mut start = false;
    if !o.quiet {
        let content = format!(
            "A Dock, a menu bar, Search, Launchpad and Files for Windows, in the spirit of macOS. It runs beside \
             the Windows shell and can be removed at any time.\n\nInstalled for your account only, in:\n{}",
            o.dir.display()
        );
        let (go, tick) = wizard::show(&wizard::Page {
            instruction: &format!("Install Vitrine {VERSION}"),
            content: &content,
            primary: Some("Install"),
            check: Some("Start Vitrine when setup is done"),
            details: Some(
                "Programs: Vitrine, menu bar, Dock, Search, Launchpad, Files, Overview and Settings.\n\
                 Start menu: \"Vitrine\" and \"Vitrine Settings\".\n\
                 Settings › Apps: an entry to remove it again.\n\
                 No administrator rights, nothing for other users, Explorer is not changed. \
                 Your settings are kept in %LOCALAPPDATA%\\Vitrine.",
            ),
            footer: Some(
                "Free and open source (MIT or Apache-2.0) · \
                 <a href=\"https://github.com/lekhai0123/vitrine-shell\">github.com/lekhai0123/vitrine-shell</a>",
            ),
            ..Default::default()
        });
        if !go {
            return Ok(());
        }
        start = tick;
    }
    let (dir, register) = (o.dir.clone(), o.register);
    let job = move |report: &dyn Fn(f32, &str)| put(&dir, register, &list, report);
    if o.quiet {
        job(&|_, _| {})?;
        if o.start {
            let _ = Command::new(o.dir.join("vitrine.exe")).spawn();
        }
        return Ok(());
    }
    wizard::progress("Installing Vitrine", job)?;
    wizard::show(&wizard::Page {
        instruction: "Vitrine is installed",
        content: "It is in the Start menu. Quit it from the menu bar or with Ctrl+Alt+Shift+Backspace, and remove it in \
                  Settings › Apps whenever you like.",
        ..Default::default()
    });
    if start {
        let _ = Command::new(o.dir.join("vitrine.exe")).spawn();
    }
    Ok(())
}

/// Writes the programs, the uninstaller, the Start menu entries and the Apps entry, reporting progress.
fn put(dir: &Path, register_it: bool, list: &[(String, &[u8])], report: &dyn Fn(f32, &str)) -> Result<(), String> {
    // Shortcuts are COM objects; this runs on its own thread.
    let _com = platform_windows::ComApartment::new(COINIT_APARTMENTTHREADED);
    let names: Vec<String> = list.iter().map(|(n, _)| n.clone()).collect();
    report(0.02, "Closing Vitrine if it is running…");
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    stop(dir, &names);
    let total: u64 = list.iter().map(|(_, d)| d.len() as u64).sum::<u64>().max(1);
    let mut bytes = 0u64;
    for (name, data) in list {
        report(0.05 + 0.85 * bytes as f32 / total as f32, &format!("Copying {name}"));
        let to = dir.join(name);
        // Written beside the target first, so a failure never leaves half a program behind.
        let part = to.with_extension("part");
        patiently(|| std::fs::write(&part, data).and_then(|()| std::fs::rename(&part, &to))).map_err(|e| {
            let _ = std::fs::remove_file(&part);
            format!("{name}: {e}")
        })?;
        bytes += data.len() as u64;
    }
    // A copy of the installer stays as the uninstaller.
    report(0.92, "Adding the uninstaller…");
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let setup = dir.join(SELF_NAME);
    if !same(&me, &setup) {
        std::fs::copy(&me, &setup).map_err(|e| format!("{SELF_NAME}: {e}"))?;
    }
    if register_it {
        report(0.96, "Adding Vitrine to the Start menu…");
        let menu = start_menu();
        shortcut(&menu.join("Vitrine.lnk"), &dir.join("vitrine.exe"), "Dock, menu bar, Search, Launchpad and Files")
            .map_err(|e| format!("Start menu shortcut: {e}"))?;
        shortcut(&menu.join("Vitrine Settings.lnk"), &dir.join("settings.exe"), "Settings of Vitrine")
            .map_err(|e| format!("Start menu shortcut: {e}"))?;
        register(dir, bytes).map_err(|e| format!("Apps entry: {e}"))?;
    }
    report(1.0, "Done");
    Ok(())
}

fn same(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

fn uninstall(o: &Opts, from_temp: bool) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    // A running program cannot delete itself: a copy in the temporary folder does the work.
    if !from_temp && me.parent().is_some_and(|p| same(p, &o.dir)) {
        let tmp = std::env::temp_dir().join(format!("vitrine-uninstall-{}.exe", std::process::id()));
        std::fs::copy(&me, &tmp).map_err(|e| e.to_string())?;
        let mut c = Command::new(&tmp);
        c.args(["--uninstall", "--from-temp", "--dir"]).arg(&o.dir);
        if o.quiet {
            c.arg("--quiet");
        }
        if !o.register {
            c.arg("--no-register");
        }
        c.spawn().map_err(|e| e.to_string())?;
        return Ok(());
    }
    if !o.quiet {
        let (go, _) = wizard::show(&wizard::Page {
            instruction: "Remove Vitrine?",
            content: "Vitrine closes, and Windows' own taskbar comes back if it was hidden. Your settings stay in \
                      %LOCALAPPDATA%\\Vitrine, in case you return.",
            primary: Some("Remove"),
            ..Default::default()
        });
        if !go {
            return Ok(());
        }
    }
    let (dir, register_it, me2) = (o.dir.clone(), o.register, me.clone());
    let job = move |report: &dyn Fn(f32, &str)| take_away(&dir, register_it, from_temp, &me2, report);
    if o.quiet {
        return job(&|_, _| {});
    }
    wizard::progress("Removing Vitrine", job)?;
    wizard::show(&wizard::Page {
        instruction: "Vitrine is removed",
        content: "Your settings are still in %LOCALAPPDATA%\\Vitrine; delete that folder to forget them too.",
        ..Default::default()
    });
    Ok(())
}

fn take_away(
    dir: &Path,
    register_it: bool,
    from_temp: bool,
    me: &Path,
    report: &dyn Fn(f32, &str),
) -> Result<(), String> {
    let o = Opts { quiet: true, start: false, register: register_it, dir: dir.to_path_buf() };
    // Every program of the bundle, plus the uninstaller; nothing else in the folder is touched.
    let mut names: Vec<String> = files(PAYLOAD).unwrap_or_default().into_iter().map(|(n, _)| n).collect();
    names.push(SELF_NAME.into());
    // Start with Windows off: the sign-in task or the Startup shortcut goes.
    report(0.1, "Turning off Start with Windows…");
    let settings = o.dir.join("settings.exe");
    if o.register && settings.exists() {
        let _ = Command::new(&settings).arg("--startup-off").status();
        let _ = Command::new(&settings).arg("--default-files-off").status();
    }
    report(0.25, "Closing Vitrine…");
    stop(&o.dir, &names);
    if o.register {
        report(0.45, "Removing the Start menu and Apps entries…");
        let menu = start_menu();
        let _ = std::fs::remove_file(menu.join("Vitrine.lnk"));
        let _ = std::fs::remove_file(menu.join("Vitrine Settings.lnk"));
        // SAFETY: plain call; a missing key is fine.
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(KEY));
        }
    }
    report(0.6, "Removing the programs…");
    let mut left = vec![];
    for n in &names {
        let p = o.dir.join(n);
        if p.exists() && patiently(|| std::fs::remove_file(&p)).is_err() {
            left.push(n.clone());
        }
    }
    // Only an empty folder is removed.
    let _ = std::fs::remove_dir(&o.dir);
    if from_temp {
        // This temporary copy goes a moment after it ends.
        use std::os::windows::process::CommandExt;
        let _ = Command::new("cmd")
            .args(["/c", "ping", "-n", "3", "127.0.0.1", ">nul", "&", "del", "/q"])
            .arg(me)
            .creation_flags(0x0800_0000)
            .spawn();
    }
    if left.is_empty() {
        report(1.0, "Done");
        Ok(())
    } else {
        Err(format!("Still in use, not removed: {}", left.join(", ")))
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    let dir =
        args.iter().position(|a| a == "--dir").and_then(|i| args.get(i + 1)).map(PathBuf::from).unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Programs\\Vitrine")
        });
    let o = Opts { quiet: has("--quiet"), start: has("--start"), register: !has("--no-register"), dir };
    // SAFETY: process-wide setting, first thing; sharp text at any display scaling.
    unsafe {
        use windows::Win32::UI::HiDpi::*;
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let _com = platform_windows::ComApartment::new(COINIT_APARTMENTTHREADED);
    let r = if has("--uninstall") { uninstall(&o, has("--from-temp")) } else { install(&o) };
    if let Err(e) = r {
        failed(&e, &o);
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::files;
    fn pack(items: &[(&str, &[u8])]) -> Vec<u8> {
        let mut b = b"VTP1".to_vec();
        b.extend((items.len() as u32).to_le_bytes());
        for (n, d) in items {
            b.extend((n.len() as u16).to_le_bytes());
            b.extend(n.as_bytes());
            b.extend((d.len() as u32).to_le_bytes());
            b.extend(*d);
        }
        b
    }
    #[test]
    fn bundle_round_trip_and_safety() {
        let b = pack(&[("vitrine.exe", b"abc"), ("dock.exe", b"")]);
        let f = files(&b).unwrap();
        assert_eq!(f.len(), 2);
        assert_eq!((f[0].0.as_str(), f[0].1), ("vitrine.exe", &b"abc"[..]));
        assert!(files(&pack(&[("..\\evil.exe", b"x")])).is_none());
        assert!(files(&pack(&[("c:evil.exe", b"x")])).is_none());
        assert!(files(&b[..b.len() - 1]).is_none());
        assert!(files(b"").is_none());
    }
}
