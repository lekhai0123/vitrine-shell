//! Quick Look content that is not a thumbnail: the start of text files and the size of folders.
use crate::work::Wake;
use file_system::{enumerate, extended};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::Sender;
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
            count(&path, &s, |f| {
                if out.send(Peek { path: path.clone(), folder: Some(f), ..Default::default() }).is_ok() {
                    wake.post();
                }
            });
        } else {
            let text = read(&path);
            if !s.load(Relaxed) && out.send(Peek { path, text, folder: None }).is_ok() {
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

/// Walks a folder without following links; reports about four times per second.
fn count(root: &Path, stop: &AtomicBool, mut report: impl FnMut((u64, u64, u64, bool))) {
    let (mut bytes, mut files, mut dirs) = (0, 0, 0);
    let mut todo = vec![root.to_path_buf()];
    let mut last = Instant::now();
    while let Some(d) = todo.pop() {
        let _ = enumerate(&d, 1024, stop, |v| {
            for e in v {
                if e.is_link() {
                    continue;
                }
                if e.is_dir() {
                    dirs += 1;
                    todo.push(d.join(&e.name));
                } else {
                    files += 1;
                    bytes += e.size;
                }
            }
            true
        });
        if stop.load(Relaxed) {
            return;
        }
        if last.elapsed() > Duration::from_millis(250) {
            last = Instant::now();
            report((bytes, files, dirs, false));
        }
    }
    report((bytes, files, dirs, true));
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
}
