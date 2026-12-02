//! Glass cost: offscreen per-stage GPU time, and real desktop cost of the demo process per preset.
use crate::stats::Metric;
use crate::{Opts, Res};
use glass_engine::{Glass, Gpu, GpuTimer, Placement, Tex};
use platform_windows::metrics::{Pdh, processes, sample_process};
use platform_windows::window::{TestWindow, pump_until};
use platform_windows::{ms_since, qpc};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;
use theme::{LIGHT, Preset};
use windows::Win32::Graphics::Direct3D11::D3D11_BOX;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::UI::WindowsAndMessaging::*;

fn m(config: &str, case: &str, metric: &str, unit: &str, samples: Vec<f64>, note: &str) -> Metric {
    let na = samples.is_empty().then(|| "no valid sample".to_string());
    Metric {
        suite: "glass".into(),
        config: config.into(),
        case: case.into(),
        metric: metric.into(),
        unit: unit.into(),
        samples,
        na,
        note: note.into(),
        valid: true,
        commit: String::new(),
        run: String::new(),
    }
}

fn config(p: Preset) -> &'static str {
    match p {
        Preset::NoEffects => "B-noeffects",
        Preset::Performance => "C-performance",
        Preset::Balanced => "D-balanced",
        Preset::Quality => "E-quality",
        Preset::Ultra => "F-ultra",
    }
}

/// Offscreen: whole target is one panel, so this is the cost per glass *area*, not of a typical dock.
fn offscreen(o: &Opts, out: &mut Vec<Metric>) -> Res<()> {
    let g = Gpu::new()?;
    let timer = GpuTimer::new(&g)?;
    let note = "offscreen render target, isolated stage, synthetic noise source, GPU kept busy before sampling";
    let n = o.iterations.max(30);
    for (w, h) in [(720u32, 212u32), (1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)] {
        println!("glass offscreen {w}x{h}");
        let src = Tex::desktop_copy(&g.dev, w, h)?;
        let copy = Tex::desktop_copy(&g.dev, w, h)?;
        let px: Vec<u32> = (0..w * h).map(|i| i.wrapping_mul(2_654_435_761)).collect();
        let b = D3D11_BOX { left: 0, top: 0, front: 0, right: w, bottom: h, back: 1 };
        // SAFETY: pixel buffer covers the box.
        unsafe { g.ctx.UpdateSubresource(&src.tex, 0, Some(&b), px.as_ptr().cast(), w * 4, 0) };
        let dst = Tex::target(&g.dev, w, h, DXGI_FORMAT_B8G8R8A8_UNORM)?;
        let pl = Placement {
            rect: [0.0, 0.0, w as f32, h as f32],
            radius: 24.0,
            shadow_sigma: 14.0,
            solid: None,
            origin: (0.0, 0.0),
            region: (w as f32, h as f32),
            frame: None,
        };
        let case = format!("offscreen-{w}x{h}");
        for p in [Preset::NoEffects, Preset::Balanced, Preset::Quality, Preset::Ultra] {
            let prm = p.params();
            let mut gl = Glass::new(&g)?;
            let t = qpc();
            gl.prepare(w, h, prm.blur_passes)?;
            out.push(m(
                config(p),
                &case,
                "chain_allocation_cpu",
                "us",
                vec![ms_since(t) * 1000.0],
                "single observation",
            ));
            gl.downsample(&src, 0.0, 0.0, &prm)?;
            gl.accept_if_changed()?;
            let t = qpc();
            while ms_since(t) < 250.0 {
                timer.time(|| gl.downsample(&src, 0.0, 0.0, &prm))?;
            }
            let run = |f: &dyn Fn() -> windows::core::Result<()>| -> Res<Vec<f64>> {
                let mut v = vec![];
                for _ in 0..n {
                    if let Some(x) = timer.time(f)? {
                        v.push(x);
                    }
                }
                Ok(v)
            };
            if p == Preset::NoEffects {
                let v = run(&|| gl.flat(&dst.rtv, (w, h), &prm, &LIGHT, &pl, 0.94))?;
                out.push(m(config(p), &case, "gpu_flat", "us", v, note));
                continue;
            }
            // SAFETY: identical descriptions.
            let v = run(&|| unsafe {
                g.ctx.CopyResource(&copy.tex, &src.tex);
                Ok(())
            })?;
            out.push(m(config(p), &case, "gpu_copy_full", "us", v, note));
            let v = run(&|| gl.downsample(&src, 0.0, 0.0, &prm))?;
            out.push(m(config(p), &case, "gpu_downsample", "us", v, note));
            let v = run(&|| gl.upsample(&prm))?;
            out.push(m(config(p), &case, "gpu_upsample", "us", v, note));
            let v = run(&|| gl.composite(&dst.rtv, (w, h), &prm, &LIGHT, &pl, false))?;
            out.push(m(config(p), &case, "gpu_composite", "us", v, "refraction + lighting + tint (+ chroma on Ultra)"));
            let flat = theme::GlassParams { refraction_px: 0.0, chroma_px: 0.0, ..prm };
            let v = run(&|| gl.composite(&dst.rtv, (w, h), &flat, &LIGHT, &pl, false))?;
            out.push(m(
                config(p),
                &case,
                "gpu_composite_no_refraction",
                "us",
                v,
                "same shader path without displacement or chroma",
            ));
            let v = run(&|| {
                gl.downsample(&src, 0.0, 0.0, &prm)?;
                gl.upsample(&prm)?;
                gl.composite(&dst.rtv, (w, h), &prm, &LIGHT, &pl, false)
            })?;
            out.push(m(config(p), &case, "gpu_total", "us", v, note));
        }
    }
    Ok(())
}

