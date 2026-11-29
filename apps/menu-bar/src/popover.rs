//! Quick Settings: volume slider, network state and shortcuts into Windows Settings.
use crate::sys::Net;
use glass_engine::panel::Panel;
use std::cell::RefCell;
use theme::{Role, metrics};
use ui::{Canvas, Font, Look, Text, rect};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("VitrineMenuBarPopover");
const WM_BG: u32 = WM_APP + 1;
/// Posted to the bar: wparam = level in 0..=1000, usize::MAX toggles mute.
pub const WM_SET_VOLUME: u32 = WM_APP + 30;
const W: f32 = 320.0;
const H: f32 = 232.0;

const TILES: [(&str, &str, &str); 6] = [
    ("Network", "\u{E839}", "ms-settings:network-status"),
    ("Bluetooth", "\u{E702}", "ms-settings:bluetooth"),
    ("Display", "\u{E7F4}", "ms-settings:display"),
    ("Sound", "\u{E767}", "ms-settings:sound"),
    ("Focus", "\u{E708}", "ms-settings:quiethours"),
    ("Appearance", "\u{E790}", ""),
];

struct State {
    hwnd: HWND,
    owner: HWND,
    panel: Panel,
    look: Look,
    text: Text,
    scale: f32,
    vol: Option<(f32, bool)>,
    net: Net,
    drag: bool,
    hot: Option<usize>,
}

thread_local!(static STATE: RefCell<Option<State>> = const { RefCell::new(None) });
fn with<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Handle to the single popover window; the state lives in thread-local storage.
pub struct Popover(HWND);

impl Popover {
    pub fn new(owner: HWND, look: &Look, scale: f32) -> Result<Self> {
        // SAFETY: window owned by this thread.
        unsafe {
            let inst: HINSTANCE = GetModuleHandleW(None)?.into();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: inst,
                lpszClassName: CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let m = 2 * metrics::SHADOW_MARGIN;
            let (w, h) = ((W * scale) as i32 + m, (H * scale) as i32 + m);
            let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
            let hwnd = CreateWindowExW(
                ex,
                CLASS,
                w!("Quick Settings"),
                WS_POPUP,
                0,
                0,
                w,
                h,
                Some(owner),
                None,
                Some(inst),
                None,
            )?;
            let mut panel = Panel::new(hwnd, w as u32, h as u32, look.params(Role::Text), look.palette, WM_BG)?;
            panel.set_shape(look.ap.radius * scale, metrics::SHADOW_SIGMA);
            panel.set_paused(true);
            STATE.set(Some(State {
                hwnd,
                owner,
                panel,
                look: look.clone(),
                text: Text::new()?,
                scale,
                vol: None,
                net: Net::Offline,
                drag: false,
                hot: None,
            }));
            Ok(Self(hwnd))
        }
    }

    /// `right`/`bottom`: corner of the bar the popover hangs from.
    pub fn toggle(&mut self, right: i32, bottom: i32, vol: Option<(f32, bool)>, net: Net) {
        // SAFETY: own window.
        let visible = unsafe { IsWindowVisible(self.0).as_bool() };
        if visible {
            return hide(self.0);
        }
        with(|s| {
            (s.vol, s.net) = (vol, net);
            let (w, h) = s.panel.size();
            let m = metrics::SHADOW_MARGIN;
            s.panel.set_paused(false);
            // SAFETY: own window.
            unsafe {
                let (x, y) = (right - w as i32 + m - 8, bottom - m + 6);
                let _ = SetWindowPos(s.hwnd, Some(HWND_TOPMOST), x, y, w as i32, h as i32, SWP_NOACTIVATE);
            }
            let _ = s.panel.moved();
            s.paint();
        });
        // SAFETY: own window; a click on the bar grants foreground rights.
        unsafe {
            let _ = ShowWindow(self.0, SW_SHOW);
            let _ = SetForegroundWindow(self.0);
        }
    }
    pub fn update(&mut self, vol: Option<(f32, bool)>, net: Net) {
        with(|s| {
            if !s.drag {
                s.vol = vol;
            }
            s.net = net;
            s.dirty();
        });
    }
    pub fn restyle(&mut self, look: &Look) {
        with(|s| {
            s.look = look.clone();
            s.panel.restyle(look.params(Role::Text), look.palette);
            s.panel.set_shape(look.ap.radius * s.scale, metrics::SHADOW_SIGMA);
            // SAFETY: own window.
            s.panel.set_paused(!unsafe { IsWindowVisible(s.hwnd) }.as_bool());
            s.dirty();
        });
    }
}

fn hide(h: HWND) {
    // SAFETY: own window.
    unsafe {
        let _ = ShowWindow(h, SW_HIDE);
    }
    with(|s| s.panel.set_paused(true));
}

fn tile(i: usize) -> (f32, f32, f32, f32) {
    let w = (W - 32.0 - 16.0) / 3.0;
    (16.0 + (i % 3) as f32 * (w + 8.0), 92.0 + (i / 3) as f32 * 66.0, w, 58.0)
}

