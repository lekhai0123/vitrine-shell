//! Open windows and pinned applications. The window list is rebuilt only when WinEvents say so.
use platform_windows::window::on_taskbar;
use platform_windows::{Handle, from_wide, wide};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW;
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantToStringAlloc};
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::PropertiesSystem::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, GUID, HSTRING, Interface, PCWSTR, PWSTR};

const APP_ID: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3), pid: 5 };

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppId {
    pub aumid: String,
    /// Lower-case executable path.
    pub exe: String,
}

impl AppId {
    pub fn same(&self, o: &AppId) -> bool {
        // An explicit AppUserModelID wins; several apps may share one host executable.
        if !self.aumid.is_empty() && !o.aumid.is_empty() {
            return self.aumid.eq_ignore_ascii_case(&o.aumid);
        }
        !self.exe.is_empty() && self.exe == o.exe
    }
}

/// Identity of an entry of the applications folder. Desktop programs there are paths, not app IDs, and many
/// windows carry no app ID at all: the program behind the entry is what their windows can be matched with.
pub fn app_id(parsing: &str, target: &str) -> AppId {
    let exe = ui::shell::program_of(target).map(|p| p.to_lowercase()).unwrap_or_default();
    let path = parsing.contains('\\');
    AppId { aumid: if path { String::new() } else { parsing.into() }, exe }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    pub name: String,
    /// What the shell opens: link, executable or shell:AppsFolder item.
    pub target: String,
    pub id: AppId,
}

#[derive(Debug, Clone)]
pub struct Window {
    pub hwnd: isize,
    pub id: AppId,
}

/// One dock icon.
#[derive(Debug, Clone)]
pub struct Item {
    pub name: String,
    pub target: String,
    pub id: AppId,
    pub pinned: bool,
    /// Pinned folder or the Recycle Bin, shown after the apps.
    pub tail: bool,
    /// Most recently used first.
    pub windows: Vec<isize>,
}

fn prop(s: &IPropertyStore) -> Option<String> {
    // SAFETY: string freed with the COM allocator.
    unsafe {
        let v: PROPVARIANT = s.GetValue(&APP_ID).ok()?;
        let p: PWSTR = PropVariantToStringAlloc(&v).ok()?;
        let r = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast()));
        r.filter(|s| !s.is_empty())
    }
}

fn exe_of(h: HWND) -> String {
    let mut pid = 0;
    // SAFETY: out pointer.
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    exe_of_pid(pid)
}

/// Lower-case program path of a process.
pub fn exe_of_pid(pid: u32) -> String {
    let mut b = [0u16; 1024];
    let mut n = b.len() as u32;
    // SAFETY: limited query works for elevated processes too; handle closed by RAII.
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let p = Handle(p);
        if QueryFullProcessImageNameW(p.0, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n).is_err() {
            return String::new();
        }
    }
    from_wide(&b[..n as usize]).to_lowercase()
}

#[derive(Default)]
pub struct Tracker {
    ids: HashMap<isize, AppId>,
    /// Window handles in most-recently-activated order.
    pub recent: Vec<isize>,
}

impl Tracker {
    pub fn activated(&mut self, h: HWND) {
        let k = h.0 as isize;
        self.recent.retain(|x| *x != k);
        self.recent.insert(0, k);
        self.recent.truncate(200);
    }
    /// All taskbar windows, most recent first.
    pub fn windows(&mut self) -> Vec<Window> {
        unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
            // SAFETY: lparam is the vector passed below, alive for the enumeration.
            unsafe { (*(l.0 as *mut Vec<HWND>)).push(h) };
            true.into()
        }
        let mut all: Vec<HWND> = vec![];
        // SAFETY: see `each`.
        unsafe {
            let _ = EnumWindows(Some(each), LPARAM(&raw mut all as isize));
        }
        let mine = std::process::id();
        let mut out = vec![];
        for h in all {
            let mut pid = 0;
            // SAFETY: out pointer.
            unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            if pid == mine || !on_taskbar(h) {
                continue;
            }
            let k = h.0 as isize;
            let id = self
                .ids
                .entry(k)
                .or_insert_with(|| {
                    // SAFETY: COM on the UI thread.
                    let store = unsafe { SHGetPropertyStoreForWindow::<IPropertyStore>(h) };
                    AppId { aumid: store.ok().as_ref().and_then(prop).unwrap_or_default(), exe: exe_of(h) }
                })
                .clone();
            out.push(Window { hwnd: k, id });
        }
        let live: std::collections::HashSet<isize> = out.iter().map(|w| w.hwnd).collect();
        self.ids.retain(|k, _| live.contains(k));
        let rank = |k: isize| self.recent.iter().position(|x| *x == k).unwrap_or(usize::MAX);
        out.sort_by_key(|w| rank(w.hwnd));
        out
    }
}

