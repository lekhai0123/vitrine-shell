//! Launchpad opening: a new process for every opening (how it worked before it stayed resident) against the
//! resident window. Everything goes through window messages; no key press or mouse input is sent.
use crate::stats::Metric;
use crate::{Opts, Res};
use platform_windows::metrics::sample_process;
use platform_windows::window::pump_until;
use platform_windows::{ms_since, qpc};
use std::path::Path;
use std::process::{Child, Command};
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

const CFG: &str = "B-custom";
const TOGGLE: u32 = ui::appearance::LAUNCHPAD_TOGGLE;
const EXIT: u32 = ui::appearance::LAUNCHPAD_EXIT;

struct Out(Vec<Metric>);
impl Out {
    fn add(&mut self, case: &str, metric: &str, unit: &str, samples: Vec<f64>, note: &str) {
        let na = samples.is_empty().then(|| note.to_string());
        self.0.push(Metric {
            suite: "launchpad".into(),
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

fn window() -> HWND {
    // SAFETY: lookup only.
    unsafe { FindWindowW(w!("VitrineLaunchpad"), None) }.unwrap_or_default()
}
fn visible(h: HWND) -> bool {
    // SAFETY: read-only query of a foreign window.
    unsafe { IsWindowVisible(h) }.as_bool()
}
fn post(h: HWND, m: u32) {
    // SAFETY: our own child's window.
    unsafe {
        let _ = PostMessageW(Some(h), m, WPARAM(0), LPARAM(0));
    }
}
fn start(exe: &Path, data: &Path, arg: &str) -> Res<Child> {
    Ok(Command::new(exe).arg(arg).env("VITRINE_DATA", data).spawn()?)
}
fn end(mut c: Child) {
    post(window(), EXIT);
    let t = qpc();
    while matches!(c.try_wait(), Ok(None)) && ms_since(t) < 3000.0 {
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = c.kill();
}

pub fn run(o: &Opts) -> Res<Vec<Metric>> {
    let mut out = Out(vec![]);
    if !window().0.is_null() {
        out.add("open", "resident", "ms", vec![], "a Launchpad is already running; suite skipped");
        return Ok(out.0);
    }
    let exe = std::env::current_exe()?.with_file_name("launchpad.exe");
    let data = o.data.join("launchpad");
    std::fs::create_dir_all(&data)?;
    std::fs::write(data.join("appearance.json"), r#"{"preset":"performance"}"#)?;
    let n = o.iterations.max(20);

    // Before: every opening started the process.
    let mut cold = vec![];
    for _ in 0..(n / 2).max(8) {
        let t = qpc();
        let c = start(&exe, &data, "--show")?;
        if pump_until(5000.0, || visible(window())) {
            cold.push(ms_since(t));
        }
        end(c);
        std::thread::sleep(Duration::from_millis(300));
    }
    out.add(
        "open",
        "new_process_each_time",
        "ms",
        cold,
        "process start to visible window, app list and first frame included; how every opening worked before",
    );

    // Now: resident, preloaded hidden.
    let c = start(&exe, &data, "--background")?;
    pump_until(10_000.0, || !window().0.is_null());
    std::thread::sleep(Duration::from_secs(3));
    let h = window();
    let pid = c.id();
    let mem = || sample_process(pid).and_then(|s| s.private_working_set).map(|x| x as f64 / 1048576.0);
    let before = mem();
    let (mut open, mut close, mut fails) = (vec![], vec![], 0);
    for _ in 0..n {
        let t = qpc();
        post(h, TOGGLE);
        if pump_until(3000.0, || visible(h)) {
            open.push(ms_since(t));
        } else {
            fails += 1;
        }
        std::thread::sleep(Duration::from_millis(250));
        let t = qpc();
        post(h, TOGGLE);
        if pump_until(3000.0, || !visible(h)) {
            close.push(ms_since(t));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    out.add(
        "open",
        "resident",
        "ms",
        open,
        &format!("message to visible window (drawn before it is shown), about 1 ms polling; failures {fails}"),
    );
    out.add("close", "resident", "ms", close, "message to hidden window");

    // A new opening right after closing used to be lost.
    let mut kept = vec![];
    for gap in [0u64, 30, 100, 300] {
        post(h, TOGGLE);
        pump_until(3000.0, || visible(h));
        std::thread::sleep(Duration::from_millis(200));
        post(h, WM_CLOSE);
        pump_until(3000.0, || !visible(h));
        std::thread::sleep(Duration::from_millis(gap));
        post(h, TOGGLE);
        kept.push(if pump_until(2000.0, || visible(h)) { 1.0 } else { 0.0 });
        post(h, TOGGLE);
        pump_until(3000.0, || !visible(h));
        std::thread::sleep(Duration::from_millis(200));
    }
    out.add("reopen-after-close", "opened", "share", kept, "1 = opened; reopening 0, 30, 100 and 300 ms after closing");

    std::thread::sleep(Duration::from_secs(2));
    out.add("hidden", "private_ws_before_use", "MiB", before.into_iter().collect(), "preloaded, never shown");
    out.add(
        "hidden",
        "private_ws_after_use",
        "MiB",
        mem().into_iter().collect(),
        "after the opening loop; icons loaded",
    );
    let a = sample_process(pid).ok_or("launchpad gone")?;
    std::thread::sleep(Duration::from_secs(10));
    let b = sample_process(pid).ok_or("launchpad gone")?;
    let cores = std::thread::available_parallelism()?.get() as f64;
    if let (Some(x), Some(y)) = (a.cpu_s, b.cpu_s) {
        out.add("hidden", "cpu", "% of all cores", vec![(y - x) / (b.t - a.t) / cores * 100.0], "10 s hidden");
    }
    end(c);
    Ok(out.0)
}
