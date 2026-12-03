//! Dock: switching windows through real mouse clicks, idle cost and memory.
use crate::native::{Out, spawn_windows};
use crate::stats::{Metric, Rng};
use crate::{Opts, Res};
use platform_windows::metrics::sample_process;
use platform_windows::window::pump_until;
use platform_windows::{ms_since, qpc};
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

/// Answered by the dock: packed screen centre of item wparam; +1 answers its first window.
const WM_LOCATE: u32 = WM_APP + 20;

fn click() {
    let mk =
        |f| INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: f, ..Default::default() } } };
    // SAFETY: well-formed INPUT array.
    unsafe {
        SendInput(&[mk(MOUSEEVENTF_LEFTDOWN), mk(MOUSEEVENTF_LEFTUP)], size_of::<INPUT>() as i32);
    }
}

/// Program of the foreground window, for notes.
fn foreground_name() -> String {
    // SAFETY: read-only queries.
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        use windows::Win32::System::Threading::*;
        let name = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok().and_then(|h| {
            let mut buf = [0u16; 260];
            let mut n = buf.len() as u32;
            let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut n);
            let _ = CloseHandle(h);
            r.ok().map(|()| String::from_utf16_lossy(&buf[..n as usize]))
        });
        name.and_then(|p| p.rsplit(std::path::MAIN_SEPARATOR).next().map(str::to_string))
            .unwrap_or_else(|| format!("process {pid}"))
    }
}

fn ask(dock: HWND, m: u32, i: usize) -> isize {
    // SAFETY: the dock answers with plain numbers.
    unsafe { SendMessageW(dock, m, Some(WPARAM(i)), Some(LPARAM(0))) }.0
}

/// Moves the pointer onto an item; twice, because magnification shifts the icons.
fn point(dock: HWND, i: usize) {
    for _ in 0..2 {
        let p = ask(dock, WM_LOCATE, i);
        // SAFETY: moving the pointer is the point of the test.
        unsafe {
            let _ = SetCursorPos((p & 0xFFFF) as i32, (p >> 16 & 0xFFFF) as i32);
        }
        pump_until(140.0, || false);
    }
}

fn switching(o: &Opts, dock: HWND, n: usize, out: &mut Out) -> Res<()> {
    let (rx, stop, j) = spawn_windows(n);
    let hs = rx.recv()?;
    std::thread::sleep(Duration::from_millis(2500));
    let mut old = POINT::default();
    // SAFETY: pointer restored below.
    unsafe {
        let _ = GetCursorPos(&mut old);
    }
    // Only items that own one of our windows are ever clicked.
    let known: Vec<(usize, isize)> = (0..64)
        .take_while(|i| ask(dock, WM_LOCATE, *i) != 0)
        .map(|i| (i, ask(dock, WM_LOCATE + 1, i)))
        .filter(|(_, h)| hs.contains(h))
        .collect();
    // Windows refuses to move the pointer while a program running as administrator is in front (UIPI);
    // then no click can reach the dock and the case says so instead of counting failures.
    // SAFETY: moves the pointer onto itself.
    if unsafe { SetCursorPos(old.x, old.y) }.is_err() {
        let front = foreground_name();
        out.add(
            &format!("switch-{n}-windows"),
            "switch_latency",
            "ms",
            vec![],
            &format!("the pointer cannot be moved: {front} is in front and runs with higher rights (UIPI)"),
        );
        stop.store(true, Relaxed);
        let _ = j.join();
        return Ok(());
    }
    let (mut lat, mut rng, mut last, mut fails) = (vec![], Rng(o.seed), 0isize, 0);
    while known.len() >= 2 && lat.len() < o.iterations.max(30) && fails < 10 {
        let (i, h) = known[rng.below(known.len())];
        if h == last {
            continue;
        }
        point(dock, i);
        let t = qpc();
        click();
        // SAFETY: read-only query.
        if pump_until(2000.0, || unsafe { GetForegroundWindow() }.0 as isize == h) {
            lat.push(ms_since(t));
            last = h;
        } else {
            fails += 1;
            if std::env::var_os("VITRINE_BENCH_DEBUG").is_some() {
                // SAFETY: read-only queries.
                unsafe {
                    let f = GetForegroundWindow();
                    let mut c = [0u16; 64];
                    let n = GetClassNameW(f, &mut c);
                    let mut p = POINT::default();
                    let _ = GetCursorPos(&mut p);
                    let under = WindowFromPoint(p);
                    let mut u = [0u16; 64];
                    let un = GetClassNameW(under, &mut u);
                    eprintln!(
                        "click on item {i} did not switch: foreground {} ({:?}), pointer {},{} over {}",
                        String::from_utf16_lossy(&c[..n as usize]),
                        f.0,
                        p.x,
                        p.y,
                        String::from_utf16_lossy(&u[..un as usize])
                    );
                }
            }
        }
    }
    // SAFETY: restores the user's pointer.
    unsafe {
        let _ = SetCursorPos(old.x, old.y);
    }
    let note = format!(
        "SendInput click on the dock icon to foreground change, about 1 ms polling, dock always shown; {}/{n} windows addressable, failures {fails}. The native figure uses UIA Invoke, so the input path differs",
        known.len()
    );
    out.add(&format!("switch-{n}-windows"), "switch_latency", "ms", lat, &note);
    stop.store(true, Relaxed);
    let _ = j.join();
    std::thread::sleep(Duration::from_millis(500));
    Ok(())
}

