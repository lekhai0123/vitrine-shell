//! Custom search measurements on the same names, queries and ground truth as the native suite.
use crate::dataset;
use crate::native::queries;
use crate::stats::Metric;
use crate::{Opts, Res};
use platform_windows::metrics::sample_process;
use platform_windows::window::pump_until;
use platform_windows::{ComApartment, ms_since, qpc};
use search_engine::crawl::{Scope, crawl};
use search_engine::index::{Builder, Index, ROOT};
use search_engine::score::Query;
use search_engine::{Config, Engine, Part};
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::channel;
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::COINIT_MULTITHREADED;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

const CFG: &str = "B-custom";

struct Out(Vec<Metric>);
impl Out {
    fn add(&mut self, case: &str, metric: &str, unit: &str, samples: Vec<f64>, note: &str) {
        let na = samples.is_empty().then(|| note.to_string());
        self.0.push(Metric {
            suite: "search".into(),
            config: CFG.into(),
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

const WORDS: [&str; 10] =
    ["module", "icon", "vendor", "cache", "thư mục", "component", "kernel", "assets", "index", "layout"];

fn catalog_items() -> Option<usize> {
    use windows::Win32::System::Com::*;
    use windows::Win32::System::Search::*;
    // SAFETY: COM initialised by the caller.
    unsafe {
        let m: ISearchManager = CoCreateInstance(&CSearchManager, None, CLSCTX_ALL).ok()?;
        usize::try_from(m.GetCatalog(w!("SystemIndex")).ok()?.NumberOfItems().ok()?).ok()
    }
}

/// User-visible query text for each native SQL case.
fn text(case: &str) -> &'static str {
    match case {
        "exact" => "vtrb design archive",
        "prefix" => "vtrb report",
        "substring" => "archive 00000",
        "vietnamese" => "vtrb Báo cáo",
        "cjk" => "vtrb 資料",
        _ => "vtrb zzqx",
    }
}

pub fn search(o: &Opts) -> Res<Vec<Metric>> {
    let _com = ComApartment::new(COINIT_MULTITHREADED)?;
    let mut out = Out(vec![]);
    let root = Path::new(&std::env::var("USERPROFILE")?).join("VitrineBench");
    let (dir, names) = dataset::search(&root, o.search_size, o.seed)?;
    let state = std::env::temp_dir().join(format!("vitrine-bench-{}", std::process::id()));
    std::fs::create_dir_all(&state)?;
    let r = (|| -> Res<()> {
        index(o, &dir, &names, &state, &mut out)?;
        engine(o, &dir, &names, &state, &mut out)?;
        scale(o, &state, &mut out)?;
        ui(o, &state, &mut out)
    })();
    let _ = std::fs::remove_dir_all(&state);
    r?;
    Ok(out.0)
}

fn index(o: &Opts, dir: &Path, names: &[String], state: &Path, out: &mut Out) -> Res<()> {
    let scope = Scope { roots: vec![dir.into()], exclude_names: vec![], max_entries: 4_000_000 };
    let file = state.join("cmp.bin");
    for (case, throttled) in [("index-build-normal", false), ("index-build-background", true)] {
        let mut v = vec![];
        for _ in 0..5 {
            let t = qpc();
            let (b, _) = crawl(&scope, throttled, &AtomicBool::new(false)).ok_or("stopped")?;
            b.write(&file)?;
            v.push(ms_since(t) / 1000.0);
        }
        out.add(case, "duration", "s", v, &format!("{} files, warm file cache, crawl + write + fsync", names.len()));
    }
    // Same population as the native side: pad with unrelated names up to the live catalog size.
    let total = catalog_items().unwrap_or(400_000).max(names.len());
    let (mut b, _) = crawl(&scope, false, &AtomicBool::new(false)).ok_or("stopped")?;
    let filler = b.push("C:\\filler", ROOT, true).ok_or("builder full")?;
    let mut r = crate::stats::Rng(o.seed ^ 0xF111);
    while b.len() < total {
        let (x, y) = (r.next(), r.below(WORDS.len()));
        b.push(
            &format!(
                "{}_{}{:08x}.{}",
                WORDS[y],
                WORDS[r.below(WORDS.len())],
                x as u32,
                ["dll", "js", "png", "py"][x as usize % 4]
            ),
            filler,
            false,
        )
        .ok_or("builder full")?;
    }
    println!("custom index population: {total} (live Windows Search catalog size)");
    b.write(&file)?;
    let idx = Index::open(&file)?;
    let size = std::fs::metadata(&file)?.len() as f64 / 1048576.0;
    let sample = names.len().min(1000);
    let found = names
        .iter()
        .take(sample)
        .filter(|n| idx.search(&Query::new(n), 1, &|| false).first().is_some_and(|m| idx.name(m.id) == n.as_str()));
    let cover = found.count() as f64 / sample as f64;
    out.add("index", "coverage", "ratio", vec![cover], &format!("share of {sample} names found by exact query"));
    out.add("index", "storage", "MiB", vec![size], "memory-mapped file");
    for (case, _, truth) in queries() {
        let q = Query::new(text(case));
        let expect: HashSet<&str> = names.iter().map(String::as_str).filter(|n| truth(n)).collect();
        let (mut lat, mut got) = (vec![], HashSet::new());
        for i in 0..o.iterations + 1 {
            let t = qpc();
            let rows: Vec<String> =
                idx.search(&q, names.len(), &|| false).iter().map(|m| idx.name(m.id).to_string()).collect();
            if i > 0 {
                lat.push(ms_since(t));
            }
            got = rows.into_iter().collect();
        }
        let hit = expect.iter().filter(|e| got.contains(**e)).count();
        let note = format!(
            "filename query, local index of {total} entries, complete result set with names; expected {}, correct {hit}, extra {} (tokens match anywhere, so extras are legitimate fuzzy supersets)",
            expect.len(),
            got.len() - hit
        );
        out.add(case, "complete_result_latency", "ms", lat, &note);
        if !expect.is_empty() {
            out.add(case, "recall", "ratio", vec![hit as f64 / expect.len() as f64], &note);
        }
    }
    let q = Query::new("vtrb desgin archive");
    let (mut lat, mut n) = (vec![], 0);
    for _ in 0..o.iterations {
        let t = qpc();
        n = idx.search(&q, names.len(), &|| false).len();
        lat.push(ms_since(t));
    }
    let want = names.iter().filter(|n| n.contains("design") && n.contains("archive")).count();
    out.add(
        "fuzzy",
        "complete_result_latency",
        "ms",
        lat,
        &format!("one transposition, index of {total}; {n} results, {want} intended"),
    );
    out.add("fuzzy", "recall", "ratio", vec![n.min(want) as f64 / want.max(1) as f64], "result count / intended count");
    Ok(())
}

fn engine(o: &Opts, dir: &Path, names: &[String], state: &Path, out: &mut Out) -> Res<()> {
    let (tx, rx) = channel();
    let tx = std::sync::Mutex::new(tx);
    let scope = Scope { roots: vec![dir.into()], exclude_names: vec![], max_entries: 4_000_000 };
    let cfg = Config { scope, use_windows_search: false, history: false, ..Config::default() };
    let e = Engine::start(cfg, &state.join("engine"), move |r| {
        if let Ok(t) = tx.lock() {
            let _ = t.send(r);
        }
    })?;
    let t = qpc();
    while e.status().entries < names.len() || e.status().building {
        if ms_since(t) > 120_000.0 {
            return Err("engine never became ready".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    for case in ["exact", "prefix", "vietnamese", "no-result"] {
        let mut v = vec![];
        for _ in 0..o.iterations.max(30) {
            let g = e.query(text(case));
            loop {
                let r = rx.recv_timeout(Duration::from_secs(10))?;
                if r.generation == g && r.part == Part::Local {
                    v.push(r.latency_ms);
                    break;
                }
            }
        }
        out.add(
            case,
            "engine_first_results",
            "ms",
            v,
            "query() to reply callback: calculator, apps, settings, index, top 40, existence verified on disk",
        );
    }
    // Rapid typing: 12 keystrokes, 5 ms apart; only the last must answer.
    let (mut v, mut replies) = (vec![], 0usize);
    let full = "vtrb report arch";
    for _ in 0..o.iterations {
        let mut g = 0;
        for i in 5..=full.len() {
            g = e.query(&full[..i]);
            std::thread::sleep(Duration::from_millis(5));
        }
        loop {
            let r = rx.recv_timeout(Duration::from_secs(10))?;
            replies += 1;
            if r.generation == g {
                v.push(r.latency_ms);
                break;
            }
        }
    }
    out.add(
        "rapid-typing",
        "last_query_latency",
        "ms",
        v,
        &format!("12 keystrokes 5 ms apart; {replies} replies over {} bursts", o.iterations),
    );
    // Freshness: file creation to first query that returns it.
    let mut v = vec![];
    for i in 0..o.iterations.min(30) {
        let name = format!("vtrbfresh{i:04}");
        let p = dir.join(format!("{name}.tmp"));
        let t = qpc();
        std::fs::write(&p, b"")?;
        'wait: loop {
            let g = e.query(&name);
            loop {
                let r = rx.recv_timeout(Duration::from_secs(10))?;
                if r.generation == g {
                    if r.hits.iter().any(|h| h.title.starts_with(&name)) {
                        v.push(ms_since(t));
                        break 'wait;
                    }
                    break;
                }
            }
            if ms_since(t) > 10_000.0 {
                break;
            }
        }
        std::fs::remove_file(&p)?;
    }
    out.add("index", "freshness", "ms", v, "file creation to appearing in results, via change notification");
    Ok(())
}

/// Pure index scaling with synthetic names; no files are created.
fn scale(o: &Opts, state: &Path, out: &mut Out) -> Res<()> {
    for n in [1_000usize, 10_000, 100_000, 1_000_000] {
        let case = format!("scale-{n}");
        let mut b = Builder::default();
        let r = b.push("C:\\synthetic", ROOT, true).ok_or("builder full")?;
        for name in dataset::search_names(n, o.seed) {
            b.push(&name, r, false).ok_or("builder full")?;
        }
        let f = state.join("scale.bin");
        let t = qpc();
        b.write(&f)?;
        out.add(&case, "write", "ms", vec![ms_since(t)], "single observation");
        let before = sample_process(std::process::id());
        let t = qpc();
        let idx = Index::open(&f)?;
        out.add(&case, "open_and_verify", "ms", vec![ms_since(t)], "checksum over the whole file; single observation");
        out.add(&case, "storage", "MiB", vec![idx.file_size() as f64 / 1048576.0], "");
        for (name, q) in [
            ("rare", "archive 0000001"),
            ("common", "vtrb"),
            ("vietnamese", "bao cao"),
            ("none", "zzqx"),
            ("typo", "archvie 0000001"),
        ] {
            let q = Query::new(q);
            let mut v = vec![];
            for _ in 0..o.iterations {
                let t = qpc();
                std::hint::black_box(idx.search(&q, 40, &|| false));
                v.push(ms_since(t));
            }
            out.add(&case, &format!("top40_{name}"), "ms", v, "index only, synthetic names");
        }
        if let (Some(a), Some(b)) = (before, sample_process(std::process::id()))
            && let (Some(x), Some(y)) = (a.private_bytes, b.private_bytes)
        {
            out.add(
                &case,
                "private_bytes_delta",
                "MiB",
                vec![(y as f64 - x as f64) / 1048576.0],
                "harness process; mapped pages are not private",
            );
        }
    }
    Ok(())
}

fn tap(keys: &[VIRTUAL_KEY]) {
    let mk = |k: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: k,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                ..Default::default()
            },
        },
    };
    let mut v: Vec<INPUT> = keys.iter().map(|k| mk(*k, false)).collect();
    v.extend(keys.iter().rev().map(|k| mk(*k, true)));
    // SAFETY: well-formed INPUT array.
    unsafe {
        SendInput(&v, size_of::<INPUT>() as i32);
    }
}

/// Real search.exe toggled with real key presses.
fn ui(o: &Opts, state: &Path, out: &mut Out) -> Res<()> {
    let exe = std::env::current_exe()?.with_file_name("search.exe");
    let data = state.join("ui");
    std::fs::create_dir_all(&data)?;
    // Own hotkey so a user's running instance or configuration is not touched.
    let set = serde_json::json!({"hotkeys": ["Ctrl+Alt+Shift+F11"], "preset": "balanced",
        "engine": {"use_windows_search": true, "use_local_index": false, "history": false}});
    std::fs::write(data.join("search.json"), set.to_string())?;
    // SAFETY: lookups only.
    if unsafe { FindWindowW(w!("VitrineSearch"), None) }.is_ok() {
        out.add("ui", "activation", "ms", vec![], "a search.exe instance is already running; UI part skipped");
        return Ok(());
    }
    let stats = state.join("ui.json");
    let t = qpc();
    let mut child = std::process::Command::new(&exe).arg("--data").arg(&data).arg("--stats").arg(&stats).spawn()?;
    let mut hwnd = HWND::default();
    let found = pump_until(10_000.0, || {
        // SAFETY: lookup only.
        hwnd = unsafe { FindWindowW(w!("VitrineSearch"), None) }.unwrap_or_default();
        !hwnd.0.is_null()
    });
    let r = (|| -> Res<()> {
        if !found {
            return Err("search window not found".into());
        }
        out.add(
            "ui",
            "process_start_to_window",
            "ms",
            vec![ms_since(t)],
            "process-cold, warm OS cache; single observation",
        );
        std::thread::sleep(Duration::from_secs(3));
        let pid = child.id();
        let mem = |p: u32| sample_process(p).and_then(|s| s.private_working_set).map(|x| x as f64 / 1048576.0);
        out.add(
            "ui",
            "private_ws_hidden_before_use",
            "MiB",
            mem(pid).into_iter().collect(),
            "Windows Search runs in its own service and is not included",
        );
        let keys = [VK_CONTROL, VK_MENU, VK_SHIFT, VK_F11];
        let (mut vis, mut fails) = (vec![], 0);
        for _ in 0..o.iterations.max(30) {
            let t = qpc();
            tap(&keys);
            // SAFETY: foreign window, read-only.
            if pump_until(2000.0, || unsafe { IsWindowVisible(hwnd) }.as_bool()) {
                vis.push(ms_since(t));
            } else {
                fails += 1;
            }
            std::thread::sleep(Duration::from_millis(120));
            for k in [VK_R, VK_E] {
                tap(&[k]);
                std::thread::sleep(Duration::from_millis(60));
            }
            tap(&keys);
            // SAFETY: as above.
            pump_until(2000.0, || !unsafe { IsWindowVisible(hwnd) }.as_bool());
            std::thread::sleep(Duration::from_millis(80));
        }
        out.add(
            "ui",
            "key_to_visible",
            "ms",
            vis,
            &format!("SendInput to IsWindowVisible, about 1 ms polling, software-estimated; failures {fails}"),
        );
        std::thread::sleep(Duration::from_secs(2));
        out.add(
            "ui",
            "private_ws_hidden_after_use",
            "MiB",
            mem(pid).into_iter().collect(),
            "after the activation loop, hidden",
        );
        let a = sample_process(pid).ok_or("process gone")?;
        std::thread::sleep(Duration::from_secs(10));
        let b = sample_process(pid).ok_or("process gone")?;
        let cores = std::thread::available_parallelism()?.get() as f64;
        if let (Some(x), Some(y)) = (a.cpu_s, b.cpu_s) {
            out.add("ui", "cpu_hidden", "% of all cores", vec![(y - x) / (b.t - a.t) / cores * 100.0], "10 s hidden");
        }
        out.add("ui", "handles_hidden", "count", b.handles.map(f64::from).into_iter().collect(), "");
        Ok(())
    })();
    // SAFETY: our own child's window.
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    let t = qpc();
    while child.try_wait()?.is_none() {
        if ms_since(t) > 5000.0 {
            child.kill()?;
            return Err("search.exe did not exit on WM_CLOSE".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    r?;
    let j: serde_json::Value = serde_json::from_slice(&std::fs::read(&stats)?)?;
    let arr = |k: &str| -> Vec<f64> { j[k].as_array().into_iter().flatten().filter_map(|x| x.as_f64()).collect() };
    out.add(
        "ui",
        "activation",
        "ms",
        arr("activation_ms"),
        "hotkey message to panel composed (DwmFlush), software-estimated",
    );
    out.add(
        "ui",
        "keystroke_first_reply",
        "ms",
        arr("first_result_ms"),
        "engine-side latency of the first reply per query, real catalog",
    );
    out.add("ui", "keystroke_complete", "ms", arr("complete_ms"), "both backends replied, real Windows Search catalog");
    Ok(())
}
