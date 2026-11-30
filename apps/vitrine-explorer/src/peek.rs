//! Quick Look content that is not a thumbnail: the start of text files and the size of folders.
use crate::work::Wake;
use file_system::{enumerate, extended};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const MAX: usize = 64 << 10;
pub const LINES: usize = 40;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Peek {
    pub path: PathBuf,
    /// Lines of a text file.
    pub text: Option<Vec<String>>,
    /// Bytes, files and folders below a folder, and whether counting has finished.
    pub folder: Option<(u64, u64, u64, bool)>,
    /// Bytes and items found last time, until the new count is done.
    pub known: Option<(u64, u64)>,
}

/// Folder sizes from earlier counts, so a slow disk shows a figure at once. On this computer only.
#[derive(Default, Serialize, Deserialize)]
struct Known(HashMap<String, (u64, u64, u64)>);

const REMEMBER: usize = 400;

fn file() -> PathBuf {
    ui::appearance::data_dir().join("sizes.json")
}
fn key(p: &Path) -> String {
    p.to_string_lossy().to_lowercase()
}

impl Known {
    fn load() -> Self {
        std::fs::read(file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    fn get(&self, p: &Path) -> Option<(u64, u64)> {
        self.0.get(&key(p)).map(|x| (x.0, x.1))
    }
    fn put(&mut self, p: &Path, bytes: u64, items: u64, now: u64) {
        // Small folders are counted faster than a file is read.
        if items < 2000 {
            return;
        }
        self.0.insert(key(p), (bytes, items, now));
        while self.0.len() > REMEMBER {
            let Some(k) = self.0.iter().min_by_key(|x| x.1.2).map(|x| x.0.clone()) else { return };
            self.0.remove(&k);
        }
    }
}

/// Running job; dropping it stops the work.
pub struct Job(Arc<AtomicBool>);
impl Drop for Job {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
    }
}

pub fn start(path: PathBuf, dir: bool, out: Sender<Peek>, wake: Wake) -> Job {
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    let _ = std::thread::Builder::new().name("peek".into()).spawn(move || {
        if dir {
            let known = Known::load().get(&path);
            let mut last = None;
            let mut send = |f| {
                last = Some(f);
                if out.send(Peek { path: path.clone(), folder: Some(f), known, text: None }).is_ok() {
                    wake.post();
                }
            };
            if known.is_some() {
                send((0, 0, 0, false));
            }
            count(&path, &s, &mut send);
            if let Some((b, f, d, true)) = last {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                let mut k = Known::load();
                k.put(&path, b, f + d, now);
                if let Ok(j) = serde_json::to_vec(&k) {
                    let _ = std::fs::write(file(), j);
                }
            }
        } else {
            let text = read(&path);
            if !s.load(Relaxed) && out.send(Peek { path, text, ..Default::default() }).is_ok() {
                wake.post();
            }
        }
    });
    Job(stop)
}

/// Start of a file as lines, if it is text.
fn read(p: &Path) -> Option<Vec<String>> {
    let mut b = Vec::with_capacity(MAX);
    std::fs::File::open(extended(p)).ok()?.take(MAX as u64).read_to_end(&mut b).ok()?;
    lines(&b)
}

pub fn lines(b: &[u8]) -> Option<Vec<String>> {
    let s = if let Some(r) = b.strip_prefix(&[0xFF, 0xFE]) {
        let (w, _) = r.as_chunks::<2>();
        String::from_utf16_lossy(&w.iter().map(|c| u16::from_le_bytes(*c)).collect::<Vec<_>>())
    } else {
        let b = b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b);
        if b.contains(&0) {
            return None;
        }
        match std::str::from_utf8(b) {
            Ok(s) => s.to_string(),
            // A character cut off by the size limit is fine; anything else is not text.
            Err(e) if e.error_len().is_none() => String::from_utf8_lossy(&b[..e.valid_up_to()]).into_owned(),
            Err(_) => return None,
        }
    };
    let clean = |l: &str| l.chars().take(200).collect::<String>().replace('\t', "    ");
    Some(s.lines().take(LINES).map(clean).collect())
}

/// Folders to visit, shared by the walkers. `busy` counts those at work, who may still add more.
#[derive(Default)]
struct Todo {
    dirs: Vec<PathBuf>,
    busy: usize,
}

