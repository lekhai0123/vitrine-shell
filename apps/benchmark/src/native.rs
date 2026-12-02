//! Native Windows baselines (configuration A).
use crate::dataset::{self, Fnv};
use crate::stats::{Metric, Rng};
use crate::{Opts, Res};
use platform_windows::metrics::{Pdh, processes, sample_process, system_times};
use platform_windows::window::{TestWindow, pump_until};
use platform_windows::{ComApartment, ms_since, qpc, wide, wsearch::SystemIndex};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::*;
use windows::Win32::System::Search::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Shell::PropertiesSystem::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const A: &str = "A-native";

pub struct Out<'a> {
    pub suite: &'a str,
    pub v: Vec<Metric>,
}
impl Out<'_> {
    pub fn add(&mut self, case: &str, metric: &str, unit: &str, samples: Vec<f64>, note: &str) {
        self.push(case, metric, unit, samples, None, note)
    }
    pub fn na(&mut self, case: &str, metric: &str, why: &str) {
        self.push(case, metric, "", vec![], Some(why.into()), "")
    }
    fn push(&mut self, case: &str, metric: &str, unit: &str, samples: Vec<f64>, na: Option<String>, note: &str) {
        let na = if samples.is_empty() && na.is_none() { Some("no sample succeeded".into()) } else { na };
        self.v.push(Metric {
            suite: self.suite.into(),
            config: A.into(),
            case: case.into(),
            metric: metric.into(),
            unit: unit.into(),
            samples,
            na,
            note: note.into(),
            valid: true,
            commit: String::new(),
            run: String::new(),
        });
    }
}

// ---------------------------------------------------------------- Explorer

fn cabinets() -> HashSet<isize> {
    let mut s = HashSet::new();
    let mut prev = None;
    // SAFETY: enumeration by class; handles used only as identifiers.
    while let Ok(h) = unsafe { FindWindowExW(None, prev, w!("CabinetWClass"), None) } {
        s.insert(h.0 as isize);
        prev = Some(h);
    }
    s
}

/// IFolderView of the Explorer window `h`, if its view already exists.
fn folder_view(sw: &IShellWindows, h: HWND) -> Option<IFolderView> {
    // SAFETY: STA COM calls into the shell's automation model.
    unsafe {
        for i in (0..sw.Count().ok()?).rev() {
            let Ok(d) = sw.Item(&VARIANT::from(i)) else { continue };
            let Ok(b) = d.cast::<IWebBrowser2>() else { continue };
            if b.HWND().ok().map(|x| x.0) != Some(h.0 as isize) {
                continue;
            }
            let sb: IShellBrowser = b.cast::<IServiceProvider>().ok()?.QueryService(&SID_STopLevelBrowser).ok()?;
            return sb.QueryActiveShellView().ok()?.cast().ok();
        }
    }
    None
}

#[derive(Default)]
struct Open {
    visible: f64,
    first: f64,
    full: f64,
}

