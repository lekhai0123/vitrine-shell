//! Live window previews through DWM thumbnails (public API, composed by DWM at no cost to us).
use platform_windows::wide;
use std::cell::RefCell;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("VitrineDockPreview");
const TW: i32 = 220;
const TH: i32 = 136;
const PAD: i32 = 10;
const CAP: i32 = 24;
const MAX: usize = 5;

struct State {
    wins: Vec<isize>,
    titles: Vec<String>,
    thumbs: Vec<isize>,
    owner: isize,
    inside: bool,
}

thread_local!(static STATE: RefCell<Option<State>> = const { RefCell::new(None) });

/// Posted to the dock when the pointer leaves the preview.
pub const WM_PREVIEW_LEFT: u32 = WM_APP + 40;
/// Posted to the dock: wparam = window to activate.
pub const WM_PREVIEW_CLICK: u32 = WM_APP + 41;

pub struct Preview(HWND);

impl Preview {
    pub fn new(owner: HWND) -> Result<Self> {
        // SAFETY: window owned by this thread.
        unsafe {
            let inst: HINSTANCE = GetModuleHandleW(None)?.into();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: inst,
                lpszClassName: CLASS,
                hCursor: LoadCursorW(None, IDC_HAND)?,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let h = CreateWindowExW(ex, CLASS, w!(""), WS_POPUP, 0, 0, 10, 10, Some(owner), None, Some(inst), None)?;
            Ok(Self(h))
        }
    }
    pub fn visible(&self) -> bool {
        // SAFETY: own window.
        unsafe { IsWindowVisible(self.0).as_bool() }
    }
    pub fn hwnd(&self) -> HWND {
        self.0
    }
    pub fn hide(&self) {
        if !self.visible() {
            return;
        }
        // SAFETY: own window and thumbnails.
        unsafe {
            let _ = ShowWindow(self.0, SW_HIDE);
        }
        if let Some(s) = STATE.take() {
            for t in s.thumbs {
                // SAFETY: registered by us.
                unsafe {
                    let _ = DwmUnregisterThumbnail(t);
                }
            }
        }
    }
    /// `anchor` is the screen point the preview is centred on; `up` places it above the point.
    pub fn show(&self, owner: HWND, wins: &[isize], anchor: POINT, edge: theme::Edge) {
        self.hide();
        let wins: Vec<isize> = wins.iter().copied().take(MAX).collect();
        if wins.is_empty() {
            return;
        }
        let (w, h) = (PAD + wins.len() as i32 * (TW + PAD), PAD + CAP + TH + PAD);
        let (x, y) = match edge {
            theme::Edge::Bottom => (anchor.x - w / 2, anchor.y - h),
            theme::Edge::Left => (anchor.x, anchor.y - h / 2),
            theme::Edge::Right => (anchor.x - w, anchor.y - h / 2),
        };
        let mut thumbs = vec![];
        // SAFETY: own window; thumbnails unregistered in hide().
        unsafe {
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromPoint(anchor, MONITOR_DEFAULTTOPRIMARY), &mut mi);
            let x = x.clamp(mi.rcWork.left + 4, (mi.rcWork.right - w - 4).max(mi.rcWork.left + 4));
            let y = y.clamp(mi.rcWork.top + 4, (mi.rcWork.bottom - h - 4).max(mi.rcWork.top + 4));
            let _ = SetWindowPos(self.0, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
            let _ = SetWindowRgn(self.0, Some(CreateRoundRectRgn(0, 0, w + 1, h + 1, 24, 24)), false);
            for (i, src) in wins.iter().enumerate() {
                let Ok(t) = DwmRegisterThumbnail(self.0, HWND(*src as _)) else { continue };
                let size = DwmQueryThumbnailSourceSize(t).unwrap_or(SIZE { cx: TW, cy: TH });
                let k = (TW as f32 / size.cx.max(1) as f32).min(TH as f32 / size.cy.max(1) as f32).min(1.0);
                let (tw, th) = ((size.cx as f32 * k) as i32, (size.cy as f32 * k) as i32);
                let left = PAD + i as i32 * (TW + PAD) + (TW - tw) / 2;
                let top = PAD + CAP + (TH - th) / 2;
                let p = DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE,
                    rcDestination: RECT { left, top, right: left + tw, bottom: top + th },
                    fVisible: true.into(),
                    ..Default::default()
                };
                let _ = DwmUpdateThumbnailProperties(t, &p);
                thumbs.push(t);
            }
        }
        let titles = wins.iter().map(|w| crate::track::title(HWND(*w as _))).collect();
        STATE.set(Some(State { wins, titles, thumbs, owner: owner.0 as isize, inside: false }));
        // SAFETY: own window.
        unsafe {
            let _ = ShowWindow(self.0, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(Some(self.0), None, true);
        }
    }
}

