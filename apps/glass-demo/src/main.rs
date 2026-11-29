#![windows_subsystem = "windows"]
//! Standalone glass panel. Drag to move, Esc to close.
//! glass-demo [--preset P] [--backend dda|wallpaper|flat] [--dark] [--seconds N] [--animate] [--stats FILE]
use glass_engine::panel::Panel;
use platform_windows::{ComApartment, qpc, wide};
use std::cell::RefCell;
use std::sync::atomic::Ordering::Relaxed;
use theme::{Backend, DARK, LIGHT, Palette, Preset, Spring, metrics};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{POWERBROADCAST_SETTING, RegisterPowerSettingNotification};
use windows::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};
use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const WM_BG: u32 = WM_APP + 1;
const W: i32 = 640;
const H: i32 = 132;

struct App {
    panel: Panel,
    pal: Palette,
    fmt: IDWriteTextFormat,
    frames: Vec<f64>,
    spring: Option<Spring>,
    /// Diagnostic: never redraw on background changes (detects self-capture feedback).
    frozen: bool,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

fn draw(a: &mut App) {
    let (pal, fmt) = (a.pal, a.fmt.clone());
    let x = a.spring.map_or(0.0, |s| s.x);
    let label = format!("Vitrine glass  –  {:?}", a.panel.backend());
    let r = a.panel.render(|dc| {
        let t: Vec<u16> = label.encode_utf16().collect();
        let m = metrics::SHADOW_MARGIN as f32;
        // SAFETY: called between BeginDraw and EndDraw.
        unsafe {
            let b = dc.CreateSolidColorBrush(
                &D2D1_COLOR_F { r: pal.text[0], g: pal.text[1], b: pal.text[2], a: 1.0 },
                None,
            )?;
            let rc = D2D_RECT_F { left: m + 24.0, top: m, right: m + W as f32 - 24.0, bottom: m + H as f32 };
            dc.DrawText(&t, &fmt, &rc, &b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            if x > 0.0 {
                let y = m + H as f32 - 20.0;
                let bar = D2D_RECT_F { left: m + 24.0, top: y, right: m + 24.0 + x, bottom: y + 4.0 };
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: bar, radiusX: 2.0, radiusY: 2.0 }, &b);
            }
        }
        Ok(())
    });
    a.frames.push(qpc());
    if r.is_err() {
        // Device removed: exit cleanly, there is nothing system-wide to undo.
        // SAFETY: ends our own message loop.
        unsafe { PostQuitMessage(2) };
    }
}

fn with(f: impl FnOnce(&mut App)) {
    APP.with(|a| {
        // Re-entrant messages (for example WM_MOVE during creation) are dropped.
        if let Ok(mut g) = a.try_borrow_mut()
            && let Some(app) = g.as_mut()
        {
            f(app)
        }
    });
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_BG => with(|a| {
            let dirty = a.panel.on_background(w.0).unwrap_or(true);
            if dirty && a.spring.is_none() && !a.frozen {
                draw(a)
            }
        }),
        WM_MOVE => with(|a| {
            let _ = a.panel.moved();
            draw(a)
        }),
        WM_NCHITTEST => return LRESULT(HTCAPTION as isize),
        WM_KEYDOWN if w.0 == VK_ESCAPE.0 as usize => unsafe { PostQuitMessage(0) },
        WM_DISPLAYCHANGE => with(|a| {
            a.panel.reset_background();
            draw(a)
        }),
        // Lock = 7, unlock = 8.
        WM_WTSSESSION_CHANGE => with(|a| match w.0 {
            7 => a.panel.set_paused(true),
            8 => a.panel.set_paused(false),
            _ => {}
        }),
        WM_POWERBROADCAST if w.0 as u32 == PBT_POWERSETTINGCHANGE => {
            // SAFETY: lparam is documented as POWERBROADCAST_SETTING for this event.
            let (g, v) = unsafe {
                let s = l.0 as *const POWERBROADCAST_SETTING;
                ((*s).PowerSetting, (*s).Data[0])
            };
            if g == GUID_CONSOLE_DISPLAY_STATE {
                with(|a| a.panel.set_paused(v == 0));
            }
            return LRESULT(1);
        }
        WM_TIMER | WM_DESTROY => unsafe { PostQuitMessage(0) },
        // SAFETY: forwarding.
        _ => return unsafe { DefWindowProcW(h, m, w, l) },
    }
    LRESULT(0)
}

fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let start = qpc();
    let args: Vec<String> = std::env::args().collect();
    let opt = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).map(String::as_str);
    let has = |k: &str| args.iter().any(|a| a == k);
    let preset = Preset::parse(opt("--preset").unwrap_or("balanced")).ok_or("unknown preset")?;
    let mut params = preset.params();
    match opt("--backend") {
        Some("dda") => params.backend = Backend::Dda,
        Some("wallpaper") => params.backend = Backend::Wallpaper,
        Some("flat") => params.backend = Backend::Flat,
        Some(b) => return Err(format!("unknown backend {b}").into()),
        None => {}
    }
    let pal = if has("--dark") { DARK } else { LIGHT };
    // SAFETY: window owned by this thread; panel dropped before the window.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: w!("VitrineGlassDemo"),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let (tw, th) = (W + 2 * metrics::SHADOW_MARGIN, H + 2 * metrics::SHADOW_MARGIN);
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("VitrineGlassDemo"),
            w!("Vitrine glass demo"),
            WS_POPUP,
            (sw - tw) / 2,
            sh - th - 60,
            tw,
            th,
            None,
            None,
            Some(inst),
            None,
        )?;
        let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let font = wide(metrics::FONT);
        let fmt = dw.CreateTextFormat(
            PCWSTR(font.as_ptr()),
            None,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            22.0,
            w!("vi-VN"),
        )?;
        fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        let panel = Panel::new(hwnd, tw as u32, th as u32, params, pal, WM_BG)?;
        let spring = has("--animate").then(|| Spring { target: 560.0, ..Spring::new(0.0, 6.0) });
        APP.set(Some(App { panel, pal, fmt, frames: vec![], spring, frozen: has("--frozen") }));
        with(draw);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let first = (qpc() - start) * 1000.0;
        let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        let _ =
            RegisterPowerSettingNotification(HANDLE(hwnd.0), &GUID_CONSOLE_DISPLAY_STATE, DEVICE_NOTIFY_WINDOW_HANDLE);
        if let Some(s) = opt("--seconds") {
            SetTimer(Some(hwnd), 1, s.parse::<u32>()? * 1000, None);
        }
        let animate = has("--animate");
        let mut msg = MSG::default();
        let mut last = qpc();
        let mut quit = false;
        while !quit {
            if !animate {
                quit = !GetMessageW(&mut msg, None, 0, 0).as_bool();
                if !quit {
                    DispatchMessageW(&msg);
                }
                continue;
            }
            while !quit && PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                quit = msg.message == WM_QUIT;
                DispatchMessageW(&msg);
            }
            with(|a| a.panel.wait_frame());
            let now = qpc();
            with(|a| {
                if let Some(s) = &mut a.spring {
                    s.step((now - last) as f32);
                    if s.settled() {
                        s.target = if s.target > 300.0 { 40.0 } else { 560.0 };
                    }
                }
                draw(a)
            });
            last = now;
        }
        let Some(app) = APP.take() else { return Ok(()) };
        if let Some(p) = opt("--stats") {
            let iv: Vec<f64> = app.frames.windows(2).map(|w| (w[1] - w[0]) * 1000.0).collect();
            let cap = app.panel.capture().map(|c| {
                let s = &c.shared.stats;
                serde_json::json!({
                    "wakes": s.wakes.load(Relaxed), "relevant": s.relevant.load(Relaxed),
                    "copied_px": s.copied_px.load(Relaxed), "access_lost": s.access_lost.load(Relaxed)
                })
            });
            let j = serde_json::json!({
                "preset": format!("{preset:?}"), "backend": format!("{:?}", app.panel.backend()),
                "first_present_call_ms": first, "renders": app.panel.renders, "occluded": app.panel.occluded(), "unchanged": app.panel.unchanged, "intervals_ms": iv, "capture": cap
            });
            std::fs::write(p, j.to_string())?;
        }
        drop(app);
        let _ = DestroyWindow(hwnd);
        if msg.wParam.0 == 2 { Err("graphics device lost".into()) } else { Ok(()) }
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("glass-demo: {e}");
        std::process::exit(1);
    }
}