pub const TRASH: &str = "shell:RecycleBinFolder";

/// Items after the apps: pinned folders, then the Recycle Bin.
pub fn tail(folders: &[Pin], trash: bool) -> Vec<Item> {
    let mk = |name: &str, target: &str| Item {
        name: name.into(),
        target: target.into(),
        id: AppId::default(),
        pinned: false,
        tail: true,
        windows: vec![],
    };
    let mut v: Vec<Item> = folders.iter().map(|f| mk(&f.name, &f.target)).collect();
    if trash {
        v.push(mk("Recycle Bin", TRASH));
    }
    v
}

/// Slots of the dock: item indices with `None` for a separator between zones.
pub fn slots(items: &[Item]) -> Vec<Option<usize>> {
    let zone = |i: &Item| if i.pinned { 0 } else { 1 + u8::from(i.tail) };
    let mut v = vec![];
    for (k, i) in items.iter().enumerate() {
        if k > 0 && zone(&items[k - 1]) != zone(i) {
            v.push(None);
        }
        v.push(Some(k));
    }
    v
}

/// Pins first, then running apps that are not pinned, in order of appearance.
pub fn items(pins: &[Pin], wins: &[Window], running: bool, previous: &[Item]) -> Vec<Item> {
    let mut out: Vec<Item> = pins
        .iter()
        .map(|p| Item {
            name: p.name.clone(),
            target: p.target.clone(),
            id: p.id.clone(),
            pinned: true,
            tail: false,
            windows: vec![],
        })
        .collect();
    let mut extra: Vec<Item> = vec![];
    for w in wins {
        if let Some(i) = out.iter_mut().chain(extra.iter_mut()).find(|i| i.id.same(&w.id)) {
            i.windows.push(w.hwnd);
        } else if running {
            let stem = Path::new(&w.id.exe).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let hosted = !w.id.aumid.is_empty() && w.id.aumid.contains('!');
            let target = if hosted { format!("shell:AppsFolder\\{}", w.id.aumid) } else { w.id.exe.clone() };
            let name = if hosted || stem.is_empty() { title(HWND(w.hwnd as _)) } else { pretty(&w.id.exe, &stem) };
            extra.push(Item { name, target, id: w.id.clone(), pinned: false, tail: false, windows: vec![w.hwnd] });
        }
    }
    // Keep unpinned icons where they were instead of reordering on every activation.
    let place = |i: &Item| previous.iter().position(|p| !p.pinned && p.id.same(&i.id)).unwrap_or(usize::MAX);
    extra.sort_by_key(place);
    out.extend(extra);
    out
}

pub fn title(h: HWND) -> String {
    let mut b = [0u16; 256];
    // SAFETY: slice carries its length.
    let n = unsafe { GetWindowTextW(h, &mut b) };
    from_wide(&b[..n.max(0) as usize])
}