fn open_dir(sw: &IShellWindows, dir: &Path, expect: i32) -> Res<Open> {
    let before = cabinets();
    let path = wide(&dir.to_string_lossy());
    let t = qpc();
    // SAFETY: only the window created by this call is closed.
    unsafe {
        let mut i = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_FLAG_NO_UI,
            lpFile: PCWSTR(path.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        ShellExecuteExW(&mut i)?;
        let mut h = HWND::default();
        if !pump_until(15000.0, || {
            if let Some(x) = cabinets().difference(&before).next() {
                h = HWND(*x as _);
            }
            !h.0.is_null() && IsWindowVisible(h).as_bool()
        }) {
            return Err("Explorer window did not appear".into());
        }
        let mut o = Open { visible: ms_since(t), ..Default::default() };
        let done = pump_until(60000.0, || {
            let n = folder_view(sw, h).and_then(|v| v.ItemCount(SVGIO_ALLVIEW).ok()).unwrap_or(0);
            if n > 0 && o.first == 0.0 {
                o.first = ms_since(t);
            }
            n == expect
        });
        o.full = ms_since(t);
        let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
        pump_until(5000.0, || !IsWindow(Some(h)).as_bool());
        if done { Ok(o) } else { Err(format!("item count never reached {expect}").into()) }
    }
}

pub fn explorer(o: &Opts) -> Res<Vec<Metric>> {
    let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
    // SAFETY: COM activation.
    let sw: IShellWindows = unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)? };
    let mut out = Out { suite: "explorer", v: vec![] };
    for &n in &o.sizes {
        let (dir, m) = dataset::explorer(&o.data, n, o.seed)?;
        let case = format!("open-{n}");
        let iters = if n >= 100_000 { o.iterations.min(10) } else { o.iterations };
        println!("explorer {case}: {iters} iterations");
        if let Err(e) = open_dir(&sw, &dir, m.top_level_entries as i32) {
            out.na(&case, "full_enumeration", &format!("warm-up failed: {e}"));
            continue;
        }
        let (mut a, mut b, mut c, mut fails) = (vec![], vec![], vec![], 0);
        for _ in 0..iters {
            match open_dir(&sw, &dir, m.top_level_entries as i32) {
                Ok(x) => {
                    a.push(x.visible);
                    b.push(x.first);
                    c.push(x.full);
                }
                Err(_) => fails += 1,
            }
            pump_until(150.0, || false);
        }
        let note = format!(
            "warm (shell already running, warm cache); software-estimated; view mode = Explorer's remembered mode; failures {fails}/{iters}"
        );
        out.add(&case, "window_visible", "ms", a, &note);
        out.add(&case, "first_items", "ms", b, &note);
        out.add(&case, "full_enumeration", "ms", c, &note);
        // Floor: what the file system alone costs, same directory.
        let mut f = vec![];
        for _ in 0..iters {
            let t = qpc();
            let k = std::fs::read_dir(&dir)?.filter(|e| e.is_ok()).count();
            f.push(ms_since(t));
            assert_eq!(k, m.top_level_entries);
        }
        out.add(&case, "fs_enumeration_floor", "ms", f, "std::fs::read_dir only, no UI; reference lower bound");
    }
    out.na("process-cold-start", "window_visible", "explorer.exe is the running shell; a process-cold start would require killing it, which this harness never does");
    file_ops(o, &mut out)?;
    Ok(out.v)
}

fn hash_dir(d: &Path) -> Res<u64> {
    let mut names: Vec<_> = std::fs::read_dir(d)?.flatten().map(|e| e.path()).collect();
    names.sort();
    let mut h = Fnv::new();
    for p in names {
        h.add(p.file_name().unwrap_or_default().to_string_lossy().as_bytes());
        h.add(&std::fs::read(&p)?);
    }
    Ok(h.0)
}

fn item(p: &Path) -> Result<IShellItem> {
    // SAFETY: NUL-terminated HSTRING.
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(p.as_os_str()), None) }
}

