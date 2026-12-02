//! Directory listing, sorting and shell file operations. No UI drawing here.
pub mod compare;
pub mod ops;
pub mod transfer;

use platform_windows::{from_wide, wide};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::*};
use windows::Win32::Foundation::{ERROR_NO_MORE_FILES, FILETIME};
use windows::Win32::Storage::FileSystem::*;
use windows::core::{Error, PCWSTR, Result};

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    /// FILETIME ticks, UTC.
    pub modified: u64,
    pub attrs: u32,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0
    }
    pub fn is_hidden(&self) -> bool {
        self.attrs & FILE_ATTRIBUTE_HIDDEN.0 != 0
    }
    pub fn is_system(&self) -> bool {
        self.attrs & FILE_ATTRIBUTE_SYSTEM.0 != 0
    }
    pub fn is_link(&self) -> bool {
        self.attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
    }
    /// Lower-case extension without the dot; empty for directories.
    pub fn ext(&self) -> String {
        if self.is_dir() {
            return String::new();
        }
        self.name.rsplit_once('.').filter(|x| !x.0.is_empty()).map(|x| x.1.to_lowercase()).unwrap_or_default()
    }
}

/// Volume and file index: stays with a file through renames, differs for a new file of the same name.
pub fn identity(p: &Path) -> Option<(u32, u64)> {
    use windows::Win32::Storage::FileSystem::*;
    let w = wide(&extended(p));
    // SAFETY: no access rights requested, so nothing is locked; handle closed below.
    unsafe {
        let h = CreateFileW(
            PCWSTR(w.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
        .ok()?;
        let mut i = BY_HANDLE_FILE_INFORMATION::default();
        let ok = GetFileInformationByHandle(h, &mut i).is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(h);
        ok.then_some((i.dwVolumeSerialNumber, (i.nFileIndexHigh as u64) << 32 | i.nFileIndexLow as u64))
    }
}

/// Extended-length form, so paths beyond MAX_PATH work.
pub fn extended(p: &Path) -> String {
    let s = p.to_string_lossy();
    if s.starts_with("\\\\?\\") || s.starts_with("\\\\.\\") {
        s.into_owned()
    } else if let Some(unc) = s.strip_prefix("\\\\") {
        format!("\\\\?\\UNC\\{unc}")
    } else {
        format!("\\\\?\\{s}")
    }
}

/// Streams entries in batches; `sink` returns false to stop. Hidden, system and reparse entries are
/// all reported: filtering is a view decision.
pub fn enumerate(dir: &Path, batch: usize, stop: &AtomicBool, mut sink: impl FnMut(Vec<Entry>) -> bool) -> Result<()> {
    let pat = wide(&format!("{}\\*", extended(dir).trim_end_matches('\\')));
    let mut d = WIN32_FIND_DATAW::default();
    // SAFETY: find handle closed on every path below.
    let h = unsafe {
        FindFirstFileExW(
            PCWSTR(pat.as_ptr()),
            FindExInfoBasic,
            (&raw mut d).cast(),
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };
    let h = match h {
        Ok(h) => h,
        // An empty drive root has no "." entry at all.
        Err(e) if e.code() == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND.to_hresult() => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut buf = Vec::with_capacity(batch.min(4096));
    let mut first = true;
    let r = loop {
        if stop.load(Relaxed) {
            break Ok(());
        }
        let n = &d.cFileName;
        let dots = n[0] == 46 && (n[1] == 0 || (n[1] == 46 && n[2] == 0));
        if !dots {
            let t: FILETIME = d.ftLastWriteTime;
            buf.push(Entry {
                name: from_wide(n),
                size: (d.nFileSizeHigh as u64) << 32 | d.nFileSizeLow as u64,
                modified: (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64,
                attrs: d.dwFileAttributes,
            });
        }
        // A small first batch puts something on screen quickly.
        if buf.len() >= if first { batch.min(256) } else { batch } {
            first = false;
            if !sink(std::mem::take(&mut buf)) {
                break Ok(());
            }
        }
        // SAFETY: live handle.
        if let Err(e) = unsafe { FindNextFileW(h, &mut d) } {
            break if e.code() == ERROR_NO_MORE_FILES.to_hresult() { Ok(()) } else { Err(e) };
        }
    };
    if !buf.is_empty() && !stop.load(Relaxed) {
        sink(buf);
    }
    // SAFETY: closes the find handle once.
    unsafe {
        let _ = FindClose(h);
    }
    r
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    Name,
    Modified,
    Kind,
    Size,
}

/// Byte key whose order is case/diacritic-insensitive with numeric runs compared by value.
pub fn natural_key(name: &str) -> Vec<u8> {
    let f = search_engine::fold::fold(name);
    let b = f.as_bytes();
    let mut out = Vec::with_capacity(b.len() + 4);
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_digit() {
            out.push(b[i]);
            i += 1;
            continue;
        }
        let end = b[i..].iter().position(|c| !c.is_ascii_digit()).map_or(b.len(), |n| i + n);
        let run = &b[i..end];
        let sig = &run[run.iter().position(|c| *c != b'0').unwrap_or(run.len() - 1)..];
        // Names are at most 255 characters, so the length fits one byte.
        out.extend([b'0', sig.len().min(255) as u8]);
        out.extend_from_slice(sig);
        i = end;
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct View {
    pub by: SortBy,
    pub descending: bool,
    pub hidden: bool,
    /// Folded substring; empty shows everything.
    pub filter: String,
}

impl Default for View {
    fn default() -> Self {
        Self { by: SortBy::Name, descending: false, hidden: false, filter: String::new() }
    }
}

/// Visible entries in display order. Directories always come first.
pub fn arrange(e: &[Entry], v: &View) -> Vec<u32> {
    let shown = |x: &Entry| {
        (v.hidden || !(x.is_hidden() || x.is_system()))
            && (v.filter.is_empty() || search_engine::fold::fold(&x.name).contains(&v.filter))
    };
    // (not dir, primary, name, original name) — primary is empty for name order.
    let mut keyed: Vec<(bool, Vec<u8>, Vec<u8>, u32)> = e
        .iter()
        .enumerate()
        .filter(|(_, x)| shown(x))
        .map(|(i, x)| {
            let p = match v.by {
                SortBy::Name => vec![],
                SortBy::Modified => x.modified.to_be_bytes().to_vec(),
                SortBy::Size => x.size.to_be_bytes().to_vec(),
                SortBy::Kind => x.ext().into_bytes(),
            };
            (!x.is_dir(), p, natural_key(&x.name), i as u32)
        })
        .collect();
    keyed.sort_unstable_by(|a, b| {
        let by = a.1.cmp(&b.1).then_with(|| match v.by {
            SortBy::Name => a.2.cmp(&b.2),
            _ => std::cmp::Ordering::Equal,
        });
        let by = if v.descending { by.reverse() } else { by };
        // Secondary name order is always ascending; the original name makes it total.
        a.0.cmp(&b.0).then(by).then_with(|| a.2.cmp(&b.2)).then_with(|| e[a.3 as usize].name.cmp(&e[b.3 as usize].name))
    });
    keyed.into_iter().map(|k| k.3).collect()
}

pub fn human_size(n: u64) -> String {
    const U: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let (mut v, mut i) = (n as f64 / 1024.0, 0);
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if v < 10.0 { format!("{v:.1} {}", U[i]) } else { format!("{v:.0} {}", U[i]) }
}

/// Local "yyyy-mm-dd hh:mm".
pub fn local_time(ticks: u64) -> String {
    use windows::Win32::Foundation::SYSTEMTIME;
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let f = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut u, mut l) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: valid in/out pointers.
    let ok = unsafe {
        FileTimeToSystemTime(&f, &mut u).is_ok() && SystemTimeToTzSpecificLocalTime(None, &u, &mut l).is_ok()
    };
    if !ok || ticks == 0 {
        return String::new();
    }
    format!("{:04}-{:02}-{:02} {:02}:{:02}", l.wYear, l.wMonth, l.wDay, l.wHour, l.wMinute)
}

/// Breadcrumb segments: (label, full path).
pub fn crumbs(p: &Path) -> Vec<(String, PathBuf)> {
    let mut out = vec![];
    let mut cur = Some(p);
    while let Some(c) = cur {
        let label = c
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| c.to_string_lossy().trim_end_matches('\\').to_string());
        out.push((label, c.to_path_buf()));
        cur = c.parent().filter(|x| !x.as_os_str().is_empty());
    }
    out.reverse();
    out
}

/// Name that does not exist yet in `dir`: "New folder", "New folder (2)", ...
pub fn free_name(dir: &Path, stem: &str) -> String {
    (1..)
        .map(|i| if i == 1 { stem.to_string() } else { format!("{stem} ({i})") })
        .find(|n| std::fs::symlink_metadata(dir.join(n)).is_err())
        .unwrap_or_else(|| stem.into())
}

/// Reason a name is invalid on Windows, if any.
pub fn name_error(n: &str) -> Option<&'static str> {
    let stem = n.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let numbered =
        |p: &str| stem.strip_prefix(p).is_some_and(|d| d.len() == 1 && matches!(d.as_bytes()[0], b'1'..=b'9'));
    if n.is_empty() {
        Some("The name is empty.")
    } else if n.chars().any(|c| "<>:\"/\\|?*".contains(c) || (c as u32) < 32) {
        Some("A name can't contain < > : \" / \\ | ? *")
    } else if n.ends_with(['.', ' ']) {
        Some("A name can't end with a dot or a space.")
    } else if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
        Some("This name is reserved by Windows.")
    } else if n.encode_utf16().count() > 255 {
        Some("The name is too long.")
    } else {
        None
    }
}

pub(crate) fn fail() -> Error {
    Error::from(windows::Win32::Foundation::E_FAIL)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str, size: u64, modified: u64, attrs: u32) -> Entry {
        Entry { name: name.into(), size, modified, attrs }
    }
    fn names(v: &[Entry], o: &[u32]) -> Vec<String> {
        o.iter().map(|i| v[*i as usize].name.clone()).collect()
    }

    #[test]
    fn natural_order() {
        let mut v = vec!["file10", "file2", "File1", "file02b", "a", "á", "b", "file", "10", "9", "file 1"];
        v.sort_by_key(|n| (natural_key(n), n.to_string()));
        assert_eq!(v, ["9", "10", "a", "á", "b", "file", "file 1", "File1", "file2", "file02b", "file10"]);
    }

    #[test]
    fn arrange_rules() {
        let d = FILE_ATTRIBUTE_DIRECTORY.0;
        let h = FILE_ATTRIBUTE_HIDDEN.0;
        let v =
            vec![e("b.txt", 5, 3, 0), e("z", 0, 1, d), e("a.zip", 9, 1, 0), e("hid", 1, 1, h), e("Đồ án.txt", 5, 2, 0)];
        let mut w = View::default();
        assert_eq!(names(&v, &arrange(&v, &w)), ["z", "a.zip", "b.txt", "Đồ án.txt"]);
        w.by = SortBy::Size;
        w.descending = true;
        assert_eq!(names(&v, &arrange(&v, &w)), ["z", "a.zip", "b.txt", "Đồ án.txt"]);
        w.by = SortBy::Modified;
        assert_eq!(names(&v, &arrange(&v, &w)), ["z", "b.txt", "Đồ án.txt", "a.zip"]);
        w.by = SortBy::Kind;
        w.descending = false;
        assert_eq!(names(&v, &arrange(&v, &w)), ["z", "b.txt", "Đồ án.txt", "a.zip"]);
        w.hidden = true;
        w.filter = "do an".into();
        assert_eq!(names(&v, &arrange(&v, &w)), ["Đồ án.txt"]);
        w.filter.clear();
        assert_eq!(arrange(&v, &w).len(), 5);
    }

    #[test]
    fn enumeration_matches_std_including_hidden_unicode_long_and_links() {
        let base = std::env::temp_dir().join(format!("vitrine-fs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        // Deeper than MAX_PATH.
        let mut deep = base.clone();
        while deep.to_string_lossy().len() < 300 {
            deep = deep.join("segment-segment-segment");
        }
        let real = PathBuf::from(extended(&deep));
        std::fs::create_dir_all(&real).unwrap();
        for i in 0..600 {
            std::fs::write(real.join(format!("tệp 源 {i}.txt")), vec![0; i]).unwrap();
        }
        std::fs::write(real.join("hid"), "").unwrap();
        let w = wide(&real.join("hid").to_string_lossy());
        unsafe { SetFileAttributesW(PCWSTR(w.as_ptr()), FILE_ATTRIBUTE_HIDDEN).unwrap() };
        std::fs::create_dir(real.join("dir")).unwrap();
        let (mut got, mut batches) = (vec![], vec![]);
        enumerate(&deep, 500, &AtomicBool::new(false), |b| {
            batches.push(b.len());
            got.extend(b);
            true
        })
        .unwrap();
        assert_eq!(batches[0], 256);
        assert_eq!(got.len(), std::fs::read_dir(&real).unwrap().count());
        assert!(got.iter().find(|x| x.name == "hid").unwrap().is_hidden());
        assert!(got.iter().find(|x| x.name == "dir").unwrap().is_dir());
        assert_eq!(got.iter().find(|x| x.name == "tệp 源 599.txt").unwrap().size, 599);
        // Cancellation.
        let stop = AtomicBool::new(false);
        let mut n = 0;
        enumerate(&deep, 100, &stop, |b| {
            n += b.len();
            stop.store(true, Relaxed);
            true
        })
        .unwrap();
        assert_eq!(n, 100);
        std::fs::remove_dir_all(extended(&base)).unwrap();
        assert!(enumerate(&base, 10, &AtomicBool::new(false), |_| true).is_err());
    }

    #[test]
    fn helpers() {
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(50 << 20), "50 MB");
        let c = crumbs(Path::new("C:\\a\\b"));
        assert_eq!(c.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["C:", "a", "b"]);
        assert_eq!(c[0].1, PathBuf::from("C:\\"));
        for bad in ["", "a/b", "con", "NUL.txt", "com1", "x.", "x "] {
            assert!(name_error(bad).is_some(), "{bad}");
        }
        for ok in ["a", "console", "com10", ".git", "Báo cáo.txt"] {
            assert!(name_error(ok).is_none(), "{ok}");
        }
        assert_eq!(extended(Path::new("\\\\srv\\s")), "\\\\?\\UNC\\srv\\s");
        assert_eq!(e(".gitignore", 0, 0, 0).ext(), "");
        assert_eq!(e("a.TXT", 0, 0, 0).ext(), "txt");
    }

    #[test]
    fn sort_100k_is_fast_enough() {
        let v: Vec<Entry> = (0..100_000u64)
            .map(|i| e(&format!("report {}.txt", i.wrapping_mul(2_654_435_761) % 1_000_000), i, i, 0))
            .collect();
        let t = std::time::Instant::now();
        let o = arrange(&v, &View::default());
        assert_eq!(o.len(), 100_000);
        // Generous: guards against accidental quadratic behaviour, not a benchmark.
        assert!(t.elapsed().as_secs() < 5);
    }
}
