//! One glass panel in one window: owns the surface, picks a background source and downgrades
//! Dda -> Clear, Wallpaper -> Flat whenever a source is unavailable.
use crate::capture::Capture;
use crate::surface::Surface;
use crate::{Frame, Glass, Gpu, Placement, Tex, missing, wallpaper};
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};
use theme::{Backend, GlassParams, Palette, metrics};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::ID2D1DeviceContext;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::Result;

/// Border around the window that is blurred too, so panel edges have real neighbours. Parts outside
/// the monitor clamp.
const BLEED: i32 = 16;
/// Where parked windows wait, far from any screen.
pub const PARKED: i32 = -32000;

pub struct Panel {
    // Declaration order is drop order: the capture thread must end before the GPU objects go.
    capture: Option<Capture>,
    wall: Option<Tex>,
    surface: Surface,
    glass: Glass,
    pub gpu: Gpu,
    hwnd: HWND,
    msg: u32,
    params: GlassParams,
    palette: Palette,
    active: Backend,
    monitor: RECT,
    pub renders: u64,
    /// Background updates rejected because nothing visible changed.
    pub unchanged: u64,
    blurred: bool,
    /// Keeps the last background while a screenshot is being taken.
    frozen: bool,
    /// See `set_animating`.
    animating: bool,
    /// The owner asked for no capture; survives a restart of the backend and a screenshot.
    paused: std::cell::Cell<bool>,
    /// Panel rectangle inside the window; default is the window minus the shadow margin.
    rect: Option<([f32; 4], f32)>,
    radius: f32,
    shadow: f32,
    /// Fill the window with the sharp background behind the glass (preview surfaces).
    backdrop: bool,
    solid: Option<[f32; 3]>,
    frame: Option<Frame>,
    /// Part of the window (x, y, w, h) the background is captured for; default is all of it.
    band: Option<[i32; 4]>,
    /// Mean luminance of the background, with hysteresis on the light/dark decision.
    luminance: Option<f32>,
    dark: Option<bool>,
    /// The luminance readback waits for the GPU, so it does not run on every background frame.
    measured: Option<Instant>,
    measure_every: Duration,
    /// No glass and no fill: only what the owner draws, on a transparent window (over another panel's glass).
    bare: bool,
}

impl Panel {
    /// `w`/`h` include `SHADOW_MARGIN` on each side. `msg` is posted when the background changes.
    pub fn new(hwnd: HWND, w: u32, h: u32, params: GlassParams, palette: Palette, msg: u32) -> Result<Self> {
        platform_windows::log::mark("panel: start");
        let gpu = Gpu::shared()?;
        platform_windows::log::mark("panel: device");
        let glass = Glass::new(&gpu)?;
        platform_windows::log::mark("panel: shaders");
        let surface = Surface::new(&gpu, hwnd, w, h)?;
        platform_windows::log::mark("panel: surface");
        let mut p = Self {
            capture: None,
            wall: None,
            surface,
            glass,
            gpu,
            hwnd,
            msg,
            params,
            palette,
            active: params.backend,
            monitor: RECT::default(),
            renders: 0,
            unchanged: 0,
            blurred: false,
            bare: false,
            frozen: false,
            animating: false,
            paused: false.into(),
            rect: None,
            radius: metrics::RADIUS_PANEL,
            shadow: metrics::SHADOW_SIGMA,
            luminance: None,
            dark: None,
            measured: None,
            measure_every: Duration::from_millis(250),
            backdrop: false,
            solid: None,
            frame: None,
            band: None,
        };
        p.start_backend();
        platform_windows::log::mark("panel: background");
        Ok(p)
    }