/// IFileOperation workload on 100 x 16 KiB files, verified by content hash.
fn file_ops(o: &Opts, out: &mut Out) -> Res<()> {
    let root = o.data.join("fileops");
    dataset::ensure_root(&o.data)?;
    let (src, dst, dst2) = (root.join("src"), root.join("dst"), root.join("dst2"));
    let _ = std::fs::remove_dir_all(&root);
    for d in [&src, &dst, &dst2] {
        std::fs::create_dir_all(d)?;
    }
    let mut r = Rng(o.seed);
    for i in 0..100 {
        std::fs::write(src.join(format!("tệp {i:03}.bin")), r.next().to_le_bytes().repeat(2048))?;
    }
    let want = hash_dir(&src)?;
    let (mut c, mut m, mut rn, mut del) = (vec![], vec![], vec![], vec![]);
    for _ in 0..o.iterations {
        // SAFETY: operations limited to paths under the benchmark root.
        unsafe {
            let new = || -> Result<IFileOperation> {
                let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
                op.SetOperationFlags(FOF_NO_UI)?;
                Ok(op)
            };
            let files = |d: &Path| -> Res<Vec<IShellItem>> {
                std::fs::read_dir(d)?.flatten().map(|e| Ok(item(&e.path())?)).collect()
            };
            let t = qpc();
            let op = new()?;
            for f in files(&src)? {
                op.CopyItem(&f, &item(&dst)?, None, None)?;
            }
            op.PerformOperations()?;
            c.push(ms_since(t));
            if hash_dir(&dst)? != want {
                return Err("copy verification failed".into());
            }
            let t = qpc();
            let op = new()?;
            for f in files(&dst)? {
                op.MoveItem(&f, &item(&dst2)?, None, None)?;
            }
            op.PerformOperations()?;
            m.push(ms_since(t));
            if hash_dir(&dst2)? != want || std::fs::read_dir(&dst)?.count() != 0 {
                return Err("move verification failed".into());
            }
            let t = qpc();
            let op = new()?;
            for (i, f) in files(&dst2)?.iter().enumerate() {
                op.RenameItem(f, &HSTRING::from(format!("r{i:03}.bin")), None)?;
            }
            op.PerformOperations()?;
            rn.push(ms_since(t));
            let t = qpc();
            let op = new()?;
            for f in files(&dst2)? {
                op.DeleteItem(&f, None)?;
            }
            op.PerformOperations()?;
            del.push(ms_since(t));
            if std::fs::read_dir(&dst2)?.count() != 0 {
                return Err("delete verification failed".into());
            }
        }
    }
    let note = "IFileOperation, 100 files x 16 KiB, no UI; content hash verified every iteration";
    out.add("fileop-copy-100", "duration", "ms", c, note);
    out.add("fileop-move-100", "duration", "ms", m, note);
    out.add("fileop-rename-100", "duration", "ms", rn, note);
    out.add("fileop-delete-100", "duration", "ms", del, "permanent delete inside the benchmark root");
    out.na("fileop-recycle-100", "duration", "would place benchmark files in the user's Recycle Bin");
    Ok(())
}

// ---------------------------------------------------------------- Search