const GPU: &str = "\\GPU Engine(*)\\Utilization Percentage";
const GMEM: &str = "\\GPU Process Memory(*)\\Dedicated Usage";

/// Controlled scene under the panel: a fixed opaque backdrop, plus a window bouncing at ~60 Hz if `moving`.
fn scene(stop: Arc<AtomicBool>, moving: bool) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let style = WS_POPUP | WS_VISIBLE | WS_CAPTION;
        let ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
        // SAFETY: metrics query.
        let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        let back = TestWindow::new(ex, WS_POPUP | WS_VISIBLE, "VitrineBackdrop", (sw / 2 - 600, sh - 480, 1200, 440));
        if !moving {
            pump_until(120_000.0, || stop.load(Relaxed));
            return;
        }
        let Ok(w) = TestWindow::new(ex, style, "VitrineMover", (sw / 2 - 200, sh - 400, 400, 300)) else { return };
        let _keep = back;
        let t = qpc();
        while !stop.load(Relaxed) {
            let x = sw / 2 - 200 + ((ms_since(t) / 400.0).sin() * 200.0) as i32;
            // SAFETY: own window.
            unsafe {
                let _ = SetWindowPos(w.0, None, x, sh - 400, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
            pump_until(16.0, || false);
        }
    })
}

/// Desktop cost with the given demo arguments; `None` = same scene without the demo (reference).
fn desktop(cfg: &str, case: &str, args: Option<&[&str]>, moving: bool, secs: f64, out: &mut Vec<Metric>) -> Res<()> {
    println!("glass desktop {case} {cfg}");
    let stop = Arc::new(AtomicBool::new(false));
    let mv = scene(stop.clone(), moving);
    // The panel must be created after (above) the scene.
    std::thread::sleep(Duration::from_millis(300));
    let stats = std::env::temp_dir().join(format!("vitrine-demo-{}.json", std::process::id()));
    let exe = std::env::current_exe()?.with_file_name("glass-demo.exe");
    let total = secs as u32 + 4;
    let mut child = match args {
        Some(a) => Some(
            std::process::Command::new(&exe)
                .args(a)
                .args(["--seconds", &total.to_string(), "--stats"])
                .arg(&stats)
                .spawn()
                .map_err(|e| format!("{}: {e} (build glass-demo first)", exe.display()))?,
        ),
        None => None,
    };
    std::thread::sleep(Duration::from_millis(1500));
    let pid = child.as_ref().map(std::process::Child::id);
    let dwm = processes().into_iter().find(|p| p.name == "dwm.exe").map(|p| p.pid);
    let pdh = Pdh::new(&[GPU, GMEM])?;
    let (mut cpu, mut pws, mut gpu, mut vram, mut dwm_gpu, mut dwm_cpu) =
        (vec![], vec![], vec![], vec![], vec![], vec![]);
    let cores = std::thread::available_parallelism()?.get() as f64;
    let mut last = pid.and_then(sample_process);
    let mut dlast = dwm.and_then(sample_process);
    let t = qpc();
    while ms_since(t) < secs * 1000.0 {
        std::thread::sleep(Duration::from_secs(1));
        pdh.collect();
        let sum = |path: &str, pid: Option<u32>| -> Option<f64> {
            let pre = format!("pid_{}_", pid?);
            let v: Vec<f64> = pdh.values(path)?.into_iter().filter(|x| x.0.starts_with(&pre)).map(|x| x.1).collect();
            (!v.is_empty()).then(|| v.iter().sum())
        };
        dwm_gpu.extend(sum(GPU, dwm));
        gpu.extend(sum(GPU, pid));
        vram.extend(sum(GMEM, pid).map(|x| x / 1048576.0));
        let pct = |a: &Option<platform_windows::metrics::ProcSample>, b: &platform_windows::metrics::ProcSample| {
            let a = a.as_ref()?;
            Some((b.cpu_s? - a.cpu_s?) / (b.t - a.t) / cores * 100.0)
        };
        if let Some(s) = pid.and_then(sample_process) {
            cpu.extend(pct(&last, &s));
            pws.extend(s.private_working_set.map(|x| x as f64 / 1048576.0));
            last = Some(s);
        }
        if let Some(s) = dwm.and_then(sample_process) {
            dwm_cpu.extend(pct(&dlast, &s));
            dlast = Some(s);
        }
    }
    stop.store(true, Relaxed);
    let exit = match child.as_mut() {
        Some(c) => Some(c.wait()?),
        None => None,
    };
    let _ = mv.join();
    let mut note = String::from("real desktop, 1 Hz samples, GPU % at whatever clock the driver chose");
    let mut iv: Vec<f64> = vec![];
    if args.is_some() {
        if !exit.is_some_and(|e| e.success()) {
            return Err(format!("glass-demo failed: {exit:?}").into());
        }
        let j: serde_json::Value = serde_json::from_slice(&std::fs::read(&stats)?)?;
        let _ = std::fs::remove_file(&stats);
        note +=
            &format!("; backend actually used {}; renders {}; capture {}", j["backend"], j["renders"], j["capture"]);
        iv = j["intervals_ms"].as_array().into_iter().flatten().filter_map(|x| x.as_f64()).collect();
        out.push(m(
            cfg,
            case,
            "first_present_call",
            "ms",
            j["first_present_call_ms"].as_f64().into_iter().collect(),
            "process entry to first Present call returning; not time-to-photon; single observation",
        ));
        out.push(m(cfg, case, "cpu", "% of all cores", cpu, &note));
        out.push(m(cfg, case, "private_working_set", "MiB", pws, &note));
        out.push(m(cfg, case, "gpu_engines_sum", "%", gpu, &note));
        out.push(m(cfg, case, "gpu_dedicated", "MiB", vram, &note));
    }
    out.push(m(cfg, case, "dwm_gpu_engines_sum", "%", dwm_gpu, &note));
    if !dwm_cpu.is_empty() {
        out.push(m(cfg, case, "dwm_cpu", "% of all cores", dwm_cpu, &note));
    }
    if args.is_some_and(|a| a.contains(&"--animate")) {
        out.push(m(
            cfg,
            case,
            "render_interval",
            "ms",
            iv,
            "interval between Present calls returning; frame pacing proxy",
        ));
    }
    Ok(())
}

pub fn run(o: &Opts) -> Res<Vec<Metric>> {
    let mut out = vec![];
    let secs = o.duration_s.clamp(5.0, 30.0);
    // Desktop first: the offscreen part raises GPU clocks.
    for (case, moving, anim) in
        [("desktop-static", false, false), ("desktop-moving-behind", true, false), ("desktop-animated", false, true)]
    {
        desktop("0-reference", case, None, moving, secs, &mut out)?;
        for p in Preset::ALL {
            let name = format!("{p:?}").to_lowercase();
            let mut a = vec!["--preset", name.as_str()];
            if anim {
                a.push("--animate");
            }
            desktop(config(p), case, Some(&a), moving, secs, &mut out)?;
        }
    }
    offscreen(o, &mut out)?;
    Ok(out)
}
