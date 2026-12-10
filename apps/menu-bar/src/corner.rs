//! The left corner of the integrated menu bar: the Vitrine menu, CPU and memory. A window of its own, so that
//! beside a floating dock each corner is a glass pill of its own; over the fixed dock both draw on its glass.
use glass_engine::panel::Panel;
use theme::{GlassParams, Palette};
use ui::{Canvas, Font, Text, rect};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// Posted to the bar. wParam: 0 the pointer left, 1 it is over the logo, 2 the logo was clicked,
/// 3 a new background (lParam: the panel's own wParam), 4 a click anywhere on the corner.
pub const WM_CORNER: u32 = WM_APP + 20;
const BG: u32 = WM_APP + 21;
const CLASS: PCWSTR = w!("VitrineMenuBarCorner");
/// The logo's end, logical.
const LOGO: f32 = 44.0;

pub struct Corner {
    pub hwnd: HWND,
    pub panel: Panel,
    text: Text,
}

impl Corner {
    pub fn new(owner: HWND, params: GlassParams, palette: Palette) -> Result<Self> {
        // SAFETY: class registered once per process (later calls fail harmlessly); window owned by this thread.
        unsafe {
            let inst: HINSTANCE = GetModuleHandleW(None)?.into();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: inst,
                lpszClassName: CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let hwnd = CreateWindowExW(
                ex,
                CLASS,
                w!("Vitrine Menu Bar"),
                WS_POPUP,
                0,
                0,
                100,
                30,
                None,
                None,
                Some(inst),
                None,
            )?;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, owner.0 as isize);
            let panel = Panel::new(hwnd, 100, 30, params, palette, BG)?;
            Ok(Self { hwnd, panel, text: Text::new()? })
        }
    }

    /// Width the corner needs, logical.
    pub fn width(&mut self, load: &str) -> f32 {
        if load.is_empty() {
            LOGO + 4.0
        } else {
            50.0 + Canvas::measure_with(&mut self.text, 9, Font::Small, load).unwrap_or(120.0) + 16.0
        }
    }

    pub fn draw(&mut self, scale: f32, hh: f32, load: &str, fg: [f32; 3], hot: bool) -> Result<()> {
        let text = &mut self.text;
        self.panel.render(|dc| {
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::scale(scale, scale)) };
            let mut c = Canvas { dc, text };
            if hot {
                c.rrect(rect(8.0, 3.0, 32.0, hh - 6.0), 7.0, fg, 0.14)?;
            }
            c.label(1, Font::Glyph, "\u{E9F5}", rect(15.0, 0.0, 24.0, hh), fg)?;
            if !load.is_empty() {
                c.label(9, Font::Small, load, rect(50.0, 0.0, 400.0, hh), fg)?;
            }
            // SAFETY: as above.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::identity()) };
            Ok(())
        })
    }
}

impl Drop for Corner {
    fn drop(&mut self) {
        // SAFETY: own window.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: own window; the bar's window handle is stored in its user data.
    unsafe {
        let owner = HWND(GetWindowLongPtrW(h, GWLP_USERDATA) as _);
        let post = |a: usize, b: isize| {
            let _ = PostMessageW(Some(owner), WM_CORNER, WPARAM(a), LPARAM(b));
        };
        let on_logo = || (l.0 & 0xFFFF) as i16 as f32 / (ui::dpi(h) as f32 / 96.0) <= LOGO;
        match m {
            BG => {
                post(3, w.0 as isize);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    ..Default::default()
                };
                let _ = TrackMouseEvent(&mut t);
                post(usize::from(on_logo()), 0);
                LRESULT(0)
            }
            // WM_MOUSELEAVE
            0x02A3 => {
                post(0, 0);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                // A click here closes an open panel of the bar, as any click outside it does.
                post(4, 0);
                if on_logo() {
                    post(2, 0);
                }
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}