pub fn run(o: &Opts) -> Res<Vec<Metric>> {
    let mut out = Out { suite: "dock", v: vec![] };
    // SAFETY: lookups only.
    if unsafe { FindWindowW(w!("VitrineDock"), None) }.is_ok() {
        return Err("quit the running dock first".into());
    }
    let data = std::env::temp_dir().join(format!("vitrine-dockbench-{}", std::process::id()));
    std::fs::create_dir_all(&data)?;
    std::fs::write(data.join("dock.json"), "{\"pins\": []}")?;
    // Always shown: with the default smart hiding, a maximised window (an editor in front) sends the dock
    // away and the clicks land on that window instead. Hiding is not what this suite measures.
    std::fs::write(data.join("appearance.json"), "{\"dock_hide\": \"never\"}")?;
    let stats = data.join("stats.json");
    let exe = std::env::current_exe()?.with_file_name("dock.exe");
    let t = qpc();
    let mut child = std::process::Command::new(exe).env("VITRINE_DATA", &data).arg("--stats").arg(&stats).spawn()?;
    let mut dock = HWND::default();
    let up = pump_until(10_000.0, || {
        // SAFETY: lookups only.
        dock = unsafe { FindWindowW(w!("VitrineDock"), None) }.unwrap_or_default();
        !dock.0.is_null() && unsafe { IsWindowVisible(dock) }.as_bool()
    });
    let start = ms_since(t);
    let r = (|| -> Res<()> {
        if !up {
            return Err("dock did not appear".into());
        }
        let note = "process-cold, warm cache, includes a deliberate 60 ms wait for the first desktop frame; single observation";
        out.add("startup", "process_start_to_visible", "ms", vec![start], note);
        std::thread::sleep(Duration::from_secs(3));
        let pid = child.id();
        let pws = sample_process(pid).and_then(|s| s.private_working_set).map(|x| x as f64 / 1048576.0);
        out.add("idle", "private_working_set", "MiB", pws.into_iter().collect(), "balanced preset, capture running");
        let a = sample_process(pid).ok_or("gone")?;
        std::thread::sleep(Duration::from_secs(20));
        let b = sample_process(pid).ok_or("gone")?;
        let cores = std::thread::available_parallelism()?.get() as f64;
        if let (Some(x), Some(y)) = (a.cpu_s, b.cpu_s) {
            let v = (y - x) / (b.t - a.t) / cores * 100.0;
            out.add("idle", "cpu", "% of all cores", vec![v], "20 s, live desktop behind the dock");
        }
        switching(o, dock, 10, &mut out)?;
        switching(o, dock, 25, &mut out)
    })();
    // SAFETY: our own child's window.
    unsafe {
        let _ = PostMessageW(Some(dock), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    let t = qpc();
    while child.try_wait()?.is_none() {
        if ms_since(t) > 5000.0 {
            child.kill()?;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if let Ok(b) = std::fs::read(&stats) {
        let j: serde_json::Value = serde_json::from_slice(&b)?;
        let iv = j["intervals_ms"].as_array().into_iter().flatten().filter_map(|x| x.as_f64());
        let note =
            "intervals between consecutive animation frames (magnification, slide), paint to paint; frame pacing proxy";
        out.add("hover-magnification", "render_interval", "ms", iv.collect(), note);
    }
    if std::env::var_os("VITRINE_BENCH_DEBUG").is_none() {
        let _ = std::fs::remove_dir_all(&data);
    }
    r?;
    for m in &mut out.v {
        m.config = "D-balanced".into();
    }
    Ok(out.v)
}
