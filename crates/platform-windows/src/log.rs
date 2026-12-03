//! One small log for all components: lifecycle, failures, panics and crashes. Local only, bounded, and never
//! about what the user does: no window titles, file names or search terms.
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::Diagnostics::Debug::{EXCEPTION_POINTERS, SetUnhandledExceptionFilter};
use windows::Win32::System::LibraryLoader::*;
use windows::core::PCWSTR;

/// Longer logs are moved to `vitrine.old.log` first.
const LIMIT: u64 = 256 << 10;

static TO: OnceLock<(&'static str, PathBuf)> = OnceLock::new();

/// Call first in `main`. Without it, `write` does nothing.
pub fn start(component: &'static str, dir: PathBuf) {
    let _ = std::fs::create_dir_all(&dir);
    if TO.set((component, dir.join("vitrine.log"))).is_err() {
        return;
    }
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        let at = p.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let what = p.payload();
        let what =
            what.downcast_ref::<&str>().copied().or(what.downcast_ref::<String>().map(String::as_str)).unwrap_or("?");
        write(&format!("panic at {at}: {what}"));
        before(p);
    }));
    // SAFETY: the filter only reads the record it is given.
    unsafe {
        SetUnhandledExceptionFilter(Some(crash));
    }
}

/// Milliseconds since this process was created.
pub fn since_start() -> f64 {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let (mut c, mut e, mut k, mut u) =
        (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: valid out pointers for our own process.
    unsafe {
        if GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u).is_err() {
            return 0.0;
        }
        let now = GetSystemTimePreciseAsFileTime();
        let v = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime)) as f64;
        (v(now) - v(c)) / 10_000.0
    }
}

/// With VITRINE_TIMING set: logs how long after process creation `what` happened. For finding where a
/// start spends its time; silent otherwise.
pub fn mark(what: &str) {
    static ON: OnceLock<bool> = OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("VITRINE_TIMING").is_some()) {
        write(&format!("timing {what} at {:.1} ms", since_start()));
    }
}

pub fn write(text: &str) {
    let Some((name, path)) = TO.get() else { return };
    if std::fs::metadata(path).is_ok_and(|m| m.len() > LIMIT) {
        // Another component may have just done it; losing that race is harmless.
        let _ = std::fs::rename(path, path.with_file_name("vitrine.old.log"));
    }
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        // One write per line, so lines of several processes do not mix.
        let _ = f.write_all(format!("{t} {name}[{}] {text}\n", std::process::id()).as_bytes());
    }
}

/// For `main`: logs an error and gives up.
pub fn fail(e: &dyn std::fmt::Display) -> ! {
    write(&format!("stopped: {e}"));
    eprintln!("{e}");
    std::process::exit(1)
}

/// Access violations and the like: code, module and offset are enough to find the line with the PDB.
unsafe extern "system" fn crash(p: *const EXCEPTION_POINTERS) -> i32 {
    // SAFETY: valid for the duration of the filter.
    unsafe {
        if let Some(r) = p.as_ref().and_then(|p| p.ExceptionRecord.as_ref()) {
            let (mut m, mut name) = (HMODULE::default(), [0u16; 260]);
            let at = r.ExceptionAddress as usize;
            let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
            let mut module = String::new();
            if GetModuleHandleExW(flags, PCWSTR(at as *const u16), &mut m).is_ok() {
                let n = GetModuleFileNameW(Some(m), &mut name) as usize;
                module = String::from_utf16_lossy(&name[..n.min(name.len())]);
            }
            let file = module.rsplit('\\').next().unwrap_or_default();
            write(&format!("crash {:#010x} in {file}+{:#x}", r.ExceptionCode.0, at.wrapping_sub(m.0 as usize)));
        }
    }
    // EXCEPTION_CONTINUE_SEARCH: Windows Error Reporting and the supervisor see it as before.
    0
}

#[cfg(test)]
mod tests {
    #[test]
    fn writes_and_rotates() {
        let d = std::env::temp_dir().join(format!("vitrine-log-{}", std::process::id()));
        super::write("before start: ignored");
        super::start("test", d.clone());
        super::write("one");
        let f = d.join("vitrine.log");
        let s = std::fs::read_to_string(&f).expect("log");
        assert!(s.ends_with(&format!("test[{}] one\n", std::process::id())), "{s}");
        assert_eq!(s.lines().count(), 1);
        std::fs::write(&f, vec![b'x'; super::LIMIT as usize + 1]).expect("fill");
        super::write("two");
        assert!(d.join("vitrine.old.log").exists());
        assert_eq!(std::fs::read_to_string(&f).expect("log").lines().count(), 1);
        let _ = std::fs::remove_dir_all(d);
    }
}