/// (case, SQL predicate on System.FileName, ground truth)
pub type Query = (&'static str, String, fn(&str) -> bool);

pub fn queries() -> Vec<Query> {
    vec![
        (
            "exact",
            "System.FileName = 'vtrb design archive 0000000.txt' OR System.FileName LIKE 'vtrb design archive%'".into(),
            |n| n.starts_with("vtrb design archive"),
        ),
        ("prefix", "System.FileName LIKE 'vtrb report%'".into(), |n| n.starts_with("vtrb report")),
        ("substring", "System.FileName LIKE '%archive 00000%'".into(), |n| n.contains("archive 00000")),
        ("vietnamese", "System.FileName LIKE 'vtrb Báo cáo%'".into(), |n| n.starts_with("vtrb Báo cáo")),
        ("cjk", "System.FileName LIKE 'vtrb 資料%'".into(), |n| n.starts_with("vtrb 資料")),
        ("no-result", "System.FileName LIKE 'vtrb zzqx%'".into(), |_| false),
    ]
}

pub fn search(o: &Opts) -> Res<Vec<Metric>> {
    let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
    let mut out = Out { suite: "search", v: vec![] };
    let n = o.search_size;
    // The index only covers included scopes, so this dataset lives under the profile.
    let root = std::path::PathBuf::from(std::env::var("USERPROFILE")?).join("VitrineBench");
    // SAFETY: COM out params.
    let (included, st, why) = unsafe {
        let m: ISearchManager = CoCreateInstance(&CSearchManager, None, CLSCTX_ALL)?;
        let cat = m.GetCatalog(w!("SystemIndex"))?;
        let (mut s, mut p) = Default::default();
        cat.GetCatalogStatus(&mut s, &mut p)?;
        let url = format!("file:///{}", root.display());
        (cat.GetCrawlScopeManager()?.IncludedInCrawlScope(&HSTRING::from(url))?.as_bool(), s.0, p.0)
    };
    println!("search: scope included={included}, catalog status={st}, paused reason={why}");
    if !included {
        out.na("all", "latency", "benchmark directory is outside the index scope and the scope is not modified");
        return Ok(out.v);
    }
    let (dir, names) = dataset::search(&root, n, o.seed)?;
    let idx = SystemIndex::open()?;
    let scope = format!("SCOPE='file:{}'", dir.display().to_string().replace('\\', "/"));
    let t = qpc();
    let mut have = 0;
    while ms_since(t) < o.index_wait_s * 1000.0 {
        have = idx
            .query(&format!(
                "SELECT System.ItemPathDisplay FROM SystemIndex WHERE {scope} AND System.FileName LIKE 'vtrb %'"
            ))?
            .len();
        if have >= n {
            break;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    let cover = have as f64 / n as f64;
    let state = format!(
        "catalog status {st}, paused reason {why}, index coverage {have}/{n} after {:.0} s",
        ms_since(t) / 1000.0
    );
    println!("search: {state}");
    out.add("index", "coverage", "ratio", vec![cover], &state);
    if have >= n {
        out.add(
            "index",
            "time_to_full_coverage",
            "s",
            vec![ms_since(t) / 1000.0],
            "from end of file creation; single observation, 2 s polling",
        );
    } else {
        out.na("index", "time_to_full_coverage", &format!("not reached: {state}"));
    }
    if have < n {
        // Latency over a partial index and recall against it would both be meaningless.
        for (case, ..) in queries() {
            out.na(case, "complete_result_latency", &format!("index not complete: {state}"));
        }
        return Ok(out.v);
    }
    for (case, pred, truth) in queries() {
        let expect: HashSet<&str> = names.iter().map(String::as_str).filter(|n| truth(n)).collect();
        let sql = format!("SELECT System.FileName FROM SystemIndex WHERE {scope} AND ({pred})");
        let mut lat = vec![];
        let mut got: HashSet<String> = HashSet::new();
        for i in 0..o.iterations + 1 {
            let t = qpc();
            let rows = idx.query(&sql)?;
            if i > 0 {
                lat.push(ms_since(t));
            }
            got = rows.into_iter().collect();
        }
        let hit = expect.iter().filter(|e| got.contains(**e)).count();
        let extra = got.iter().filter(|g| !expect.contains(g.as_str())).count();
        let note = format!(
            "filename query, indexed scope, complete result set; expected {}, correct {hit}, unexpected {extra}; {state}",
            expect.len()
        );
        out.add(case, "complete_result_latency", "ms", lat, &note);
        if !expect.is_empty() {
            out.add(case, "recall", "ratio", vec![hit as f64 / expect.len() as f64], &note);
        }
    }
    out.na(
        "fuzzy",
        "complete_result_latency",
        "Windows Search has no typo-tolerant filename matching; feature absent, not a failure",
    );
    out.na(
        "activation",
        "ui_latency",
        "native Search UI start cannot be timed reliably by public API; only the index backend is measured",
    );
    Ok(out.v)
}

// ---------------------------------------------------------------- Taskbar

const PKEY_APPID: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3), pid: 5 };

pub fn spawn_windows(
    n: usize,
) -> (std::sync::mpsc::Receiver<Vec<isize>>, std::sync::Arc<std::sync::atomic::AtomicBool>, std::thread::JoinHandle<()>)
{
    let (tx, rx) = std::sync::mpsc::channel();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let s = stop.clone();
    let j = std::thread::spawn(move || {
        let Ok(_com) = ComApartment::new(COINIT_APARTMENTTHREADED) else { return };
        let mut ws = vec![];
        for i in 0..n {
            let off = 40 + (i as i32 % 10) * 24;
            let Ok(w) = TestWindow::new(
                WS_EX_APPWINDOW,
                WS_OVERLAPPEDWINDOW,
                &format!("VitrineBench{i:02}"),
                (off, off, 320, 200),
            ) else {
                continue;
            };
            // SAFETY: distinct AppUserModelIDs give one taskbar button per window.
            unsafe {
                if let Ok(ps) = SHGetPropertyStoreForWindow::<IPropertyStore>(w.0) {
                    let v = PROPVARIANT::from(format!("Vitrine.Bench.{i:02}").as_str());
                    let _ = ps.SetValue(&PKEY_APPID, &v);
                }
                let _ = ShowWindow(w.0, SW_SHOWNOACTIVATE);
            }
            ws.push(w);
        }
        let _ = tx.send(ws.iter().map(|w| w.0.0 as isize).collect());
        pump_until(300_000.0, || s.load(std::sync::atomic::Ordering::Relaxed));
    });
    (rx, stop, j)
}

pub fn taskbar(o: &Opts) -> Res<Vec<Metric>> {
    let _com = ComApartment::new(COINIT_MULTITHREADED)?;
    let mut out = Out { suite: "dock", v: vec![] };
    for n in [10usize, 25] {
        let (rx, stop, j) = spawn_windows(n);
        let hs = rx.recv()?;
        std::thread::sleep(Duration::from_millis(1500));
        let case = format!("switch-{n}-windows");
        println!("taskbar {case}");
        let r = (|| -> Res<(Vec<f64>, usize)> {
            // SAFETY: UIA client calls on an MTA thread; windows pump on another thread.
            unsafe {
                let a: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_ALL)?;
                let bar = a.ElementFromHandle(FindWindowW(w!("Shell_TrayWnd"), None)?)?;
                let all = bar.FindAll(TreeScope_Descendants, &a.CreateTrueCondition()?)?;
                let mut btn: HashMap<isize, IUIAutomationInvokePattern> = HashMap::new();
                for k in 0..all.Length()? {
                    let e = all.GetElement(k)?;
                    // Combined buttons are named after the app; AutomationId carries the AppUserModelID.
                    let id = e.CurrentAutomationId()?.to_string();
                    if let Some(i) = id
                        .rsplit_once("Vitrine.Bench.")
                        .map(|s| s.1)
                        .and_then(|s| s.get(..2))
                        .and_then(|s| s.parse::<usize>().ok())
                        && let (Some(h), Ok(p)) = (hs.get(i), e.GetCurrentPatternAs(UIA_InvokePatternId))
                    {
                        btn.insert(*h, p);
                    }
                }
                let found = btn.len();
                if found < 2 {
                    return Err(format!("only {found} taskbar buttons found").into());
                }
                let mut keys: Vec<isize> = btn.keys().copied().collect();
                keys.sort();
                let (mut lat, mut r, mut last) = (vec![], Rng(o.seed), 0isize);
                while lat.len() < o.iterations.max(30) {
                    let k = keys[r.below(keys.len())];
                    if k == last {
                        continue;
                    }
                    last = k;
                    let t = qpc();
                    btn[&k].Invoke()?;
                    let ok = pump_until(3000.0, || GetForegroundWindow().0 as isize == k);
                    if !ok {
                        return Err("foreground did not change within 3 s".into());
                    }
                    lat.push(ms_since(t));
                    std::thread::sleep(Duration::from_millis(80));
                }
                Ok((lat, found))
            }
        })();
        match r {
            Ok((lat, f)) => out.add(&case, "switch_latency", "ms", lat, &format!("UIA Invoke on taskbar button to foreground change, includes UIA overhead and ~1 ms polling; {f}/{n} buttons")),
            Err(e) => out.na(&case, "switch_latency", &e.to_string()),
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = j.join();
    }
    out.na(
        "memory",
        "private_working_set",
        "the native taskbar lives inside explorer.exe and cannot be separated from it",
    );
    out.na("hover-magnification", "frame_time", "feature does not exist in the native taskbar");
    Ok(out.v)
}

// ---------------------------------------------------------------- Idle

const WATCH: [&str; 7] = [
    "explorer.exe",
    "dwm.exe",
    "SearchIndexer.exe",
    "SearchApp.exe",
    "StartMenuExperienceHost.exe",
    "ShellExperienceHost.exe",
    "benchmark.exe",
];
const GPU: &str = "\\GPU Engine(*)\\Utilization Percentage";
const GMEM: &str = "\\GPU Process Memory(*)\\Dedicated Usage";
const GSH: &str = "\\GPU Process Memory(*)\\Shared Usage";
const CSW: &str = "\\System\\Context Switches/sec";

pub fn idle(o: &Opts) -> Res<Vec<Metric>> {
    let mut out = Out { suite: "idle", v: vec![] };
    let cpus = std::thread::available_parallelism()?.get() as f64;
    let pids: Vec<(u32, String)> =
        processes().into_iter().filter(|p| WATCH.contains(&p.name.as_str())).map(|p| (p.pid, p.name)).collect();
    let pdh = Pdh::new(&[GPU, GMEM, GSH, CSW])?;
    let mut s: HashMap<(String, &str), Vec<f64>> = HashMap::new();
    let mut last: HashMap<u32, (f64, f64)> = HashMap::new();
    let mut sys = system_times().ok_or("GetSystemTimes failed")?;
    let start = qpc();
    println!("idle: sampling {} s", o.duration_s);
    let mut first = true;
    while ms_since(start) < o.duration_s * 1000.0 {
        std::thread::sleep(Duration::from_secs(1));
        let now = system_times().ok_or("GetSystemTimes failed")?;
        let dt = now.1 - sys.1;
        if dt > 0.0 {
            s.entry(("system".into(), "cpu|%")).or_default().push((1.0 - (now.0 - sys.0) / dt) * 100.0);
        }
        sys = now;
        pdh.collect();
        // Same-named processes are summed per tick.
        let mut tick: HashMap<(String, &str), f64> = HashMap::new();
        for (pid, name) in &pids {
            let Some(p) = sample_process(*pid) else { continue };
            let mut add = |k: &'static str, v: Option<f64>| {
                if let Some(v) = v {
                    *tick.entry((name.clone(), k)).or_default() += v;
                }
            };
            if let Some(c) = p.cpu_s
                && let Some((t0, c0)) = last.insert(*pid, (p.t, c))
            {
                add("cpu|% of all cores", Some((c - c0) / (p.t - t0) / cpus * 100.0));
            }
            add("working_set|MiB", p.working_set.map(|x| x as f64 / 1048576.0));
            add("private_working_set|MiB", p.private_working_set.map(|x| x as f64 / 1048576.0));
            add("private_bytes|MiB", p.private_bytes.map(|x| x as f64 / 1048576.0));
            add("handles|count", p.handles.map(f64::from));
            add("gdi_objects|count", p.gdi.map(f64::from));
            add("user_objects|count", p.user.map(f64::from));
        }
        if !first {
            let pid_of = |inst: &str| {
                inst.strip_prefix("pid_").and_then(|r| r.split('_').next()).and_then(|x| x.parse::<u32>().ok())
            };
            for (path, k, div) in [
                (GPU, "gpu_engines_sum|%", 1.0),
                (GMEM, "gpu_dedicated|MiB", 1048576.0),
                (GSH, "gpu_shared|MiB", 1048576.0),
            ] {
                let Some(v) = pdh.values(path) else { continue };
                for (inst, x) in v {
                    if let Some((_, n)) = pid_of(&inst).and_then(|p| pids.iter().find(|q| q.0 == p)) {
                        *tick.entry((n.clone(), k)).or_default() += x / div;
                    }
                }
            }
            if let Some(v) = pdh.values(CSW) {
                *tick.entry(("system".into(), "context_switches|per s")).or_default() +=
                    v.iter().map(|x| x.1).sum::<f64>();
            }
        }
        first = false;
        for (k, v) in tick {
            s.entry(k).or_default().push(v);
        }
    }
    let mut keys: Vec<_> = s.into_iter().collect();
    keys.sort_by(|a, b| a.0.cmp(&b.0));
    for ((case, k), v) in keys {
        let (m, u) = k.split_once('|').unwrap_or((k, ""));
        out.add(&case, m, u, v, "1 Hz samples; user's other applications were running (uncontrolled background). explorer.exe covers taskbar, desktop and file windows together");
    }
    for n in WATCH {
        if !pids.iter().any(|p| p.1 == n) {
            out.na(n, "all", "process not running");
        }
    }
    if !out.v.iter().any(|m| m.case == "dwm.exe" && m.metric == "private_working_set") {
        out.na(
            "dwm.exe",
            "private_working_set",
            "access denied without elevation (dwm.exe runs under a different account)",
        );
    }
    out.na("power", "package_power", "no telemetry source available without a driver");
    Ok(out.v)
}