/// FileDescription of an executable, else its stem.
fn pretty(exe: &str, stem: &str) -> String {
    use windows::Win32::Storage::FileSystem::*;
    let w = wide(exe);
    let p = PCWSTR(w.as_ptr());
    // SAFETY: buffer sized by the API; pointers stay inside it.
    unsafe {
        let n = GetFileVersionInfoSizeW(p, None);
        if n == 0 {
            return stem.into();
        }
        let mut b = vec![0u8; n as usize];
        if GetFileVersionInfoW(p, None, n, b.as_mut_ptr().cast()).is_err() {
            return stem.into();
        }
        let (mut v, mut len) = (std::ptr::null_mut(), 0u32);
        let tr = wide("\\VarFileInfo\\Translation");
        if !VerQueryValueW(b.as_ptr().cast(), PCWSTR(tr.as_ptr()), &mut v, &mut len).as_bool() || len < 4 {
            return stem.into();
        }
        let (lang, cp) = (*(v as *const u16), *(v as *const u16).add(1));
        let q = wide(&format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\FileDescription"));
        if !VerQueryValueW(b.as_ptr().cast(), PCWSTR(q.as_ptr()), &mut v, &mut len).as_bool() || len == 0 {
            return stem.into();
        }
        let s = from_wide(std::slice::from_raw_parts(v as *const u16, len as usize));
        if s.trim().is_empty() { stem.into() } else { s.trim().into() }
    }
}

/// Target path and AppUserModelID of a .lnk file.
pub fn resolve(link: &Path) -> Option<AppId> {
    // SAFETY: COM on this thread; buffer length passed.
    unsafe {
        let s: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        s.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(link.as_os_str()), STGM_READ).ok()?;
        let mut b = [0u16; 1024];
        let mut fd = WIN32_FIND_DATAW::default();
        let _ = s.GetPath(&mut b, &mut fd, 0);
        let aumid = s.cast::<IPropertyStore>().ok().as_ref().and_then(prop).unwrap_or_default();
        Some(AppId { aumid, exe: from_wide(&b).to_lowercase() })
    }
}

/// Points pins of Vitrine's own programs (Files, Search, Launchpad, Settings, Overview) at the copy beside this
/// dock, when they name another folder and this one has the program. Returns whether a pin changed.
pub fn follow_own_programs(pins: &mut [Pin]) -> bool {
    std::env::current_exe().is_ok_and(|me| follow_into(pins, &me))
}

/// `me`: a program in the folder the pins should point into.
fn follow_into(pins: &mut [Pin], me: &std::path::Path) -> bool {
    const OWN: [&str; 5] = ["vitrine-explorer.exe", "search.exe", "launchpad.exe", "settings.exe", "overview.exe"];
    let mut changed = false;
    for p in pins.iter_mut() {
        let path = std::path::Path::new(&p.target);
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_lowercase) else { continue };
        // Only a program that sits (or sat, in a folder since removed) next to a Vitrine supervisor is one of
        // ours; other apps may share a name.
        let ours = OWN.contains(&name.as_str()) && (path.with_file_name("vitrine.exe").exists() || !path.exists());
        let here = me.with_file_name(&name);
        if ours && here.exists() && !here.to_string_lossy().eq_ignore_ascii_case(&p.target) {
            p.target = here.to_string_lossy().into_owned();
            p.id = AppId { aumid: String::new(), exe: p.target.to_lowercase() };
            changed = true;
        }
    }
    changed
}

/// First-run pins: what the user already pinned to the Windows taskbar (read only).
pub fn import_pins() -> Vec<Pin> {
    let mut out = vec![];
    if let Ok(me) = std::env::current_exe() {
        for (name, exe) in [
            ("Files", "vitrine-explorer.exe"),
            ("Search", "search.exe"),
            ("Launchpad", "launchpad.exe"),
            ("Settings", "settings.exe"),
        ] {
            let p = me.with_file_name(exe);
            if p.exists() {
                let t = p.to_string_lossy().into_owned();
                out.push(Pin {
                    name: name.into(),
                    id: AppId { aumid: String::new(), exe: t.to_lowercase() },
                    target: t,
                });
            }
        }
    }
    let dir = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
        .join("Microsoft\\Internet Explorer\\Quick Launch\\User Pinned\\TaskBar");
    let mut links: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    links.sort();
    for l in links {
        if l.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
            && let Some(mut id) = resolve(&l)
        {
            let name = l.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if id.exe.is_empty() && id.aumid == "Microsoft.Windows.Explorer" {
                id = AppId { aumid: String::new(), exe: "c:\\windows\\explorer.exe".into() };
            }
            out.push(Pin { name, target: l.to_string_lossy().into_owned(), id });
        }
    }
    out
}

