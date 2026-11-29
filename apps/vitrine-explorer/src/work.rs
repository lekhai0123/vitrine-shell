//! Background work for the window: directory loading, change notification, thumbnails.
use file_system::{Entry, View, arrange, enumerate};
use platform_windows::{ComApartment, wide};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
use windows::Win32::System::IO::CancelIoEx;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, PostMessageW};
use windows::core::{HSTRING, PCWSTR, Result};

pub struct Listing {
    pub generation: u64,
    pub entries: Vec<Entry>,
    pub order: Vec<u32>,
    pub complete: bool,
    pub error: Option<String>,
}

/// HWND + message to wake the UI thread.
#[derive(Clone, Copy)]
pub struct Wake(pub isize, pub u32);
impl Wake {
    pub fn post(self) {
        // SAFETY: posting to a dead window only fails.
        unsafe {
            let _ = PostMessageW(Some(HWND(self.0 as _)), self.1, WPARAM(0), LPARAM(0));
        }
    }
}

/// One directory load. Dropping it cancels.
pub struct Loader(Arc<AtomicBool>);
impl Drop for Loader {
    fn drop(&mut self) {
        self.0.store(true, Release);
    }
}

pub fn load(path: &Path, view: &View, generation: u64, out: std::sync::mpsc::Sender<Listing>, wake: Wake) -> Loader {
    let stop = Arc::new(AtomicBool::new(false));
    let (s, p, v) = (stop.clone(), path.to_path_buf(), view.clone());
    let _ = std::thread::Builder::new().name("list".into()).spawn(move || {
        let mut all: Vec<Entry> = vec![];
        let mut last: Option<Instant> = None;
        let send = |entries: Vec<Entry>, complete, error| {
            let order = arrange(&entries, &v);
            if !s.load(Acquire) && out.send(Listing { generation, entries, order, complete, error }).is_ok() {
                wake.post();
            }
        };
        let r = enumerate(&p, 4096, &s, |b| {
            all.extend(b);
            // First content immediately, then at most four partial updates per second.
            if last.is_none_or(|t| t.elapsed() > Duration::from_millis(250)) {
                last = Some(Instant::now());
                send(all.clone(), false, None);
            }
            true
        });
        send(std::mem::take(&mut all), true, r.err().map(|e| e.message()));
    });
    Loader(stop)
}

/// One ancestor column of the column view.
pub struct Column {
    pub path: PathBuf,
    pub entries: Vec<Entry>,
    pub order: Vec<u32>,
}

pub fn column(path: PathBuf, out: std::sync::mpsc::Sender<Column>, wake: Wake) {
    let _ = std::thread::Builder::new().name("column".into()).spawn(move || {
        let mut entries = vec![];
        let _ = enumerate(&path, 4096, &AtomicBool::new(false), |b| {
            entries.extend(b);
            entries.len() < 50_000
        });
        let order = arrange(&entries, &View::default());
        if out.send(Column { path, entries, order }).is_ok() {
            wake.post();
        }
    });
}

struct H(HANDLE);
// SAFETY: kernel handles may be used from any thread.
unsafe impl Send for H {}
unsafe impl Sync for H {}