/// Several requests at a time: an SSD answers them in parallel, and a hard disk can put them in a shorter order.
const WALKERS: usize = 8;

/// Walks a folder without following links; reports about four times per second.
pub fn count(root: &Path, stop: &AtomicBool, mut report: impl FnMut((u64, u64, u64, bool))) {
    let todo = Mutex::new(Todo { dirs: vec![root.to_path_buf()], busy: 0 });
    let ready = Condvar::new();
    let (bytes, files, dirs) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
    let total = || (bytes.load(Relaxed), files.load(Relaxed), dirs.load(Relaxed));
    let walk = || {
        loop {
            let dir = {
                let mut t = lock(&todo);
                loop {
                    if stop.load(Relaxed) {
                        return;
                    }
                    if let Some(d) = t.dirs.pop() {
                        t.busy += 1;
                        break d;
                    }
                    if t.busy == 0 {
                        return;
                    }
                    t = ready.wait(t).unwrap_or_else(|e| e.into_inner());
                }
            };
            let mut below = vec![];
            let (mut b, mut f) = (0, 0);
            let _ = enumerate(&dir, 1024, stop, |v| {
                for e in v {
                    if e.is_link() {
                        continue;
                    }
                    if e.is_dir() {
                        below.push(dir.join(&e.name));
                    } else {
                        f += 1;
                        b += e.size;
                    }
                }
                true
            });
            bytes.fetch_add(b, Relaxed);
            files.fetch_add(f, Relaxed);
            dirs.fetch_add(below.len() as u64, Relaxed);
            let mut t = lock(&todo);
            t.dirs.extend(below);
            t.busy -= 1;
            ready.notify_all();
        }
    };
    std::thread::scope(|s| {
        let all: Vec<_> = (0..WALKERS).map(|_| s.spawn(walk)).collect();
        let mut last = Instant::now();
        while !all.iter().all(|t| t.is_finished()) {
            std::thread::sleep(Duration::from_millis(10));
            if last.elapsed() > Duration::from_millis(250) && !stop.load(Relaxed) {
                last = Instant::now();
                let (b, f, d) = total();
                report((b, f, d, false));
            }
        }
    });
    if !stop.load(Relaxed) {
        let (b, f, d) = total();
        report((b, f, d, true));
    }
}

fn lock(t: &Mutex<Todo>) -> MutexGuard<'_, Todo> {
    t.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_detection() {
        assert_eq!(lines(b"a\tb\r\nc"), Some(vec!["a    b".into(), "c".into()]));
        assert_eq!(lines("\u{feff}Việt".as_bytes()), Some(vec!["Việt".into()]));
        assert_eq!(lines(&[0xFF, 0xFE, b'h', 0, b'i', 0]), Some(vec!["hi".into()]));
        assert_eq!(lines(&[1, 0, 2]), None);
        assert_eq!(lines(&[b'a', 0xFF, b'b']), None);
        // Cut in the middle of a character.
        assert_eq!(lines(&"aệ".as_bytes()[..3]), Some(vec!["a".into()]));
        assert_eq!(lines(&b"x\n".repeat(100)).map(|l| l.len()), Some(LINES));
    }
    #[test]
    fn folder_totals() {
        let d = std::env::temp_dir().join(format!("vitrine-peek-{}", std::process::id()));
        std::fs::create_dir_all(d.join("a\\b")).unwrap();
        std::fs::write(d.join("1.bin"), [0; 100]).unwrap();
        std::fs::write(d.join("a\\b\\2.bin"), [0; 50]).unwrap();
        let mut last = None;
        count(&d, &AtomicBool::new(false), |r| last = Some(r));
        assert_eq!(last, Some((150, 2, 2, true)));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn remembers_big_folders_only() {
        let mut k = Known::default();
        k.put(Path::new(r"D:\Small"), 1, 10, 1);
        assert_eq!(k.get(Path::new(r"D:\Small")), None);
        for i in 0..REMEMBER as u64 + 5 {
            k.put(Path::new(&format!(r"D:\Big{i}")), i, 5000, i);
        }
        assert_eq!(k.0.len(), REMEMBER);
        assert_eq!(k.get(Path::new(r"D:\Big0")), None);
        assert_eq!(k.get(Path::new(r"d:\big404")), Some((404, 5000)));
    }
}
