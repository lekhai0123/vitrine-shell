//! Directory crawl at background priority plus change notifications. Reparse points are listed but
//! never followed, so junction loops cannot occur.
use crate::index::{Builder, ROOT};
use platform_windows::wide;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::*};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::CancelIoEx;
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END,
};
use windows::core::PCWSTR;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Scope {
    pub roots: Vec<PathBuf>,
    /// Directory names that are listed but not entered, compared case-insensitively.
    pub exclude_names: Vec<String>,
    pub max_entries: usize,
}

impl Default for Scope {
    fn default() -> Self {
        Self {
            roots: default_roots(),
            exclude_names: [
                "$RECYCLE.BIN",
                "System Volume Information",
                ".git",
                "node_modules",
                "__pycache__",
                ".venv",
                ".toolchain",
            ]
            .map(String::from)
            .to_vec(),
            max_entries: 4_000_000,
        }
    }
}

/// Fixed drives minus what Windows Search already covers (profiles) and OS directories.
pub fn default_roots() -> Vec<PathBuf> {
    let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let skip = ["windows", "users", "programdata", "program files", "program files (x86)", "recovery", "perflogs"];
    let mut out = vec![];
    for l in 'A'..='Z' {
        let root = format!("{l}:\\");
        let w = wide(&root);
        // SAFETY: NUL-terminated root path.
        if unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) } != 3 {
            continue;
        }
        if !root.starts_with(&sys) {
            out.push(root.into());
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&root) else { continue };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_lowercase();
            let plain = e.file_type().is_ok_and(|t| t.is_dir() && !t.is_symlink());
            if plain && !n.starts_with('$') && !skip.contains(&n.as_str()) && n != "system volume information" {
                out.push(e.path());
            }
        }
    }
    out
}

/// Lowers CPU, I/O and memory priority of the current thread while alive.
struct Background;
impl Background {
    fn enter() -> Self {
        // SAFETY: affects the calling thread only.
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
        }
        Self
    }
}
impl Drop for Background {
    fn drop(&mut self) {
        // SAFETY: pairs with enter on the same thread.
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END);
        }
    }
}

/// `None` when stopped. Unreadable directories are skipped and counted.
pub fn crawl(scope: &Scope, throttled: bool, stop: &AtomicBool) -> Option<(Builder, usize)> {
    let _bg = throttled.then(Background::enter);
    let ex: Vec<String> = scope.exclude_names.iter().map(|s| s.to_lowercase()).collect();
    let (mut b, mut denied) = (Builder::default(), 0);
    for root in &scope.roots {
        let Some(id) = b.push(&root.to_string_lossy(), ROOT, true) else { break };
        let mut todo = vec![(root.clone(), id)];
        while let Some((dir, pid)) = todo.pop() {
            if stop.load(Relaxed) {
                return None;
            }
            let Ok(rd) = std::fs::read_dir(&dir) else {
                denied += 1;
                continue;
            };
            for e in rd.flatten() {
                if b.len() >= scope.max_entries {
                    return Some((b, denied));
                }
                let name = e.file_name();
                let Ok(t) = e.file_type() else { continue };
                let shown = name.to_string_lossy();
                // Names that are not valid UTF-16 cannot be round-tripped; the lossy form is still listed.
                let Some(i) = b.push(&shown, pid, t.is_dir()) else { return Some((b, denied)) };
                if t.is_dir() && !t.is_symlink() && !ex.contains(&shown.to_lowercase()) {
                    todo.push((e.path(), i));
                }
            }
        }
    }
    Some((b, denied))
}

pub enum Change {
    Added(PathBuf),
    /// Buffer overflow or handle failure: the delta is incomplete, rebuild.
    Lost,
}

struct SendHandle(HANDLE);
// SAFETY: kernel handles may be used from any thread.
unsafe impl Send for SendHandle {}
unsafe impl Sync for SendHandle {}

/// One blocked thread per root; no polling.
pub struct Watcher {
    stop: Arc<AtomicBool>,
    threads: Vec<(Arc<SendHandle>, std::thread::JoinHandle<()>)>,
}