/// First-run folder: Downloads, if it exists.
pub fn default_folders() -> Vec<Pin> {
    let d = PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Downloads");
    let ok = d.is_dir();
    ok.then(|| Pin { name: "Downloads".into(), target: d.to_string_lossy().into_owned(), id: AppId::default() })
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_pins_follow_the_running_copy() {
        let base = std::env::temp_dir().join(format!("vitrine-follow-{}", std::process::id()));
        let (old, new, other) = (base.join("old"), base.join("new"), base.join("other"));
        for d in [&old, &new, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        for f in ["vitrine.exe", "vitrine-explorer.exe"] {
            std::fs::write(old.join(f), b"").unwrap();
        }
        for f in ["vitrine.exe", "vitrine-explorer.exe", "settings.exe", "dock.exe"] {
            std::fs::write(new.join(f), b"").unwrap();
        }
        std::fs::write(other.join("settings.exe"), b"").unwrap();
        let pin = |t: &std::path::Path| Pin {
            name: "x".into(),
            target: t.to_string_lossy().into_owned(),
            id: AppId { aumid: String::new(), exe: t.to_string_lossy().to_lowercase() },
        };
        let mut pins = vec![
            pin(&old.join("vitrine-explorer.exe")),
            pin(&other.join("settings.exe")),
            pin(std::path::Path::new(r"C:\Edge\msedge.exe")),
        ];
        assert!(follow_into(&mut pins, &new.join("dock.exe")));
        assert_eq!(pins[0].target, new.join("vitrine-explorer.exe").to_string_lossy());
        assert_eq!(pins[0].id.exe, pins[0].target.to_lowercase());
        // Another program's settings.exe and unrelated apps stay as they were.
        assert_eq!(pins[1].target, other.join("settings.exe").to_string_lossy());
        assert_eq!(pins[2].target, r"C:\Edge\msedge.exe");
        // Already pointing here: nothing to do.
        assert!(!follow_into(&mut pins, &new.join("dock.exe")));
        let _ = std::fs::remove_dir_all(&base);
    }
    fn id(a: &str, e: &str) -> AppId {
        AppId { aumid: a.into(), exe: e.into() }
    }
    fn pin(n: &str, i: AppId) -> Pin {
        Pin { name: n.into(), target: n.into(), id: i }
    }
    fn win(h: isize, i: AppId) -> Window {
        Window { hwnd: h, id: i }
    }

    #[test]
    fn identity() {
        assert!(id("A", "x").same(&id("a", "y")));
        assert!(!id("A", "x").same(&id("B", "x")));
        assert!(id("", "x").same(&id("B", "x")));
        assert!(!id("", "").same(&id("", "")));
    }
    #[test]
    fn separators_between_zones() {
        let i = |pinned, tail| Item {
            name: String::new(),
            target: String::new(),
            id: AppId::default(),
            pinned,
            tail,
            windows: vec![],
        };
        let all = [i(true, false), i(false, false), i(false, true)];
        assert_eq!(slots(&all), [Some(0), None, Some(1), None, Some(2)]);
        assert_eq!(slots(&all[1..]), [Some(0), None, Some(1)]);
        assert_eq!(slots(&all[..1]), [Some(0)]);
        assert!(slots(&[]).is_empty());
        assert_eq!(tail(&[pin("d", id("", ""))], true).len(), 2);
    }
    #[test]
    fn grouping_and_stability() {
        let pins = [pin("p", id("", "p.exe"))];
        let w = [win(1, id("", "b.exe")), win(2, id("", "p.exe")), win(3, id("", "a.exe")), win(4, id("", "b.exe"))];
        let i = items(&pins, &w, true, &[]);
        assert_eq!(i.iter().map(|x| x.windows.clone()).collect::<Vec<_>>(), [vec![2], vec![1, 4], vec![3]]);
        // "a" becomes most recent, but icons keep their places.
        let w2 = [win(3, id("", "a.exe")), win(1, id("", "b.exe")), win(5, id("", "c.exe"))];
        let j = items(&pins, &w2, true, &i);
        assert_eq!(j.iter().map(|x| x.id.exe.as_str()).collect::<Vec<_>>(), ["p.exe", "b.exe", "a.exe", "c.exe"]);
        assert!(j[0].windows.is_empty() && j[0].pinned);
        assert_eq!(items(&pins, &w, false, &[]).len(), 1);
    }
}