impl State {
    fn dirty(&self) {
        // SAFETY: own window.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
    fn local(&self, l: LPARAM) -> (f32, f32) {
        let m = metrics::SHADOW_MARGIN as f32;
        let (x, y) = ((l.0 & 0xFFFF) as i16 as f32, (l.0 >> 16 & 0xFFFF) as i16 as f32);
        ((x - m) / self.scale, (y - m) / self.scale)
    }
    fn slider(&mut self, x: f32) {
        let v = ((x - 56.0) / (W - 56.0 - 24.0)).clamp(0.0, 1.0);
        self.vol = Some((v, false));
        // SAFETY: own bar window.
        unsafe {
            let _ = PostMessageW(Some(self.owner), WM_SET_VOLUME, WPARAM((v * 1000.0) as usize), LPARAM(0));
        }
        self.dirty();
    }
    fn tile_at(&self, l: LPARAM) -> Option<usize> {
        let (x, y) = self.local(l);
        (0..TILES.len()).find(|i| {
            let (tx, ty, w, h) = tile(*i);
            x >= tx && x < tx + w && y >= ty && y < ty + h
        })
    }
    fn paint(&mut self) {
        let pal = self.look.on_glass(self.panel.backdrop_dark());
        self.panel.set_palette(pal);
        let (s, fg, accent, on) = (self.scale, pal.text, self.look.accent, self.look.on_accent);
        let m = metrics::SHADOW_MARGIN as f32 / s;
        let (vol, net, hot, text) = (self.vol, self.net, self.hot, &mut self.text);
        let _ = self.panel.render(|dc| {
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::scale(s, s)) };
            let mut c = Canvas { dc, text };
            c.label(1, Font::Title, "Sound", rect(m + 20.0, m + 12.0, 200.0, 22.0), fg)?;
            let pct =
                vol.map_or("No device".into(), |v| if v.1 { "Muted".into() } else { format!("{:.0}%", v.0 * 100.0) });
            c.label(2, Font::Small, &pct, rect(m + W - 84.0, m + 12.0, 64.0, 22.0), fg)?;
            c.label(3, Font::Glyph, crate::volume_glyph(vol), rect(m + 20.0, m + 42.0, 28.0, 32.0), fg)?;
            let (x, w) = (m + 56.0, W - 56.0 - 24.0);
            c.rrect(rect(x, m + 55.0, w, 6.0), 3.0, fg, 0.22)?;
            let v = vol.map_or(0.0, |v| if v.1 { 0.0 } else { v.0 });
            c.rrect(rect(x, m + 55.0, (w * v).max(6.0), 6.0), 3.0, accent, 1.0)?;
            c.rrect(rect(x + w * v - 9.0, m + 49.0, 18.0, 18.0), 9.0, [1.0; 3], 1.0)?;
            for (i, (name, glyph, _)) in TILES.iter().enumerate() {
                let (tx, ty, w, h) = tile(i);
                let active = i == 0 && net != Net::Offline;
                let (bg, a, ink) =
                    if active { (accent, 1.0, on) } else { (fg, if hot == Some(i) { 0.2 } else { 0.1 }, fg) };
                c.rrect(rect(m + tx, m + ty, w, h), 14.0, bg, a)?;
                let g = if i == 0 { crate::net_glyph(net) } else { glyph };
                c.label(10 + i as u64, Font::Glyph, g, rect(m + tx + 12.0, m + ty + 6.0, 30.0, 26.0), ink)?;
                c.label(20 + i as u64, Font::Small, name, rect(m + tx + 12.0, m + ty + 32.0, w - 14.0, 20.0), ink)?;
            }
            // SAFETY: as above.
            unsafe { dc.SetTransform(&windows_numerics::Matrix3x2::identity()) };
            Ok(())
        });
    }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_PAINT => {
            with(State::paint);
            // SAFETY: own window.
            unsafe {
                let _ = ValidateRect(Some(h), None);
            }
        }
        WM_BG => {
            with(|s| {
                if s.panel.on_background(w.0).unwrap_or(true) {
                    s.dirty()
                }
            });
        }
        WM_ACTIVATE if w.0 & 0xFFFF == WA_INACTIVE as usize => hide(h),
        WM_KEYDOWN if w.0 == VK_ESCAPE.0 as usize => hide(h),
        WM_LBUTTONDOWN => {
            with(|s| {
                let (x, y) = s.local(l);
                if (40.0..80.0).contains(&y) && x >= 48.0 {
                    s.drag = true;
                    // SAFETY: own window.
                    unsafe { SetCapture(h) };
                    s.slider(x);
                } else if (40.0..80.0).contains(&y) && x >= 10.0 {
                    // SAFETY: own bar window.
                    unsafe {
                        let _ = PostMessageW(Some(s.owner), WM_SET_VOLUME, WPARAM(usize::MAX), LPARAM(0));
                    }
                }
            });
        }
        WM_MOUSEMOVE => {
            with(|s| {
                if s.drag {
                    let x = s.local(l).0;
                    s.slider(x);
                } else {
                    let hot = s.tile_at(l);
                    if hot != s.hot {
                        s.hot = hot;
                        s.dirty();
                    }
                }
            });
        }
        WM_LBUTTONUP => {
            let tile = with(|s| {
                if std::mem::take(&mut s.drag) {
                    // SAFETY: own window.
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    return None;
                }
                s.tile_at(l)
            });
            if let Some(Some(i)) = tile {
                hide(h);
                match TILES[i].2 {
                    "" => ui::appearance::launch("settings.exe", &[]),
                    uri => ui::shell::run(ui::shell::Action::Open, uri.into()),
                }
            }
        }
        // SAFETY: forwarding.
        _ => return unsafe { DefWindowProcW(h, m, w, l) },
    }
    LRESULT(0)
}