fn index(l: LPARAM) -> usize {
    ((((l.0 & 0xFFFF) as i16 as i32 - PAD / 2).max(0)) / (TW + PAD)) as usize
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: GDI objects released; messages posted to our own dock window.
    unsafe {
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(h, &mut rc);
                let bg = CreateSolidBrush(COLORREF(0x0026_2422));
                FillRect(dc, &rc, bg);
                let _ = DeleteObject(bg.into());
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(0x00F0_F0F0));
                let face = wide(theme::metrics::FONT);
                let mut lf = LOGFONTW { lfHeight: -13, lfQuality: CLEARTYPE_QUALITY, ..Default::default() };
                lf.lfFaceName[..face.len().min(31)].copy_from_slice(&face[..face.len().min(31)]);
                let f = CreateFontIndirectW(&lf);
                let old = SelectObject(dc, f.into());
                STATE.with_borrow(|s| {
                    for (i, t) in s.iter().flat_map(|s| s.titles.iter()).enumerate() {
                        let left = PAD + i as i32 * (TW + PAD);
                        let mut r = RECT { left, top: PAD - 2, right: left + TW, bottom: PAD + CAP - 4 };
                        let mut t: Vec<u16> = t.encode_utf16().collect();
                        DrawTextW(dc, &mut t, &mut r, DT_SINGLELINE | DT_END_ELLIPSIS | DT_VCENTER | DT_NOPREFIX);
                    }
                });
                SelectObject(dc, old);
                let _ = DeleteObject(f.into());
                let _ = EndPaint(h, &ps);
            }
            WM_MOUSEMOVE => {
                let first =
                    STATE.with_borrow_mut(|s| s.as_mut().is_some_and(|s| !std::mem::replace(&mut s.inside, true)));
                if first {
                    use windows::Win32::UI::Input::KeyboardAndMouse::*;
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: h,
                        ..Default::default()
                    };
                    let _ = TrackMouseEvent(&mut t);
                }
            }
            // WM_MOUSELEAVE
            0x02A3 => {
                if let Some(o) = STATE.with_borrow(|s| s.as_ref().map(|s| s.owner)) {
                    let _ = PostMessageW(Some(HWND(o as _)), WM_PREVIEW_LEFT, WPARAM(0), LPARAM(0));
                }
            }
            WM_LBUTTONUP | WM_MBUTTONUP => {
                let hit = STATE.with_borrow(|s| s.as_ref().and_then(|s| Some((s.owner, *s.wins.get(index(l))?))));
                if let Some((o, win)) = hit {
                    if m == WM_MBUTTONUP {
                        let _ = PostMessageW(Some(HWND(win as _)), WM_CLOSE, WPARAM(0), LPARAM(0));
                    } else {
                        let _ = PostMessageW(Some(HWND(o as _)), WM_PREVIEW_CLICK, WPARAM(win as usize), LPARAM(0));
                    }
                }
            }
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            _ => return DefWindowProcW(h, m, w, l),
        }
    }
    LRESULT(0)
}
