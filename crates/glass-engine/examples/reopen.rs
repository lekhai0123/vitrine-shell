//! A surface that was hidden while the background changed: is its first frame right, and does it stay?
//! cargo run --release --example reopen
//! Own windows only; nothing is stored. Takes about 15 seconds.
use glass_engine::panel::Panel;
use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering::*};
use std::time::{Duration, Instant};
use theme::{Backend, LIGHT, Preset};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

static GREY: AtomicU32 = AtomicU32::new(255);

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
    static LATER: RefCell<Vec<(Instant, f32)>> = const { RefCell::new(vec![]) };
}

unsafe extern "system" fn back(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if m == WM_PAINT {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let b = CreateSolidBrush(COLORREF(GREY.load(Relaxed) * 0x010101));
            FillRect(dc, &ps.rcPaint, b);
            let _ = DeleteObject(b.into());
            let _ = EndPaint(h, &ps);
            return LRESULT(0);
        }
        DefWindowProcW(h, m, w, l)
    }
}

unsafe extern "system" fn glass(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_APP + 1 {
        PANEL.with_borrow_mut(|p| {
            if let Some(p) = p
                && p.on_background(w.0).unwrap_or(true)
            {
                let _ = p.render(|_| Ok(()));
                LATER.with_borrow_mut(|v| v.push((Instant::now(), p.luminance().unwrap_or(-1.0))));
            }
        });
        return LRESULT(0);
    }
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
            MsgWaitForMultipleObjects(None, false, 10, QS_ALLINPUT);
        }
    }
}

fn main() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        for (n, p) in [(w!("ReBack"), back as unsafe extern "system" fn(_, _, _, _) -> _), (w!("ReGlass"), glass)] {
            let c = WNDCLASSW { lpfnWndProc: Some(p), hInstance: inst, lpszClassName: n, ..Default::default() };
            RegisterClassW(&c);
        }
        let top = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let mk = |c, ex, r: (i32, i32, i32, i32)| {
            CreateWindowExW(ex, c, w!(""), WS_POPUP, r.0, r.1, r.2, r.3, None, None, Some(inst), None)
        };
        let area = mk(w!("ReBack"), top, (500, 250, 900, 500))?;
        let _ = ShowWindow(area, SW_SHOWNOACTIVATE);
        run_for(300);
        let g = mk(w!("ReGlass"), top | WS_EX_NOREDIRECTIONBITMAP, (650, 400, 600, 160))?;
        let mut p = Panel::new(g, 600, 160, Preset::Balanced.params(), LIGHT, WM_APP + 1)?;
        assert_eq!(p.backend(), Backend::Dda, "duplication unavailable");
        p.set_measure_interval(Duration::ZERO);
        p.prepare();
        PANEL.set(Some(p));
        let (mut wrong, mut late, mut waits) = (0, 0, vec![]);
        for i in 0..8u32 {
            let grey = if i % 2 == 0 { 20 } else { 255 };
            PANEL.with_borrow(|p| p.as_ref().map(|p| p.set_paused(true)));
            PANEL.with_borrow(|p| p.as_ref().map(Panel::park));
            run_for(900);
            GREY.store(grey, Relaxed);
            let _ = InvalidateRect(Some(area), None, false);
            run_for(200);
            let t = Instant::now();
            let first = PANEL.with_borrow_mut(|p| -> Result<f32> {
                let p = p.as_mut().ok_or_else(Error::empty)?;
                let f = SWP_NOSIZE | SWP_NOACTIVATE;
                let _ = SetWindowPos(g, Some(HWND_TOPMOST), 650, 400, 0, 0, f);
                p.moved()?;
                p.resume(Duration::from_millis(150));
                waits.push(t.elapsed().as_secs_f64() * 1e3);
                p.render(|_| Ok(()))?;
                p.reveal();
                Ok(p.luminance().unwrap_or(-1.0))
            })?;
            let want = ((grey as f32 / 255.0 + 0.055) / 1.055).powf(2.4);
            LATER.take();
            run_for(800);
            // Black would mean that captures (ours included) see a hole instead of what lies behind.
            let dc = GetDC(None);
            let px = GetPixel(dc, 950, 480).0 & 0xFF;
            ReleaseDC(None, dc);
            let after = LATER.take();
            let jumps = after.iter().filter(|x| (x.1 - want).abs() > 0.03).count();
            wrong += usize::from((first - want).abs() > 0.03);
            late += jumps;
            println!(
                "background {grey:>3}: ready after {:>5.1} ms, first frame {first:.3} (wanted {want:.3}), later renders {} of which wrong {jumps}, captures see {px}",
                waits[i as usize],
                after.len()
            );
        }
        waits.sort_by(f64::total_cmp);
        println!("first frames wrong: {wrong}/8, wrong later: {late}, wait ms p50 {:.1} max {:.1}", waits[4], waits[7]);
        PANEL.take();
    }
    Ok(())
}