impl Watcher {
    pub fn start(roots: &[PathBuf], exclude: &[String], f: impl Fn(Change) + Send + Sync + 'static) -> Self {
        let (stop, f) = (Arc::new(AtomicBool::new(false)), Arc::new(f));
        let ex: Arc<Vec<String>> = Arc::new(exclude.iter().map(|s| s.to_lowercase()).collect());
        let mut threads = vec![];
        for r in roots {
            let w = wide(&r.to_string_lossy());
            // SAFETY: handle closed after the thread is joined.
            let Ok(h) = (unsafe {
                CreateFileW(
                    PCWSTR(w.as_ptr()),
                    FILE_LIST_DIRECTORY.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS,
                    None,
                )
            }) else {
                continue;
            };
            let h = Arc::new(SendHandle(h));
            let (h2, stop, f, ex, root) = (h.clone(), stop.clone(), f.clone(), ex.clone(), r.clone());
            let t = std::thread::Builder::new()
                .name("index-watch".into())
                .stack_size(128 << 10)
                .spawn(move || watch(&h2, &root, &ex, &stop, &*f));
            match t {
                Ok(t) => threads.push((h, t)),
                // SAFETY: never shared.
                Err(_) => unsafe {
                    let _ = CloseHandle(h.0);
                },
            }
        }
        Self { stop, threads }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Release);
        for (h, t) in self.threads.drain(..) {
            // The thread may be between two calls, so cancel until it is gone.
            while !t.is_finished() {
                // SAFETY: handle stays open until the thread has ended.
                unsafe {
                    let _ = CancelIoEx(h.0, None);
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let _ = t.join();
            // SAFETY: last user gone.
            unsafe {
                let _ = CloseHandle(h.0);
            }
        }
    }
}

fn watch(h: &SendHandle, root: &Path, ex: &[String], stop: &AtomicBool, f: &dyn Fn(Change)) {
    let mut buf = vec![0u64; 8192];
    while !stop.load(Acquire) {
        let mut n = 0;
        // SAFETY: 64 KiB aligned buffer, synchronous call.
        let r = unsafe {
            ReadDirectoryChangesW(
                h.0,
                buf.as_mut_ptr().cast(),
                65536,
                true,
                FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME,
                Some(&mut n),
                None,
                None,
            )
        };
        if stop.load(Acquire) {
            return;
        }
        if r.is_err() {
            f(Change::Lost);
            return;
        }
        if n == 0 {
            f(Change::Lost);
            continue;
        }
        let mut at = 0usize;
        loop {
            // SAFETY: records are chained inside the n valid bytes.
            let (next, action, name) = unsafe {
                let p = buf.as_ptr().cast::<u8>().add(at).cast::<FILE_NOTIFY_INFORMATION>();
                let len = (*p).FileNameLength as usize / 2;
                let s = std::slice::from_raw_parts((&raw const (*p).FileName).cast::<u16>(), len);
                ((*p).NextEntryOffset, (*p).Action, String::from_utf16_lossy(s))
            };
            let added = action == FILE_ACTION_ADDED || action == FILE_ACTION_RENAMED_NEW_NAME;
            let parents = name.rsplit_once('\\').map_or("", |x| x.0).to_lowercase();
            if added && !parents.split('\\').any(|c| ex.iter().any(|e| e == c)) {
                f(Change::Added(root.join(name)));
            }
            if next == 0 {
                break;
            }
            at += next as usize;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Index;
    use crate::score::Query;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    fn tmp(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vitrine-crawl-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn crawl_respects_exclusions_and_links() {
        let d = tmp("ex");
        std::fs::create_dir_all(d.join("node_modules/deep")).unwrap();
        std::fs::write(d.join("node_modules/deep/hidden.txt"), "").unwrap();
        std::fs::create_dir_all(d.join("a/b")).unwrap();
        std::fs::write(d.join("a/b/Tìm thấy.txt"), "").unwrap();
        // Junction back to the root: would loop forever if followed.
        let ok = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(d.join("loop"))
            .arg(&d)
            .output()
            .is_ok_and(|o| o.status.success());
        assert!(ok, "junction creation needs no privilege");
        let scope = Scope { roots: vec![d.clone()], ..Scope { roots: vec![], ..Default::default() } };
        let (b, denied) = crawl(&scope, false, &AtomicBool::new(false)).unwrap();
        // root, node_modules, a, loop, b, file
        assert_eq!((b.len(), denied), (6, 0));
        let f = d.join("i.bin");
        b.write(&f).unwrap();
        let i = Index::open(&f).unwrap();
        let hit = i.search(&Query::new("tim thay"), 5, &|| false);
        assert_eq!(i.path(hit[0].id), d.join("a").join("b").join("Tìm thấy.txt"));
        assert!(i.search(&Query::new("hidden"), 5, &|| false).is_empty());
        drop(i);
        std::fs::remove_dir(d.join("loop")).unwrap();
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn watcher_reports_and_stops() {
        let d = tmp("watch");
        let (tx, rx) = channel();
        let tx = std::sync::Mutex::new(tx);
        let w = Watcher::start(std::slice::from_ref(&d), &["skip".into()], move |c| {
            if let Change::Added(p) = c {
                let _ = tx.lock().unwrap().send(p);
            }
        });
        std::thread::sleep(Duration::from_millis(100));
        std::fs::create_dir(d.join("skip")).unwrap();
        std::fs::write(d.join("skip/no.txt"), "").unwrap();
        std::fs::write(d.join("mới.txt"), "").unwrap();
        std::fs::rename(d.join("mới.txt"), d.join("đổi tên.txt")).unwrap();
        let mut got = vec![];
        while let Ok(p) = rx.recv_timeout(Duration::from_millis(800)) {
            got.push(p);
        }
        assert_eq!(got, [d.join("skip"), d.join("mới.txt"), d.join("đổi tên.txt")]);
        let t = std::time::Instant::now();
        drop(w);
        assert!(t.elapsed() < Duration::from_secs(1));
        std::fs::remove_dir_all(d).unwrap();
    }
}
