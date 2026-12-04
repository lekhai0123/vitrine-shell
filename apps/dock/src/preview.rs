//! Live window previews. The card is drawn once into a layered window (no graphics device of its own); the
//! pictures are DWM thumbnails in a second, click-through window above it, composed by DWM at no cost to us.
use std::cell::RefCell;
use theme::Edge;
use ui::{Canvas, Font, Look, Text, rect};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("VitrineDockPreview");
const STAGE: PCWSTR = w!("VitrineDockPreviewStage");
// Logical sizes.
const TW: f32 = 220.0;
const TH: f32 = 136.0;
const PAD: f32 = 10.0;
const CAP: f32 = 28.0;
const M: f32 = 14.0;
const MAX: usize = 5;
/// Watches windows that were asked to close.
const T_CLOSING: usize = 1;
/// A dragged file rests on a thumbnail: that window comes forward.
const T_SPRING: usize = 2;
/// The pointer rests on a thumbnail: that window is shown in place (peek).
const T_PEEK: usize = 3;
const PEEK_MS: u32 = 400;
/// While peeking: the pointer leaving the preview is not always reported (the peek covers the screen), so it is checked.
const T_PEEK_WATCH: usize = 4;
const DIM: PCWSTR = w!("VitrineDockPeekDim");
const HOST: PCWSTR = w!("VitrineDockPeek");

/// Peek, as on the taskbar: the window under the pointer shown at its real place and size over a dimmed screen,
/// with the documented DWM thumbnail API. Neither window takes the pointer.
struct Peek {
    dim: HWND,
    host: HWND,
    shown: Option<(isize, isize)>,
}

thread_local!(static PEEK: RefCell<Option<Peek>> = const { RefCell::new(None) });

fn peek_windows() -> Option<(HWND, HWND)> {
    // SAFETY: windows owned by this thread; classes registered once.
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None).ok()?.into();
        let dim = WNDCLASSW {
            lpfnWndProc: Some(stageproc),
            hInstance: inst,
            lpszClassName: DIM,
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            ..Default::default()
        };
        RegisterClassW(&dim);
        let host =
            WNDCLASSW { lpfnWndProc: Some(stageproc), hInstance: inst, lpszClassName: HOST, ..Default::default() };
        RegisterClassW(&host);
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
        let d = CreateWindowExW(ex | WS_EX_LAYERED, DIM, w!(""), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None)
            .ok()?;
        let _ = SetLayeredWindowAttributes(d, COLORREF(0), 96, LWA_ALPHA);
        let h = CreateWindowExW(
            ex | WS_EX_NOREDIRECTIONBITMAP,
            HOST,
            w!(""),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(inst),
            None,
        )
        .ok()?;
        Some((d, h))
    }
}

/// Where a window is on screen; a minimised one by where it returns to.
fn place_of(w: HWND) -> RECT {
    let mut r = RECT::default();
    // SAFETY: plain queries of a foreign window.
    unsafe {
        if IsIconic(w).as_bool() {
            let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(w, &mut p).is_ok() {
                // Workspace coordinates: relative to the work area of its monitor.
                let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                let _ = GetMonitorInfoW(MonitorFromRect(&p.rcNormalPosition, MONITOR_DEFAULTTOPRIMARY), &mut mi);
                let (dx, dy) = (mi.rcWork.left - mi.rcMonitor.left, mi.rcWork.top - mi.rcMonitor.top);
                r = p.rcNormalPosition;
                (r.left, r.right, r.top, r.bottom) = (r.left + dx, r.right + dx, r.top + dy, r.bottom + dy);
            }
        } else {
            let _ = GetWindowRect(w, &mut r);
        }
    }
    r
}

