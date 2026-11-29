//! Live background fidelity: does the glass ever see a wrong frame, and how far does it lag?
//! cargo run --release --example live -- [fps]
//! Own windows only; nothing is stored. Covers part of the screen for about 15 seconds.
use glass_engine::panel::Panel;
use std::cell::{Cell, RefCell};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::time::Instant;
use theme::{Backend, LIGHT, Preset};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// 0 static white (with motion elsewhere), 1 scrolling stripes, 2 grey ramp.
static MODE: AtomicU32 = AtomicU32::new(0);
static STOP: AtomicBool = AtomicBool::new(false);
static SHOWN: Mutex<Vec<(Instant, i32)>> = Mutex::new(vec![]);
static GAPS: Mutex<Vec<f64>> = Mutex::new(vec![]);

struct Sample {
    at: Instant,
    ms: f64,
    changed: bool,
    luminance: f32,
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
    static LOG: RefCell<Vec<Sample>> = const { RefCell::new(vec![]) };
    static STEP: Cell<i32> = const { Cell::new(0) };
}

fn grey(step: i32) -> i32 {
    40 + (step * 4) % 200
}

unsafe fn fill(dc: HDC, r: &RECT, v: u8) {
    unsafe {
        let b = CreateSolidBrush(COLORREF(v as u32 * 0x010101));
        FillRect(dc, r, b);
        let _ = DeleteObject(b.into());
    }
}

unsafe extern "system" fn back(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                let mut r = RECT::default();
                let _ = GetClientRect(h, &mut r);
                let s = STEP.get();
                match MODE.load(Relaxed) {
                    0 => fill(dc, &r, 255),
                    1 => {
                        let mut y = -(s * 7 % 40);
                        let mut k = 0;
                        while y < r.bottom {
                            fill(dc, &RECT { top: y, bottom: y + 20, ..r }, if k % 2 == 0 { 255 } else { 120 });
                            y += 20;
                            k += 1;
                        }
                    }
                    _ => fill(dc, &r, grey(s) as u8),
                }
                let _ = EndPaint(h, &ps);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}

unsafe extern "system" fn glass(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_APP + 1 {
        PANEL.with_borrow_mut(|p| {
            if let Some(p) = p {
                let t = Instant::now();
                let changed = p.on_background(w.0).unwrap_or(true);
                if changed {
                    let _ = p.render(|_| Ok(()));
                }
                let ms = t.elapsed().as_secs_f64() * 1e3;
                let luminance = p.luminance().unwrap_or(-1.0);
                LOG.with_borrow_mut(|v| v.push(Sample { at: Instant::now(), ms, changed, luminance }));
            }
        });
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(h, m, w, l) }
}

unsafe fn window(class: PCWSTR, ex: WINDOW_EX_STYLE, r: (i32, i32, i32, i32)) -> Result<HWND> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        CreateWindowExW(ex, class, w!(""), WS_POPUP, r.0, r.1, r.2, r.3, None, None, Some(inst), None)
    }
}

/// The moving content, on its own thread like a real application.
fn content() -> Result<()> {
    unsafe {
        let top = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let area = window(w!("LiveBack"), top, (500, 250, 900, 500))?;
        let other = window(w!("LiveBack"), top, (10, 900, 80, 80))?;
        let _ = ShowWindow(area, SW_SHOWNOACTIVATE);
        let mut last = Instant::now();
        let mut mode = u32::MAX;
        while !STOP.load(Relaxed) {
            let now = MODE.load(Relaxed);
            if now != mode {
                mode = now;
                let _ = ShowWindow(other, if mode == 0 { SW_SHOWNOACTIVATE } else { SW_HIDE });
                let _ = InvalidateRect(Some(area), None, false);
            }
            STEP.set(STEP.get() + 1);
            if mode == 0 {
                let f = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
                let _ = SetWindowPos(other, None, 10 + STEP.get() % 60, 900, 0, 0, f);
            } else {
                let _ = InvalidateRect(Some(area), None, false);
            }
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
            let _ = DwmFlush();
            if let (Ok(mut s), Ok(mut g)) = (SHOWN.lock(), GAPS.lock()) {
                s.push((Instant::now(), STEP.get()));
                g.push(last.elapsed().as_secs_f64() * 1e3);
            }
            last = Instant::now();
        }
        Ok(())
    }
}