    pub fn size(&self) -> (u32, u32) {
        self.surface.size
    }
    pub fn d2d(&self) -> &ID2D1DeviceContext {
        &self.surface.d2d
    }
    /// New window size; call `moved` once the window itself has been resized.
    pub fn resize(&mut self, w: u32, h: u32) -> Result<()> {
        self.blurred = false;
        self.surface.resize(&self.gpu, w, h)
    }
    /// Rebuilds everything after the GPU device was lost. D2D bitmaps made earlier become invalid.
    pub fn recreate(&mut self, w: u32, h: u32) -> Result<()> {
        let (rect, radius, shadow, backdrop, solid) = (self.rect, self.radius, self.shadow, self.backdrop, self.solid);
        let (band, frame, paused) = (self.band, self.frame, self.paused.get());
        platform_windows::log::write("drawing failed, graphics rebuilt");
        Gpu::forget_shared();
        *self = Self::new(self.hwnd, w, h, self.params, self.palette, self.msg)?;
        (self.rect, self.radius, self.shadow, self.backdrop, self.solid) = (rect, radius, shadow, backdrop, solid);
        (self.band, self.frame) = (band, frame);
        self.set_paused(paused);
        self.moved()
    }
    /// Places the glass on a part of the window (a sidebar) instead of all of it.
    pub fn set_rect(&mut self, r: [f32; 4], radius: f32) {
        self.rect = Some((r, radius));
    }
    /// Limits background capture to a part of the window; takes effect with `moved`.
    pub fn set_band(&mut self, b: Option<[i32; 4]>) {
        self.band = b;
    }
    /// Applies a theme or preset change.
    pub fn restyle(&mut self, params: GlassParams, palette: Palette) {
        let restart = params.backend != self.params.backend || params.background_fps != self.params.background_fps;
        (self.params, self.palette) = (params, palette);
        self.blurred = false;
        if restart {
            self.reset_background();
        }
    }
    pub fn backend(&self) -> Backend {
        self.active
    }
    pub fn wait_frame(&self) {
        self.surface.wait_frame();
    }
    pub fn occluded(&self) -> u64 {
        self.surface.occluded
    }
    pub fn capture(&self) -> Option<&Capture> {
        self.capture.as_ref()
    }

