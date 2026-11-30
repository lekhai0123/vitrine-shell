//! Does a surface open with a clean fade? Samples one pixel of our own windows while it appears.
//! cargo run --release --example fade
use glass_engine::panel::Panel;
use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::time::{Duration, Instant};
use theme::{Backend, LIGHT, Preset};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

static STOP: AtomicBool = AtomicBool::new(false);
static SEEN: Mutex<Vec<(Instant, u32)>> = Mutex::new(vec![]);
thread_local!(static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) });

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, w, l) }
}

fn run_for(ms: u128) {
    let t = Instant::now();
    while t.elapsed().as_millis() < ms {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
            MsgWaitForMultipleObjects(None, false, 5, QS_ALLINPUT);
        }
    }
}

fn main() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        for (n, br) in [(w!("FadeBack"), Some(BLACK_BRUSH)), (w!("FadeGlass"), None)] {
            let c = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: inst,
                lpszClassName: n,
                hbrBackground: br.map_or(HBRUSH::default(), |b| HBRUSH(GetStockObject(b).0)),
                ..Default::default()
            };
            RegisterClassW(&c);
        }
        let top = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let mk = |c, ex, r: (i32, i32, i32, i32)| {
            CreateWindowExW(ex, c, w!(""), WS_POPUP, r.0, r.1, r.2, r.3, None, None, Some(inst), None)
        };
        let area = mk(w!("FadeBack"), top, (500, 250, 900, 500))?;
        let _ = ShowWindow(area, SW_SHOWNOACTIVATE);
        run_for(300);
        let g = mk(w!("FadeGlass"), top | WS_EX_NOREDIRECTIONBITMAP, (650, 400, 600, 160))?;
        // Visible to captures, so the composed result can be observed.
        let mut params = Preset::Balanced.params();
        params.backend = Backend::Clear;
        params.clear = 0.9;
        let mut p = Panel::new(g, 600, 160, params, LIGHT, WM_APP + 1)?;
        p.render(|_| Ok(()))?;
        p.prepare();
        PANEL.set(Some(p));
        let sampler = std::thread::spawn(|| {
            let dc = GetDC(None);
            while !STOP.load(Relaxed) {
                let v = GetPixel(dc, 950, 480).0 & 0xFF;
                if let Ok(mut s) = SEEN.lock() {
                    s.push((Instant::now(), v));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            ReleaseDC(None, dc);
        });
        let mut bad = 0;
        for i in 0..6 {
            PANEL.with_borrow(|p| p.as_ref().map(Panel::park));
            run_for(700);
            SEEN.lock().expect("seen").clear();
            let t = Instant::now();
            PANEL.with_borrow_mut(|p| -> Result<()> {
                let p = p.as_mut().ok_or_else(Error::empty)?;
                let f = SWP_NOSIZE | SWP_NOACTIVATE;
                let _ = SetWindowPos(g, Some(HWND_TOPMOST), 650, 400, 0, 0, f);
                // Like a wait for a live background: the window is on screen for several frames before the fade.
                std::thread::sleep(Duration::from_millis(120));
                p.resume(Duration::from_millis(150));
                p.render(|_| Ok(()))?;
                p.reveal();
                Ok(())
            })?;
            run_for(500);
            let seen = SEEN.lock().expect("seen").clone();
            let mut steps: Vec<(u128, u32)> = vec![];
            for (at, v) in seen.iter().filter(|s| s.0 >= t) {
                if steps.last().is_none_or(|l| l.1 != *v) {
                    steps.push(((*at - t).as_millis(), *v));
                }
            }
            // Brightness may only rise.
            let drops = steps.windows(2).filter(|w| w[1].1 + 2 < w[0].1).count();
            bad += usize::from(drops > 0);
            let text: Vec<String> = steps.iter().map(|s| format!("{}ms:{}", s.0, s.1)).collect();
            println!("open {i}: {} drops {drops}", text.join(" "));
        }
        println!("openings with a flash: {bad}/6");
        STOP.store(true, Relaxed);
        let _ = sampler.join();
        PANEL.take();
    }
    Ok(())
}