/// Shows `win` in place, or nothing. `above`: the windows that stay on top of the peek (dock, preview).
fn peek(win: Option<isize>, above: &[HWND]) {
    PEEK.with_borrow_mut(|p| {
        if p.is_none() {
            *p = peek_windows().map(|(dim, host)| Peek { dim, host, shown: None });
        }
        let Some(p) = p else { return };
        if p.shown.map(|s| s.0) == win {
            return;
        }
        // SAFETY: own windows and thumbnail; the source window may be gone, which only fails.
        unsafe {
            if let Some((_, t)) = p.shown.take() {
                let _ = DwmUnregisterThumbnail(t);
            }
            let Some(w) = win else {
                let _ = ShowWindow(p.host, SW_HIDE);
                let _ = ShowWindow(p.dim, SW_HIDE);
                return;
            };
            let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
            let (cx, cy) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
            let f = SWP_NOACTIVATE | SWP_SHOWWINDOW;
            let _ = SetWindowPos(p.dim, Some(HWND_TOPMOST), x, y, cx, cy, f);
            let _ = SetWindowPos(p.host, Some(HWND_TOPMOST), x, y, cx, cy, f);
            let Ok(t) = DwmRegisterThumbnail(p.host, HWND(w as _)) else { return };
            let r = place_of(HWND(w as _));
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: RECT { left: r.left - x, top: r.top - y, right: r.right - x, bottom: r.bottom - y },
                opacity: 255,
                fVisible: true.into(),
                fSourceClientAreaOnly: false.into(),
                ..Default::default()
            };
            let _ = DwmUpdateThumbnailProperties(t, &props);
            p.shown = Some((w, t));
            // The dock and the preview stay on top of the peek.
            for a in above {
                let _ = SetWindowPos(*a, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    });
}

fn peek_off() {
    peek(None, &[]);
}

/// What the pointer is on: a window, and whether it is its close button.
type Hot = Option<(usize, bool)>;

struct State {
    wins: Vec<isize>,
    titles: Vec<String>,
    /// Small icon of each window: premultiplied BGRA and side length.
    icons: Vec<Option<(Vec<u8>, u32)>>,
    /// Windows asked to close, and whether the second way was tried.
    closing: Vec<(isize, bool)>,
    thumbs: Vec<isize>,
    owner: isize,
    stage: isize,
    anchor: POINT,
    edge: Edge,
    look: Look,
    scale: f32,
    inside: bool,
    hot: Hot,
    down: Hot,
    /// The window a dragged file rests on, waiting for T_SPRING.
    spring: Option<isize>,
    /// Ticks left to wait for closing windows; a "save changes?" question may keep one alive.
    waiting: u32,
}

thread_local!(static STATE: RefCell<Option<State>> = const { RefCell::new(None) });
thread_local!(static TEXT: RefCell<Option<Text>> = const { RefCell::new(None) });

/// Posted to the dock when the pointer leaves the preview.
pub const WM_PREVIEW_LEFT: u32 = WM_APP + 40;
/// Posted to the dock: wparam = window to activate.
pub const WM_PREVIEW_CLICK: u32 = WM_APP + 41;

pub struct Preview {
    card: HWND,
    stage: HWND,
}

impl Preview {
    pub fn new(owner: HWND) -> Result<Self> {
        // SAFETY: windows owned by this thread.
        unsafe {
            let inst: HINSTANCE = GetModuleHandleW(None)?.into();
            for (class, proc) in [(CLASS, wndproc as unsafe extern "system" fn(_, _, _, _) -> _), (STAGE, stageproc)] {
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(proc),
                    hInstance: inst,
                    lpszClassName: class,
                    hCursor: LoadCursorW(None, IDC_HAND)?,
                    ..Default::default()
                };
                RegisterClassW(&wc);
            }
            let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let make = |class, ex, owner| {
                CreateWindowExW(ex, class, w!(""), WS_POPUP, 0, 0, 10, 10, Some(owner), None, Some(inst), None)
            };
            let card = make(CLASS, ex | WS_EX_LAYERED, owner)?;
            let stage = make(STAGE, ex | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TRANSPARENT, card)?;
            // Files dragged onto a thumbnail bring that window forward, as on the taskbar.
            let _ = windows::Win32::System::Ole::RegisterDragDrop(card, &spring_target(card));
            Ok(Self { card, stage })
        }
    }
    pub fn visible(&self) -> bool {
        // SAFETY: own window.
        unsafe { IsWindowVisible(self.card).as_bool() }
    }
    pub fn rect(&self) -> RECT {
        let mut r = RECT::default();
        // SAFETY: own window.
        unsafe {
            let _ = GetWindowRect(self.card, &mut r);
        }
        r
    }
    pub fn owns(&self, h: HWND) -> bool {
        h == self.card || h == self.stage
    }
    pub fn hide(&self) {
        if self.visible() {
            hide(self.card);
        }
    }
    /// `anchor` is the screen point the preview sits at, on the side away from `edge`.
    pub fn show(&self, owner: HWND, wins: &[isize], anchor: POINT, edge: Edge, look: &Look, scale: f32) {
        self.hide();
        let wins: Vec<isize> = wins.iter().copied().take(MAX).collect();
        if wins.is_empty() {
            return;
        }
        STATE.set(Some(State {
            wins,
            titles: vec![],
            icons: vec![],
            closing: vec![],
            thumbs: vec![],
            owner: owner.0 as isize,
            stage: self.stage.0 as isize,
            anchor,
            edge,
            look: look.clone(),
            scale,
            inside: false,
            hot: None,
            down: None,
            spring: None,
            waiting: 0,
        }));
        arrange(self.card);
        // SAFETY: own windows.
        unsafe {
            let _ = ShowWindow(self.card, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(self.stage, SW_SHOWNOACTIVATE);
        }
    }
}

fn hide(card: HWND) {
    peek_off();
    // Taken out first: hiding re-enters this module.
    let s = STATE.take();
    // SAFETY: own windows and thumbnails.
    unsafe {
        let _ = KillTimer(Some(card), T_CLOSING);
        if let Some(s) = &s {
            let _ = ShowWindow(HWND(s.stage as _), SW_HIDE);
        }
        let _ = ShowWindow(card, SW_HIDE);
        for t in s.iter().flat_map(|s| &s.thumbs) {
            let _ = DwmUnregisterThumbnail(*t);
        }
    }
}

/// Logical size of the card without its shadow margin.
fn extent(n: usize) -> (f32, f32) {
    (PAD + n as f32 * (TW + PAD), PAD + CAP + TH + PAD)
}

/// Places both windows for the current list and registers the thumbnails.
fn arrange(card: HWND) {
    let Some((stage, wins, anchor, edge, z, old)) = STATE.with_borrow_mut(|s| {
        let s = s.as_mut()?;
        s.titles = s.wins.iter().map(|w| crate::track::title(HWND(*w as _))).collect();
        s.icons = s.wins.iter().map(|w| window_icon(HWND(*w as _))).collect();
        (s.hot, s.down) = (None, None);
        Some((HWND(s.stage as _), s.wins.clone(), s.anchor, s.edge, s.scale, std::mem::take(&mut s.thumbs)))
    }) else {
        return;
    };
    let (lw, lh) = extent(wins.len());
    let px = |v: f32| (v * z).round() as i32;
    let (w, h) = (px(lw + 2.0 * M), px(lh + 2.0 * M));
    let (x, y) = match edge {
        Edge::Bottom => (anchor.x - w / 2, anchor.y - h + px(M)),
        Edge::Left => (anchor.x - px(M), anchor.y - h / 2),
        Edge::Right => (anchor.x - w + px(M), anchor.y - h / 2),
    };
    let mut thumbs = vec![];
    // SAFETY: own windows; thumbnails are unregistered before they are replaced and when hiding.
    unsafe {
        for t in old {
            let _ = DwmUnregisterThumbnail(t);
        }
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromPoint(anchor, MONITOR_DEFAULTTOPRIMARY), &mut mi);
        let (r, m) = (mi.rcWork, px(M));
        let x = x.clamp(r.left - m + 4, (r.right - w + m - 4).max(r.left - m + 4));
        let y = y.clamp(r.top - m + 4, (r.bottom - h + m - 4).max(r.top - m + 4));
        let _ = SetWindowPos(card, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
        let _ = SetWindowPos(stage, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
        for (i, src) in wins.iter().enumerate() {
            let Ok(t) = DwmRegisterThumbnail(stage, HWND(*src as _)) else { continue };
            let size = DwmQueryThumbnailSourceSize(t).unwrap_or(SIZE { cx: 16, cy: 9 });
            let (bw, bh) = (TW * z, TH * z);
            let k = (bw / size.cx.max(1) as f32).min(bh / size.cy.max(1) as f32).min(1.0);
            let (tw, th) = ((size.cx as f32 * k) as i32, (size.cy as f32 * k) as i32);
            let left = px(M + PAD + i as f32 * (TW + PAD)) + (px(TW) - tw) / 2;
            let top = px(M + PAD + CAP) + (px(TH) - th) / 2;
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
    STATE.with_borrow_mut(|s| {
        if let Some(s) = s {
            s.thumbs = thumbs;
        }
    });
    let _ = paint(card);
}

/// Small icon of a window, as premultiplied pixels.
fn window_icon(h: HWND) -> Option<(Vec<u8>, u32)> {
    // SAFETY: the window may belong to a hung program, hence the timeouts; GDI objects released.
    unsafe {
        let ask = |kind: u32| {
            let mut r = 0usize;
            let ok = SendMessageTimeoutW(
                h,
                WM_GETICON,
                WPARAM(kind as usize),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                100,
                Some(&mut r),
            );
            (ok.0 != 0 && r != 0).then_some(r)
        };
        let icon = ask(ICON_SMALL2)
            .or_else(|| ask(ICON_SMALL))
            .or_else(|| ask(ICON_BIG))
            .or_else(|| Some(GetClassLongPtrW(h, GCLP_HICONSM)).filter(|v| *v != 0))
            .or_else(|| Some(GetClassLongPtrW(h, GCLP_HICON)).filter(|v| *v != 0))?;
        let icon = HICON(icon as _);
        let n = 32i32;
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: n,
                biHeight: -n,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let out = CreateDIBSection(Some(screen), &bi, DIB_RGB_COLORS, &mut bits, None, 0).ok().and_then(|bmp| {
            let old = SelectObject(dc, bmp.into());
            let ok = DrawIconEx(dc, 0, 0, icon, n, n, 0, None, DI_NORMAL).is_ok();
            SelectObject(dc, old);
            let px = std::slice::from_raw_parts(bits as *const u8, (n * n * 4) as usize).to_vec();
            let _ = DeleteObject(bmp.into());
            ok.then_some(px)
        });
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        let mut px = out?;
        let (v, _) = px.as_chunks_mut::<4>();
        // Old icons have no alpha channel: whatever was drawn is opaque.
        if v.iter().all(|p| p[3] == 0) {
            v.iter_mut().filter(|p| p[0] | p[1] | p[2] != 0).for_each(|p| p[3] = 255);
        }
        Some((px, n as u32))
    }
}

fn close_box(i: usize) -> D2D_RECT_F {
    rect(PAD + i as f32 * (TW + PAD) + TW - 22.0, PAD - 1.0, 22.0, 22.0)
}

fn paint(card: HWND) -> Result<()> {
    STATE.with_borrow(|s| {
        let Some(s) = s else { return Ok(()) };
        let mut rc = RECT::default();
        // SAFETY: GDI objects are released on every path; D2D draws into the DIB before it is presented.
        unsafe {
            GetWindowRect(card, &mut rc)?;
            let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(screen), &bi, DIB_RGB_COLORS, &mut bits, None, 0);
            let r = bmp.and_then(|bmp| {
                let old = SelectObject(dc, bmp.into());
                let r = draw(s, dc, w, h);
                if r.is_ok() {
                    let (at, size, zero) = (POINT { x: rc.left, y: rc.top }, SIZE { cx: w, cy: h }, POINT::default());
                    let blend = BLENDFUNCTION {
                        BlendOp: AC_SRC_OVER as u8,
                        SourceConstantAlpha: 255,
                        AlphaFormat: AC_SRC_ALPHA as u8,
                        ..Default::default()
                    };
                    let _ = UpdateLayeredWindow(
                        card,
                        Some(screen),
                        Some(&at),
                        Some(&size),
                        Some(dc),
                        Some(&zero),
                        COLORREF(0),
                        Some(&blend),
                        ULW_ALPHA,
                    );
                }
                SelectObject(dc, old);
                let _ = DeleteObject(bmp.into());
                r
            });
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen);
            r
        }
    })
}

fn draw(s: &State, dc: HDC, w: i32, h: i32) -> Result<()> {
    // SAFETY: the target is bound to the DIB for this call only.
    unsafe {
        let f: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let rt = f.CreateDCRenderTarget(&props)?;
        rt.BindDC(dc, &RECT { left: 0, top: 0, right: w, bottom: h })?;
        let d: ID2D1DeviceContext = rt.cast()?;
        d.BeginDraw();
        d.Clear(None);
        d.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let z = s.scale;
        d.SetTransform(&windows_numerics::Matrix3x2 { M11: z, M12: 0.0, M21: 0.0, M22: z, M31: M * z, M32: M * z });
        let r = TEXT.with_borrow_mut(|t| {
            if t.is_none() {
                *t = Some(Text::new()?);
            }
            match t {
                Some(text) => content(s, &mut Canvas { dc: &d, text }),
                None => Ok(()),
            }
        });
        d.EndDraw(None, None)?;
        r
    }
}

fn content(s: &State, c: &mut Canvas) -> Result<()> {
    let (lw, lh) = extent(s.wins.len());
    let pal = s.look.palette;
    let (fg, dark) = (pal.text, s.look.dark);
    let radius = s.look.ap.radius.min(18.0);
    for i in 0..10 {
        let g = 11.0 - i as f32;
        c.rrect(rect(-g, -g + 2.0, lw + 2.0 * g, lh + 2.0 * g), radius + g, [0.0; 3], 0.012)?;
    }
    c.rrect(rect(-1.0, -1.0, lw + 2.0, lh + 2.0), radius + 1.0, fg, 0.14)?;
    c.rrect(rect(0.0, 0.0, lw, lh), radius, pal.clear, 1.0)?;
    for (i, title) in s.titles.iter().enumerate() {
        let x = PAD + i as f32 * (TW + PAD);
        let hot = s.hot.filter(|h| h.0 == i);
        if hot.is_some() {
            let r = rect(x - 5.0, 5.0, TW + 10.0, lh - 10.0);
            c.rrect(r, (radius - 5.0).max(6.0), fg, if dark { 0.12 } else { 0.10 })?;
        }
        let mut tx = x + 2.0;
        if let Some(Some((px, n))) = s.icons.get(i) {
            let b = ui::bitmap(c.dc, px, *n, *n)?;
            let r = rect(x + 2.0, PAD + 1.0, 16.0, 16.0);
            // SAFETY: inside BeginDraw/EndDraw.
            unsafe { c.dc.DrawBitmap(&b, Some(&r), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None) };
            tx += 22.0;
        }
        let tr = rect(tx, PAD - 2.0, TW - 30.0 - (tx - x - 2.0), CAP - 4.0);
        c.label(i as u64, Font::Small, title, tr, fg)?;
        let b = close_box(i);
        let on = hot == Some((i, true));
        if on {
            c.rrect(b, 11.0, [0.91, 0.24, 0.21], 1.0)?;
        } else {
            c.rrect(b, 11.0, fg, 0.10)?;
        }
        let ink = if on { [1.0; 3] } else { fg };
        c.glyph(10 + i as u64, rect(b.left + 6.0, b.top + 6.0, 10.0, 10.0), 1.0, "\u{E711}", ink, 1.0)?;
    }
    Ok(())
}

#[windows::core::implement(windows::Win32::System::Ole::IDropTarget)]
struct Spring {
    card: isize,
}

fn spring_target(card: HWND) -> windows::Win32::System::Ole::IDropTarget {
    Spring { card: card.0 as isize }.into()
}

impl Spring {
    /// The thumbnail under the dragged file: highlighted, and the wait starts again when it changes.
    fn over(&self, pt: &POINTL) {
        let card = HWND(self.card as _);
        let mut p = POINT { x: pt.x, y: pt.y };
        // SAFETY: own window.
        unsafe {
            let _ = ScreenToClient(card, &mut p);
        }
        let l = LPARAM(((p.y as isize) << 16) | (p.x as isize & 0xFFFF));
        let (changed, restart) = STATE.with_borrow_mut(|s| {
            let Some(s) = s.as_mut() else { return (false, false) };
            let hot = at(s, l).map(|(i, _)| (i, false));
            let win = hot.and_then(|(i, _)| s.wins.get(i).copied());
            let changed = std::mem::replace(&mut s.hot, hot) != hot;
            let restart = s.spring != win;
            s.spring = win;
            s.inside = true;
            (changed, restart)
        });
        // SAFETY: own window and timer.
        unsafe {
            if changed {
                let _ = paint(card);
            }
            if restart {
                let _ = SetTimer(Some(card), T_SPRING, crate::SPRING_MS, None);
            }
        }
    }
    fn none(e: *mut windows::Win32::System::Ole::DROPEFFECT) {
        // SAFETY: OLE passes a valid in/out pointer. A thumbnail is not a place to drop on.
        unsafe { *e = windows::Win32::System::Ole::DROPEFFECT_NONE };
    }
}

impl windows::Win32::System::Ole::IDropTarget_Impl for Spring_Impl {
    fn DragEnter(
        &self,
        _: windows::core::Ref<windows::Win32::System::Com::IDataObject>,
        _: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        e: *mut windows::Win32::System::Ole::DROPEFFECT,
    ) -> Result<()> {
        self.over(pt);
        Spring::none(e);
        Ok(())
    }
    fn DragOver(
        &self,
        _: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        e: *mut windows::Win32::System::Ole::DROPEFFECT,
    ) -> Result<()> {
        self.over(pt);
        Spring::none(e);
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        let card = HWND(self.card as _);
        STATE.with_borrow_mut(|s| {
            if let Some(s) = s.as_mut() {
                (s.hot, s.inside, s.spring) = (None, false, None);
            }
        });
        // SAFETY: own window and timer; the dock decides whether the preview goes.
        unsafe {
            let _ = KillTimer(Some(card), T_SPRING);
            let _ = paint(card);
            if let Some(o) = STATE.with_borrow(|s| s.as_ref().map(|s| HWND(s.owner as _))) {
                let _ = PostMessageW(Some(o), WM_PREVIEW_LEFT, WPARAM(0), LPARAM(0));
            }
        }
        Ok(())
    }
    fn Drop(
        &self,
        _: windows::core::Ref<windows::Win32::System::Com::IDataObject>,
        _: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS,
        _: &POINTL,
        e: *mut windows::Win32::System::Ole::DROPEFFECT,
    ) -> Result<()> {
        self.DragLeave()?;
        Spring::none(e);
        Ok(())
    }
}

/// What stays above a peek: the dock and this preview.
fn above(card: HWND) -> Vec<HWND> {
    STATE.with_borrow(|s| s.as_ref().map_or(vec![card], |s| vec![HWND(s.owner as _), card, HWND(s.stage as _)]))
}

fn at(s: &State, l: LPARAM) -> Hot {
    let x = (l.0 & 0xFFFF) as i16 as f32 / s.scale - M;
    let y = (l.0 >> 16 & 0xFFFF) as i16 as f32 / s.scale - M;
    let (lw, lh) = extent(s.wins.len());
    if x < 0.0 || y < 0.0 || x >= lw || y >= lh {
        return None;
    }
    let i = (((x - PAD / 2.0).max(0.0)) / (TW + PAD)) as usize;
    let b = close_box(i);
    let on = x >= b.left - 4.0 && x < b.right + 4.0 && y < b.bottom + 4.0;
    (i < s.wins.len()).then_some((i, on))
}

fn ask_to_close(card: HWND, i: usize) {
    let win = STATE.with_borrow_mut(|s| {
        let s = s.as_mut()?;
        s.waiting = 30;
        let w = s.wins.get(i).copied()?;
        s.closing.push((w, false));
        Some(w)
    });
    if let Some(w) = win {
        // SAFETY: asynchronous request; own timer. Some programs ignore SC_CLOSE from another process.
        unsafe {
            let _ = PostMessageW(Some(HWND(w as _)), WM_CLOSE, WPARAM(0), LPARAM(0));
            let _ = SetTimer(Some(card), T_CLOSING, 100, None);
        }
    }
}

/// Drops windows that are gone. Returns whether something is left to show.
fn prune(card: HWND) -> bool {
    let (changed, left) = STATE.with_borrow_mut(|s| {
        let Some(s) = s else { return (false, 0) };
        let n = s.wins.len();
        // SAFETY: plain queries.
        s.wins.retain(|w| unsafe { IsWindowVisible(HWND(*w as _)).as_bool() });
        s.waiting = s.waiting.saturating_sub(1);
        // Some programs ignore WM_CLOSE but answer the system menu's Close; try that once after a moment.
        if s.waiting < 24 {
            for (w, tried) in s.closing.iter_mut().filter(|c| !c.1) {
                *tried = true;
                // SAFETY: asynchronous request to a window that may be gone.
                unsafe {
                    let h = HWND(*w as _);
                    if IsWindowVisible(h).as_bool()
                        && PostMessageW(Some(h), WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0)).is_err()
                    {
                        // A program running as administrator does not take messages from us.
                        platform_windows::log::write("preview: a window refused to be closed (elevated?)");
                    }
                }
            }
        }
        if s.waiting == 0 {
            // SAFETY: own timer; posting to our own dock.
            unsafe {
                let _ = KillTimer(Some(card), T_CLOSING);
                // Still there after three seconds: it is most likely asking something ("Save changes?"), which is
                // only seen when the window comes to the front.
                for (w, _) in s.closing.drain(..) {
                    if IsWindowVisible(HWND(w as _)).as_bool() {
                        let _ = PostMessageW(
                            Some(HWND(s.owner as _)),
                            crate::WM_PREVIEW_CLICK,
                            WPARAM(w as usize),
                            LPARAM(0),
                        );
                    }
                }
            }
        }
        (s.wins.len() != n, s.wins.len())
    });
    if changed && left > 0 {
        arrange(card);
    }
    left > 0
}

unsafe extern "system" fn stageproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    // SAFETY: forwarding.
    unsafe { DefWindowProcW(h, m, w, l) }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: own windows; messages posted to our own dock window.
    unsafe {
        let owner = || STATE.with_borrow(|s| s.as_ref().map(|s| HWND(s.owner as _)));
        match m {
            WM_MOUSEMOVE => {
                let (first, changed, on) = STATE.with_borrow_mut(|s| {
                    let Some(s) = s else { return (false, false, None) };
                    let hot = at(s, l);
                    let changed = std::mem::replace(&mut s.hot, hot) != hot;
                    (!std::mem::replace(&mut s.inside, true), changed, hot.map(|(i, _)| s.wins[i]))
                });
                if changed {
                    let _ = paint(h);
                    // Resting on a thumbnail shows its window in place; once shown, moving on switches at once.
                    let peeking = PEEK.with_borrow(|p| p.as_ref().is_some_and(|p| p.shown.is_some()));
                    match on {
                        Some(win) if peeking => peek(Some(win), &above(h)),
                        Some(_) => {
                            let _ = SetTimer(Some(h), T_PEEK, PEEK_MS, None);
                        }
                        None => {}
                    }
                }
                if first {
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
                let _ = KillTimer(Some(h), T_PEEK);
                peek_off();
                STATE.with_borrow_mut(|s| {
                    if let Some(s) = s {
                        (s.hot, s.inside) = (None, false);
                    }
                });
                let _ = paint(h);
                if let Some(o) = owner() {
                    let _ = PostMessageW(Some(o), WM_PREVIEW_LEFT, WPARAM(0), LPARAM(0));
                }
            }
            WM_LBUTTONDOWN | WM_MBUTTONDOWN => {
                STATE.with_borrow_mut(|s| {
                    if let Some(s) = s {
                        s.down = at(s, l);
                    }
                });
            }
            WM_LBUTTONUP | WM_MBUTTONUP => {
                let _ = KillTimer(Some(h), T_PEEK);
                peek_off();
                let hit = STATE.with_borrow_mut(|s| {
                    let s = s.as_mut()?;
                    let down = s.down.take();
                    // Pressed and released on the same thing.
                    at(s, l).filter(|h| Some(*h) == down).map(|h| (h, s.wins[h.0]))
                });
                match hit {
                    Some(((i, true), _)) => ask_to_close(h, i),
                    Some(((i, _), _)) if m == WM_MBUTTONUP => ask_to_close(h, i),
                    Some((_, win)) => {
                        if let Some(o) = owner() {
                            let _ = PostMessageW(Some(o), WM_PREVIEW_CLICK, WPARAM(win as usize), LPARAM(0));
                        }
                    }
                    None => {}
                }
            }
            WM_TIMER if w.0 == T_PEEK => {
                let _ = KillTimer(Some(h), T_PEEK);
                let win = STATE.with_borrow(|s| s.as_ref().and_then(|s| s.hot.map(|(i, _)| s.wins[i])));
                if win.is_some() {
                    peek(win, &above(h));
                    let _ = SetTimer(Some(h), T_PEEK_WATCH, 100, None);
                }
                return LRESULT(0);
            }
            WM_TIMER if w.0 == T_PEEK_WATCH => {
                let mut p = POINT::default();
                let mut r = RECT::default();
                let _ = GetCursorPos(&mut p);
                let _ = GetWindowRect(h, &mut r);
                let peeking = PEEK.with_borrow(|k| k.as_ref().is_some_and(|k| k.shown.is_some()));
                if !peeking {
                    let _ = KillTimer(Some(h), T_PEEK_WATCH);
                } else if !PtInRect(&r, p).as_bool() {
                    let _ = KillTimer(Some(h), T_PEEK_WATCH);
                    SendMessageW(h, 0x02A3, None, None);
                }
                return LRESULT(0);
            }
            WM_TIMER if w.0 == T_SPRING => {
                let _ = KillTimer(Some(h), T_SPRING);
                let win = STATE.with_borrow_mut(|s| s.as_mut().and_then(|s| s.spring.take()));
                if let (Some(win), Some(o)) = (win, owner()) {
                    let _ = PostMessageW(Some(o), WM_PREVIEW_CLICK, WPARAM(win as usize), LPARAM(0));
                }
                return LRESULT(0);
            }
            WM_TIMER if w.0 == T_CLOSING => {
                if !prune(h) {
                    let o = owner();
                    hide(h);
                    if let Some(o) = o {
                        let _ = PostMessageW(Some(o), WM_PREVIEW_LEFT, WPARAM(0), LPARAM(0));
                    }
                }
            }
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            _ => return DefWindowProcW(h, m, w, l),
        }
    }
    LRESULT(0)
}