    fn start_backend(&mut self) {
        // SAFETY: own top-level window; sized struct.
        unsafe {
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTOPRIMARY), &mut mi);
            self.monitor = mi.rcMonitor;
        }
        while let Err(e) = self.try_backend(self.active) {
            let Some(b) = self.active.downgrade() else { return };
            platform_windows::log::write(&format!("background {:?} unavailable ({e}), using {b:?}", self.active));
            self.active = b;
        }
    }

    fn try_backend(&mut self, b: Backend) -> Result<()> {
        self.capture = None;
        self.wall = None;
        self.blurred = false;
        self.luminance = None;
        self.dark = None;
        // SAFETY: affinity applies to our own window only.
        unsafe {
            if b == Backend::Dda {
                // Only the primary monitor (desktop origin) is duplicated by this backend.
                if self.monitor.left != 0 || self.monitor.top != 0 {
                    return Err(missing());
                }
                SetWindowDisplayAffinity(self.hwnd, WDA_EXCLUDEFROMCAPTURE)?;
                let r = self.region()?;
                self.capture = Some(Capture::start(&self.gpu, self.hwnd, self.msg, r, self.params.background_fps)?);
                self.set_paused(self.paused.get());
                return Ok(());
            }
            // Not capturing, so the window may appear in the user's screenshots again.
            let _ = SetWindowDisplayAffinity(self.hwnd, WDA_NONE);
        }
        if b == Backend::Wallpaper {
            let (w, h) = (self.monitor.right - self.monitor.left, self.monitor.bottom - self.monitor.top);
            self.wall = Some(wallpaper::load(&self.gpu, w as u32, h as u32)?);
        }
        Ok(())
    }

    /// Handles the message passed to `new`. Returns whether a render is needed.
    pub fn on_background(&mut self, wparam: usize) -> Result<bool> {
        if wparam == 1 {
            self.capture = None;
            self.active = self.active.downgrade().unwrap_or(Backend::Flat);
            self.start_backend();
            return Ok(true);
        }
        if self.frozen {
            return Ok(false);
        }
        let changed = self.refresh()?;
        self.unchanged += u64::from(!changed);
        Ok(changed)
    }

    /// Re-blurs from the current source; returns whether the visible background changed.
    fn refresh(&mut self) -> Result<bool> {
        let live = match &self.capture {
            Some(c) => c.shared.tex.lock().map_err(|_| missing())?.clone(),
            None => None,
        };
        let Some(t) = live.as_deref().or(self.wall.as_ref()) else {
            self.blurred = false;
            return Ok(true);
        };
        let r = self.region()?;
        let p = &self.params;
        self.glass.prepare((r.right - r.left) as u32, (r.bottom - r.top) as u32, p.blur_passes)?;
        self.glass.downsample(t, r.left as f32, r.top as f32, p)?;
        // Both the comparison and the measurement wait for the GPU, up to several milliseconds.
        let changed = self.animating || self.glass.accept_if_changed()?;
        // chain[0] was overwritten by the downsample either way.
        self.glass.upsample(p)?;
        let due = self.measured.is_none_or(|t| t.elapsed() >= self.measure_every);
        if (changed && due && !self.animating) || self.luminance.is_none() {
            self.measured = Some(Instant::now());
            let l = self.glass.luminance()?;
            self.luminance = Some(l);
            // Mid grey is about 0.18 linear; the gap prevents flicker around it.
            self.dark = Some(match self.dark {
                Some(true) => l < 0.30,
                Some(false) => l < 0.18,
                None => l < 0.24,
            });
        }
        self.blurred = true;
        Ok(changed)
    }

    /// Display mode, monitor layout or wallpaper changed: retry the preferred backend.
    pub fn reset_background(&mut self) {
        self.active = self.params.backend;
        self.start_backend();
    }

    /// Call right after showing a window that had been hidden. Measured on build 19044: hiding drops the
    /// capture exclusion, and the window comes back as a black area in every capture, including ours, until
    /// the exclusion is set afresh.
    pub fn shown(&self) {
        if self.capture.is_some() {
            // SAFETY: own window.
            unsafe {
                let _ = SetWindowDisplayAffinity(self.hwnd, WDA_NONE);
                let _ = SetWindowDisplayAffinity(self.hwnd, WDA_EXCLUDEFROMCAPTURE);
            }
        }
    }

    /// Lets captures see this window for a moment (a screenshot is being taken). Our own capture rests
    /// meanwhile, so the glass keeps its last background instead of seeing itself.
    pub fn expose(&mut self, on: bool) {
        if self.capture.is_none() {
            return;
        }
        if on == self.frozen {
            return;
        }
        self.frozen = on;
        if on {
            if let Some(c) = &self.capture {
                c.set_paused(true);
            }
            // SAFETY: own window.
            unsafe {
                let _ = SetWindowDisplayAffinity(self.hwnd, WDA_NONE);
            }
        } else {
            self.shown();
            self.surface.wait_frame();
            self.surface.wait_frame();
            self.set_paused(self.paused.get());
        }
    }

    pub fn set_paused(&self, on: bool) {
        self.paused.set(on);
        if let Some(c) = &self.capture {
            c.set_paused(on || self.frozen);
        }
    }
    /// Resumes with a background from now, waiting for it up to `limit`. Call before showing the window.
    pub fn resume(&mut self, limit: Duration) {
        self.set_paused(false);
        if let Some(c) = &self.capture
            && !c.wait_frame(limit)
            && self.glass.ready()
        {
            // Late: start from the last picture, the new one follows as an ordinary update.
            return;
        }
        self.blurred = false;
    }
    /// Puts the window out of sight without hiding it. Hiding would drop the capture exclusion, and setting
    /// it again on every opening makes the window blink.
    pub fn park(&self) {
        let _ = self.surface.set_opacity(0.0);
        // SAFETY: own window.
        unsafe {
            let f = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
            let _ = SetWindowPos(self.hwnd, None, PARKED, PARKED, 0, 0, f);
        }
    }
    /// Once after creation: shows the window parked, with the capture exclusion in force.
    pub fn prepare(&self) {
        self.park();
        // SAFETY: own window.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        self.shown();
    }
    /// Fades in a window that was parked, after it has been placed and drawn.
    pub fn reveal(&self) {
        let _ = self.surface.fade_in(0.15);
    }

    /// While the surface itself animates, its own frames matter more than a fresh background: at full rate
    /// the two compete and frames drop.
    pub fn set_animating(&mut self, on: bool) {
        self.animating = on;
        if let Some(c) = &self.capture {
            let fps = self.params.background_fps;
            c.shared.fps.store(if on { fps.min(20) } else { fps }, Relaxed);
        }
    }

    /// Window bounds plus bleed, in monitor coordinates.
    fn region(&self) -> Result<RECT> {
        let mut r = RECT::default();
        // SAFETY: own window.
        unsafe { GetWindowRect(self.hwnd, &mut r)? };
        let m = self.monitor;
        if let Some([x, y, w, h]) = self.band {
            r = RECT { left: r.left + x, top: r.top + y, right: r.left + x + w, bottom: r.top + y + h };
        }
        Ok(RECT {
            left: r.left - m.left - BLEED,
            top: r.top - m.top - BLEED,
            right: r.right - m.left + BLEED,
            bottom: r.bottom - m.top + BLEED,
        })
    }

    /// Whether the background is dark enough for light text. `None` without a background source.
    pub fn backdrop_dark(&self) -> Option<bool> {
        self.dark
    }
    /// How often the background luminance is measured at most.
    pub fn set_measure_interval(&mut self, d: Duration) {
        self.measure_every = d;
    }
    /// Last mean background luminance, linear.
    pub fn luminance(&self) -> Option<f32> {
        self.luminance
    }
    pub fn set_backdrop(&mut self, on: bool) {
        self.backdrop = on;
    }
    /// Opaque color around the glass, for glass that is only part of a window.
    pub fn set_solid(&mut self, c: Option<[f32; 3]>) {
        self.solid = c;
    }
    /// Rounded outline of the whole window.
    pub fn set_frame(&mut self, f: Option<Frame>) {
        self.frame = f;
    }
    pub fn set_palette(&mut self, p: Palette) {
        self.palette = p;
    }
    pub fn set_shape(&mut self, radius: f32, shadow: f32) {
        (self.radius, self.shadow) = (radius, shadow);
    }

    pub fn moved(&mut self) -> Result<()> {
        let r = self.region()?;
        if let Some(c) = &self.capture {
            *c.shared.region.lock().map_err(|_| missing())? = r;
        }
        self.blurred = false;
        Ok(())
    }

    /// Draw only the owner's content, on transparency: for contents that sit on another panel's glass.
    pub fn set_bare(&mut self, on: bool) {
        self.bare = on;
    }

    pub fn render(&mut self, overlay: impl FnOnce(&ID2D1DeviceContext) -> Result<()>) -> Result<()> {
        if self.bare {
            // SAFETY: Begin/End pair on the surface's own context.
            unsafe {
                self.surface.d2d.BeginDraw();
                self.surface.d2d.Clear(Some(&windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F::default()));
                // ClearType needs an opaque background; on transparency it comes out faint.
                self.surface
                    .d2d
                    .SetTextAntialiasMode(windows::Win32::Graphics::Direct2D::D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                let r = overlay(&self.surface.d2d);
                self.surface
                    .d2d
                    .SetTextAntialiasMode(windows::Win32::Graphics::Direct2D::D2D1_TEXT_ANTIALIAS_MODE_DEFAULT);
                self.surface.d2d.EndDraw(None, None)?;
                r?;
            }
            self.renders += 1;
            return self.surface.present();
        }
        let (w, h) = self.surface.size;
        let m = metrics::SHADOW_MARGIN as f32;
        let rect = self.rect.map_or([m, m, w as f32 - 2.0 * m, h as f32 - 2.0 * m], |r| r.0);
        let r = self.region()?;
        let (rw, rh) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
        let radius = self.rect.map_or(self.radius, |r| r.1);
        let [bx, by] = self.band.map_or([0, 0], |b| [b[0], b[1]]);
        let origin = ((BLEED - bx) as f32, (BLEED - by) as f32);
        let pl = Placement {
            rect,
            radius,
            shadow_sigma: self.shadow,
            solid: self.solid,
            origin,
            region: (rw, rh),
            frame: self.frame,
        };
        // UI-only frames reuse the cached blur.
        if self.frozen && self.glass.ready() {
            self.blurred = true;
        } else if !self.blurred {
            self.refresh()?;
        }
        let (p, pal) = (&self.params, &self.palette);
        if self.blurred {
            self.glass.composite(&self.surface.rtv, (w, h), p, pal, &pl, self.backdrop)?;
        } else {
            // Opaque only as the last resort; otherwise the first frames would flash.
            let (pal, strength) = match self.active {
                Backend::Flat => (*pal, pal.flat_strength),
                _ => (Palette { tint: pal.clear, ..*pal }, p.clear),
            };
            self.glass.flat(&self.surface.rtv, (w, h), p, &pal, &pl, strength)?;
        }
        // SAFETY: Begin/End pair on the surface's own context.
        unsafe {
            self.surface.d2d.BeginDraw();
            let r = overlay(&self.surface.d2d);
            self.surface.d2d.EndDraw(None, None)?;
            r?;
        }
        self.renders += 1;
        self.surface.present()
    }
}