/// Event-driven message loop, as in the apps.
fn run_for(ms: u128) {
    let t = Instant::now();
    while t.elapsed().as_millis() < ms {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
            MsgWaitForMultipleObjects(None, false, 20, QS_ALLINPUT);
        }
    }
}

fn pct(v: &mut [f64], q: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    if v.is_empty() { f64::NAN } else { v[((v.len() - 1) as f64 * q) as usize] }
}

fn main() -> Result<()> {
    let fps = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(120);
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        for (n, p) in [(w!("LiveBack"), back as unsafe extern "system" fn(_, _, _, _) -> _), (w!("LiveGlass"), glass)] {
            let c = WNDCLASSW { lpfnWndProc: Some(p), hInstance: inst, lpszClassName: n, ..Default::default() };
            RegisterClassW(&c);
        }
        let bg = std::thread::spawn(|| content().is_ok());
        run_for(400);
        let top = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let g = window(w!("LiveGlass"), top | WS_EX_NOREDIRECTIONBITMAP, (650, 400, 600, 160))?;
        let mut params = Preset::Balanced.params();
        params.background_fps = fps;
        let mut p = Panel::new(g, 600, 160, params, LIGHT, WM_APP + 1)?;
        assert_eq!(p.backend(), Backend::Dda, "duplication unavailable");
        p.set_measure_interval(std::time::Duration::ZERO);
        PANEL.set(Some(p));
        let _ = ShowWindow(g, SW_SHOWNOACTIVATE);
        for mode in 0..3u32 {
            MODE.store(mode, Relaxed);
            run_for(800);
            LOG.take();
            GAPS.lock().expect("gaps").clear();
            let t = Instant::now();
            run_for(4000);
            let secs = t.elapsed().as_secs_f64();
            let log = LOG.take();
            let shown = SHOWN.lock().expect("shown").clone();
            let mut lum: Vec<f64> = log.iter().map(|x| x.luminance as f64).collect();
            let mut cost: Vec<f64> = log.iter().map(|x| x.ms).collect();
            let times: Vec<Instant> = log.iter().filter(|x| x.changed).map(|x| x.at).collect();
            let mut between: Vec<f64> = times.windows(2).map(|w| (w[1] - w[0]).as_secs_f64() * 1e3).collect();
            let mut gaps = GAPS.lock().expect("gaps").clone();
            println!(
                "{:<24} updates {:>3} rendered {:>3} ({:.0}/s)  interval ms p50 {:.1} p99 {:.1}  cost ms p50 {:.2} p99 {:.2}  luminance {:.4}..{:.4}  content gap p99 {:.1}",
                ["static, motion elsewhere", "scrolling stripes", "grey ramp"][mode as usize],
                log.len(),
                times.len(),
                times.len() as f64 / secs,
                pct(&mut between, 0.5),
                pct(&mut between, 0.99),
                pct(&mut cost, 0.5),
                pct(&mut cost, 0.99),
                pct(&mut lum, 0.0),
                pct(&mut lum, 1.0),
                pct(&mut gaps, 0.99),
            );
            if mode == 2 {
                // Which ramp frame does a rendered luminance belong to?
                let (mut lag, mut unmatched, mut backwards, mut prev) = (vec![], 0, 0, i32::MIN);
                for x in log.iter().filter(|x| x.changed) {
                    let l = x.luminance;
                    let srgb = if l <= 0.0031308 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
                    let v = (srgb * 255.0).round() as i32;
                    match shown.iter().rev().find(|s| s.0 <= x.at && (grey(s.1) - v).abs() <= 2) {
                        Some(s) => {
                            lag.push((x.at - s.0).as_secs_f64() * 1e3);
                            backwards += i32::from(s.1 < prev);
                            prev = s.1;
                        }
                        None => unmatched += 1,
                    }
                }
                println!(
                    "  glass ready after composition of that content: ms p50 {:.1} p95 {:.1} max {:.1} (n={}, unmatched {unmatched}, backwards {backwards})",
                    pct(&mut lag, 0.5),
                    pct(&mut lag, 0.95),
                    pct(&mut lag, 1.0),
                    lag.len()
                );
            }
        }
        PANEL.take();
        STOP.store(true, Relaxed);
        let _ = bg.join();
    }
    Ok(())
}
