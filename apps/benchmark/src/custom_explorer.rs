//! vitrine-explorer on the native explorer datasets, timed the same way from outside the process.
use crate::dataset;
use crate::native::Out;
use crate::stats::Metric;
use crate::{Opts, Res};
use platform_windows::metrics::sample_process;
use platform_windows::window::pump_until;
use platform_windows::{ms_since, qpc};
use std::collections::HashSet;
use std::path::Path;
use std::process::{Child, Command};
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

fn windows() -> HashSet<isize> {
    let (mut s, mut prev) = (HashSet::new(), None);
    // SAFETY: enumeration by class; handles used only as identifiers.
    while let Ok(h) = unsafe { FindWindowExW(None, prev, w!("VitrineExplorer"), None) } {
        s.insert(h.0 as isize);
        prev = Some(h);
    }
    s
}

fn prop(h: HWND) -> usize {
    // SAFETY: integer property written by the app after presenting a frame.
    unsafe { GetPropW(h, w!("Vitrine.First")).0 as usize }
}

struct Sample {
    visible: f64,
    first: f64,
    full: f64,
    hwnd: HWND,
}

fn open(dir: &Path, n: usize) -> Res<(Sample, Child)> {
    let exe = std::env::current_exe()?.with_file_name("vitrine-explorer.exe");
    let before = windows();
    let t = qpc();
    let mut child = Command::new(exe).arg(dir).spawn()?;
    let mut h = HWND::default();
    let ok = pump_until(15_000.0, || {
        if let Some(x) = windows().difference(&before).next() {
            h = HWND(*x as _);
        }
        // SAFETY: foreign window, read-only.
        !h.0.is_null() && unsafe { IsWindowVisible(h) }.as_bool()
    });
    if !ok {
        let _ = child.kill();
        return Err("window did not appear".into());
    }
    let mut s = Sample { visible: ms_since(t), first: 0.0, full: 0.0, hwnd: h };
    let ok = pump_until(30_000.0, || {
        let k = prop(h);
        if k > 1 && s.first == 0.0 {
            s.first = ms_since(t);
        }
        k == n + 1
    });
    s.full = ms_since(t);
    if ok { Ok((s, child)) } else { Err(format!("never presented {n} entries").into()) }
}

fn close(h: HWND) {
    // SAFETY: window opened by this harness.
    unsafe {
        let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    pump_until(5000.0, || !unsafe { IsWindow(Some(h)) }.as_bool());
}

pub fn run(o: &Opts) -> Res<Vec<Metric>> {
    if !windows().is_empty() {
        return Err("close running vitrine-explorer windows first".into());
    }
    let mut out = Out { suite: "explorer", v: vec![] };
    let parking = o.data.join("parking");
    dataset::ensure_root(&o.data)?;
    std::fs::create_dir_all(&parking)?;
    for &n in &o.sizes {
        let (dir, m) = dataset::explorer(&o.data, n, o.seed)?;
        // The native side shows every generated entry; none of them is hidden.
        let n = m.top_level_entries;
        let iters = if n >= 100_000 { o.iterations.min(10) } else { o.iterations };
        println!("custom explorer {n}");
        for warm in [false, true] {
            // Warm: the process already runs with a parked window, like the native shell.
            let parked = if warm { Some(open(&parking, 0)?) } else { None };
            let (mut v, mut f, mut all, mut mem) = (vec![], vec![], vec![], vec![]);
            open(&dir, n).map(|(s, mut c)| {
                close(s.hwnd);
                let _ = c.wait();
            })?;
            for _ in 0..iters {
                let (s, mut c) = open(&dir, n)?;
                v.push(s.visible);
                f.push(s.first);
                all.push(s.full);
                if mem.is_empty() {
                    std::thread::sleep(Duration::from_millis(800));
                    let mut pid = 0;
                    // SAFETY: out pointer.
                    unsafe { GetWindowThreadProcessId(s.hwnd, Some(&mut pid)) };
                    mem.extend(sample_process(pid).and_then(|p| p.private_working_set).map(|x| x as f64 / 1048576.0));
                }
                close(s.hwnd);
                let _ = c.wait();
                pump_until(150.0, || false);
            }
            let case = if warm { format!("open-{n}") } else { format!("cold-open-{n}") };
            let note = if warm {
                "warm (process already running with one parked window, warm cache); first/full = after Present of a frame with those entries; software-estimated"
            } else {
                "process-cold, warm OS cache"
            };
            out.add(&case, "window_visible", "ms", v, note);
            out.add(&case, "first_items", "ms", f, note);
            out.add(&case, "full_enumeration", "ms", all, note);
            out.add(&case, "private_working_set", "MiB", mem, "whole vitrine-explorer process, single observation");
            if let Some((s, mut c)) = parked {
                close(s.hwnd);
                let _ = c.wait();
            }
        }
        // Resident, as Vitrine runs it: the process waits in the background without any window.
        let exe = std::env::current_exe()?.with_file_name("vitrine-explorer.exe");
        let mut host = Command::new(&exe).arg("--background").spawn()?;
        std::thread::sleep(Duration::from_secs(3));
        let (mut v, mut f, mut all) = (vec![], vec![], vec![]);
        for _ in 0..iters {
            let (s, mut c) = open(&dir, n)?;
            v.push(s.visible);
            f.push(s.first);
            all.push(s.full);
            close(s.hwnd);
            let _ = c.wait();
            pump_until(150.0, || false);
        }
        let note = "resident with no window (how Vitrine starts it), opened from a new process like a shortcut; warm cache; software-estimated";
        let case = format!("resident-open-{n}");
        out.add(&case, "window_visible", "ms", v, note);
        out.add(&case, "first_items", "ms", f, note);
        out.add(&case, "full_enumeration", "ms", all, note);
        let _ = Command::new(&exe).arg("--quit").status();
        let t = qpc();
        while matches!(host.try_wait(), Ok(None)) && ms_since(t) < 5000.0 {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = host.kill();
    }
    for m in &mut out.v {
        m.config = "B-custom".into();
    }
    Ok(out.v)
}