/// Posts after changes in one directory settle for 150 ms.
pub struct Watch {
    h: Arc<H>,
    stop: Arc<AtomicBool>,
    t: Option<std::thread::JoinHandle<()>>,
}
impl Watch {
    pub fn start(dir: &Path, wake: Wake) -> Option<Self> {
        let w = wide(&file_system::extended(dir));
        // SAFETY: closed in Drop after the thread ended.
        let h = unsafe {
            CreateFileW(
                PCWSTR(w.as_ptr()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
            .ok()?
        };
        let h = Arc::new(H(h));
        let stop = Arc::new(AtomicBool::new(false));
        let (h2, s2) = (h.clone(), stop.clone());
        let t = std::thread::Builder::new()
            .name("dir-watch".into())
            .stack_size(128 << 10)
            .spawn(move || {
                let mut buf = vec![0u64; 2048];
                let filter = FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_SIZE
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_ATTRIBUTES;
                while !s2.load(Acquire) {
                    let mut n = 0;
                    // SAFETY: aligned buffer, synchronous call. Content is ignored: any change reloads.
                    let r = unsafe {
                        ReadDirectoryChangesW(
                            h2.0,
                            buf.as_mut_ptr().cast(),
                            16384,
                            false,
                            filter,
                            Some(&mut n),
                            None,
                            None,
                        )
                    };
                    if s2.load(Acquire) || r.is_err() {
                        return;
                    }
                    // The kernel keeps buffering while we wait, so bursts collapse into one reload.
                    std::thread::sleep(Duration::from_millis(150));
                    wake.post();
                }
            })
            .ok()?;
        Some(Self { h, stop, t: Some(t) })
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Release);
        if let Some(t) = self.t.take() {
            while !t.is_finished() {
                // SAFETY: handle open until the thread has ended.
                unsafe {
                    let _ = CancelIoEx(self.h.0, None);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            let _ = t.join();
        }
        // SAFETY: last user gone.
        unsafe {
            let _ = CloseHandle(self.h.0);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ImageKey {
    /// Icon shared by every file with this extension ("" = no extension, "\\" = folder).
    Type(String, u32),
    /// Icon or thumbnail of one file.
    File(PathBuf, u32),
}

pub struct Image {
    pub key: ImageKey,
    /// `None` = failed; do not ask again.
    pub px: Option<(Vec<u8>, u32, u32)>,
}

struct Queue {
    /// Newest last; workers take from the end so visible items win.
    q: Mutex<Vec<ImageKey>>,
    cv: Condvar,
    stop: AtomicBool,
}

pub struct Images(Arc<Queue>);
impl Images {
    const CAP: usize = 256;
    pub fn start(out: std::sync::mpsc::Sender<Image>, wake: Wake) -> Self {
        let q = Arc::new(Queue { q: Mutex::new(vec![]), cv: Condvar::new(), stop: AtomicBool::new(false) });
        for _ in 0..2 {
            let (q, out) = (q.clone(), out.clone());
            let _ = std::thread::Builder::new().name("images".into()).spawn(move || {
                let Ok(_com) = ComApartment::new(COINIT_APARTMENTTHREADED) else { return };
                loop {
                    let key = {
                        let mut g = q.q.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if q.stop.load(Acquire) {
                                return;
                            }
                            if let Some(k) = g.pop() {
                                break k;
                            }
                            g = q.cv.wait(g).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    let px = fetch(&key).ok();
                    if out.send(Image { key, px }).is_err() {
                        return;
                    }
                    wake.post();
                }
            });
        }
        Self(q)
    }
    /// Queues `k`; returns a request that was pushed out (it may be asked for again later).
    pub fn request(&self, k: ImageKey) -> Option<ImageKey> {
        let mut g = self.0.q.lock().unwrap_or_else(|e| e.into_inner());
        g.push(k);
        let evicted = (g.len() > Self::CAP).then(|| g.remove(0));
        drop(g);
        self.0.cv.notify_one();
        evicted
    }
    /// Forgets queued work after navigation; returns the dropped keys.
    pub fn clear(&self) -> Vec<ImageKey> {
        std::mem::take(&mut *self.0.q.lock().unwrap_or_else(|e| e.into_inner()))
    }
}
impl Drop for Images {
    fn drop(&mut self) {
        self.0.stop.store(true, Release);
        drop(self.0.q.lock());
        self.0.cv.notify_all();
    }
}

type Px = (Vec<u8>, u32, u32);

fn fetch(k: &ImageKey) -> Result<Px> {
    match k {
        ImageKey::Type(ext, size) => type_icon(ext, *size),
        ImageKey::File(p, size) => {
            // SAFETY: bitmap deleted after reading.
            unsafe {
                let f: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(p.as_os_str()), None)?;
                let b = f.GetImage(SIZE { cx: *size as i32, cy: *size as i32 }, SIIGBF_RESIZETOFIT)?;
                let r = pixels(b);
                let _ = DeleteObject(b.into());
                r
            }
        }
    }
}

/// Icon by attributes only: never touches the file, safe for slow or offline paths.
fn type_icon(ext: &str, size: u32) -> Result<Px> {
    let dir = ext == "\\";
    let name = wide(&if dir { "folder".into() } else { format!("x.{ext}") });
    let attr = if dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL };
    // SAFETY: icon and bitmaps destroyed below.
    unsafe {
        let mut i = SHFILEINFOW::default();
        let flags = SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES;
        SHGetFileInfoW(PCWSTR(name.as_ptr()), attr, Some(&mut i), size_of::<SHFILEINFOW>() as u32, flags);
        let list: windows::Win32::UI::Controls::IImageList =
            SHGetImageList(if size > 32 { SHIL_JUMBO } else { SHIL_LARGE } as i32)?;
        let icon = list.GetIcon(i.iIcon, 1)?;
        let side = if size > 32 { 256 } else { 32 };
        let bi = header(side, side);
        let mut bits = std::ptr::null_mut();
        let dc = CreateCompatibleDC(None);
        let bmp = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0);
        let r = bmp.and_then(|b| {
            let old = SelectObject(dc, b.into());
            let _ = windows::Win32::UI::WindowsAndMessaging::DrawIconEx(
                dc,
                0,
                0,
                icon,
                side,
                side,
                0,
                None,
                windows::Win32::UI::WindowsAndMessaging::DI_NORMAL,
            );
            let _ = GdiFlush();
            let mut px = std::slice::from_raw_parts(bits as *const u8, (side * side * 4) as usize).to_vec();
            fix_alpha(&mut px);
            SelectObject(dc, old);
            let _ = DeleteObject(b.into());
            Ok((px, side as u32, side as u32))
        });
        let _ = DeleteDC(dc);
        let _ = DestroyIcon(icon);
        r
    }
}

fn header(w: i32, h: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn fix_alpha(px: &mut [u8]) {
    let (p4, _) = px.as_chunks_mut::<4>();
    if p4.iter().all(|p| p[3] == 0) {
        p4.iter_mut().for_each(|p| p[3] = 255);
    }
    // A channel above alpha proves straight alpha; premultiply only then.
    if p4.iter().any(|p| p[..3].iter().any(|c| *c > p[3])) {
        for p in p4 {
            for k in 0..3 {
                p[k] = (p[k] as u16 * p[3] as u16 / 255) as u8;
            }
        }
    }
}

unsafe fn pixels(b: HBITMAP) -> Result<Px> {
    // SAFETY: buffer sized from the bitmap header.
    unsafe {
        let mut bm = BITMAP::default();
        GetObjectW(b.into(), size_of::<BITMAP>() as i32, Some((&raw mut bm).cast()));
        let (w, h) = (bm.bmWidth, bm.bmHeight);
        let mut px = vec![0u8; (w.max(0) * h.max(0) * 4) as usize];
        let dc = GetDC(None);
        let n = GetDIBits(dc, b, 0, h as u32, Some(px.as_mut_ptr().cast()), &mut header(w, h), DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        if n == 0 {
            return Err(E_FAIL.into());
        }
        fix_alpha(&mut px);
        Ok((px, w as u32, h as u32))
    }
}

pub struct Place {
    pub label: String,
    pub path: PathBuf,
    pub glyph: &'static str,
    /// Header rows are not clickable.
    pub header: bool,
}

/// Sidebar: pinned Quick Access folders, locations, drives.
pub fn places() -> Vec<Place> {
    let mut out = vec![];
    let mut add = |label: String, path: PathBuf, glyph| out.push(Place { label, path, glyph, header: false });
    let Ok(_com) = ComApartment::new(COINIT_APARTMENTTHREADED) else { return out };
    for p in quick_access().unwrap_or_default() {
        let label = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string());
        add(label, p, "\u{E8B7}");
    }
    let split = out.len();
    let mut add = |label: String, path: PathBuf, glyph| out.push(Place { label, path, glyph, header: false });
    if let Ok(a) = std::env::var("APPDATA") {
        add("Recent".into(), PathBuf::from(a).join("Microsoft\\Windows\\Recent"), "\u{E81C}");
    }
    let drives = out.len();
    // SAFETY: bitmask query and NUL-terminated root paths.
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let root = format!("{}:\\", (b'A' + i as u8) as char);
        let w = wide(&root);
        let kind = unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) };
        let mut name = [0u16; 64];
        // Labels of network drives may block for a long time; skip them.
        if kind != 4 {
            // SAFETY: sized buffer.
            unsafe {
                let _ = GetVolumeInformationW(PCWSTR(w.as_ptr()), Some(&mut name), None, None, None, None);
            }
        }
        let l = platform_windows::from_wide(&name);
        let label = if l.is_empty() { root[..2].to_string() } else { format!("{l} ({})", &root[..2]) };
        let glyph = match kind {
            2 => "\u{E88E}",
            4 => "\u{E968}",
            5 => "\u{E958}",
            _ => "\u{EDA2}",
        };
        out.push(Place { label, path: root.into(), glyph, header: false });
    }
    let head = |s: &str| Place { label: s.into(), path: PathBuf::new(), glyph: "", header: true };
    out.insert(drives, head("Drives"));
    out.insert(split, head("Locations"));
    out.insert(0, head("Favorites"));
    out
}

fn quick_access() -> Result<Vec<PathBuf>> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::System::SystemServices::{SFGAO_FOLDER, SFGAO_STREAM};
    use windows::core::w;
    let mut out = vec![];
    // SAFETY: COM on this thread's apartment; shell strings freed.
    unsafe {
        let f: IShellItem = SHCreateItemFromParsingName(w!("shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}"), None)?;
        let en: IEnumShellItems = f.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let (mut one, mut got) = ([None], 0);
            if en.Next(&mut one, Some(&mut got)).is_err() || got == 0 {
                break;
            }
            let Some(i) = one[0].take() else { break };
            // Quick Access mixes folders with recent files; archives are both folder and stream.
            let at = i.GetAttributes(SFGAO_FOLDER | SFGAO_STREAM).unwrap_or_default();
            if at & SFGAO_FOLDER != SFGAO_FOLDER || at & SFGAO_STREAM == SFGAO_STREAM {
                continue;
            }
            if let Ok(p) = i.GetDisplayName(SIGDN_FILESYSPATH) {
                if let Ok(s) = p.to_string() {
                    out.push(s.into());
                }
                CoTaskMemFree(Some(p.0.cast()));
            }
        }
    }
    Ok(out)
}
