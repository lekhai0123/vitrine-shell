//! Desktop Duplication on a dedicated, event-driven thread. Frames stay on the GPU; nothing is
//! stored or transmitted. Only dirty/move rectangles are copied into one monitor-sized texture.
use crate::{Gpu, Tex};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{Interface, Result};

#[derive(Default)]
pub struct Stats {
    pub wakes: AtomicU64,
    /// Frames whose changed area touched the glass region.
    pub relevant: AtomicU64,
    pub copied_px: AtomicU64,
    pub access_lost: AtomicU64,
}

pub struct Shared {
    /// Monitor copy; `None` until the first frame.
    pub tex: Mutex<Option<Arc<Tex>>>,
    /// Glass region in monitor coordinates.
    pub region: Mutex<RECT>,
    pub fps: AtomicU32,
    pub paused: AtomicBool,
    stop: AtomicBool,
    pub stats: Stats,
}

pub struct Capture {
    pub shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct Notify(isize, u32);
impl Notify {
    /// wparam 0: new background; 1: capture unavailable, downgrade.
    fn post(&self, w: usize) {
        // SAFETY: posting to a possibly dead HWND only fails.
        unsafe {
            let _ = PostMessageW(Some(HWND(self.0 as _)), self.1, WPARAM(w), LPARAM(0));
        }
    }
}

pub fn intersects(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

fn duplicate(g: &Gpu) -> Result<(IDXGIOutputDuplication, DXGI_OUTDUPL_DESC)> {
    // SAFETY: output of the device's own adapter; primary output.
    unsafe {
        let a = g.dev.cast::<IDXGIDevice>()?.GetAdapter()?;
        let d = a.EnumOutputs(0)?.cast::<IDXGIOutput1>()?.DuplicateOutput(&g.dev)?;
        let desc = d.GetDesc();
        // Rotated outputs deliver unrotated surfaces; not supported by this backend.
        if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY && desc.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED {
            return Err(DXGI_ERROR_UNSUPPORTED.into());
        }
        Ok((d, desc))
    }
}

impl Capture {
    /// Fails immediately when duplication is unavailable, so the caller can downgrade.
    pub fn start(g: &Gpu, hwnd: HWND, msg: u32, region: RECT, fps: u32) -> Result<Self> {
        // Own device: blocking in AcquireNextFrame must never hold up the UI thread's device.
        let ui = g.dev.clone();
        let g = Gpu::new()?;
        let first = duplicate(&g)?;
        let shared = Arc::new(Shared {
            tex: Mutex::new(None),
            region: Mutex::new(region),
            fps: AtomicU32::new(fps.max(1)),
            paused: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            stats: Stats::default(),
        });
        let s = shared.clone();
        let n = Notify(hwnd.0 as isize, msg);
        let thread = std::thread::Builder::new()
            .name("glass-capture".into())
            .stack_size(256 << 10)
            .spawn(move || run(g, ui, s, n, first))
            .map_err(|_| crate::missing())?;
        Ok(Self { shared, thread: Some(thread) })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.shared.stop.store(true, Release);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

fn run(g: Gpu, ui: ID3D11Device, s: Arc<Shared>, n: Notify, first: (IDXGIOutputDuplication, DXGI_OUTDUPL_DESC)) {
    let mut cur = Some(first);
    let mut rects: Vec<RECT> = vec![];
    let mut own: Option<Tex> = None;
    let mut failures = 0u32;
    while !s.stop.load(Acquire) {
        if s.paused.load(Acquire) {
            // Release duplication while hidden: zero cost.
            cur = None;
            own = None;
            std::thread::park_timeout(Duration::from_millis(500));
            continue;
        }
        let Some((dup, desc)) = &cur else {
            match duplicate(&g) {
                Ok(d) => {
                    cur = Some(d);
                    failures = 0;
                }
                Err(_) => {
                    // Secure desktop, mode change, or removed device: retry with backoff, then downgrade.
                    failures += 1;
                    if failures == 20 {
                        n.post(1);
                        return;
                    }
                    std::thread::park_timeout(Duration::from_millis(250));
                }
            }
            continue;
        };
        let t = Instant::now();
        match frame(&g, &ui, &s, dup, desc, &mut own, &mut rects) {
            Ok(hit) => {
                if hit {
                    n.post(0);
                }
                // Rate cap on every wake, relevant or not: updates accumulate inside DXGI meanwhile.
                let budget = Duration::from_secs_f64(1.0 / s.fps.load(Relaxed).max(1) as f64);
                std::thread::park_timeout(budget.saturating_sub(t.elapsed()));
            }
            Err(_) => {
                s.stats.access_lost.fetch_add(1, Relaxed);
                cur = None;
                // Dirty rectangles restart from a full frame.
                own = None;
            }
        }
    }
}

/// Returns whether the region changed. Blocks until a desktop update or 500 ms.
fn frame(
    g: &Gpu,
    ui: &ID3D11Device,
    s: &Shared,
    dup: &IDXGIOutputDuplication,
    desc: &DXGI_OUTDUPL_DESC,
    own: &mut Option<Tex>,
    rects: &mut Vec<RECT>,
) -> Result<bool> {
    let (mut info, mut res) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
    // SAFETY: the frame is released on every path after a successful acquire.
    unsafe {
        match dup.AcquireNextFrame(500, &mut info, &mut res) {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
            Err(e) => return Err(e),
        }
        s.stats.wakes.fetch_add(1, Relaxed);
        let r = if info.LastPresentTime == 0 {
            Ok(false)
        } else {
            match res {
                Some(res) => copy(g, ui, s, dup, desc, &info, res.cast()?, own, rects),
                None => Ok(false),
            }
        };
        dup.ReleaseFrame()?;
        r
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn copy(
    g: &Gpu,
    ui: &ID3D11Device,
    s: &Shared,
    dup: &IDXGIOutputDuplication,
    desc: &DXGI_OUTDUPL_DESC,
    info: &DXGI_OUTDUPL_FRAME_INFO,
    src: ID3D11Texture2D,
    own: &mut Option<Tex>,
    rects: &mut Vec<RECT>,
) -> Result<bool> {
    let (w, h) = (desc.ModeDesc.Width, desc.ModeDesc.Height);
    let region = *s.region.lock().map_err(|_| crate::missing())?;
    if own.as_ref().is_none_or(|t| (t.w, t.h) != (w, h)) {
        let t = Tex::desktop_shared(&g.dev, w, h)?;
        // SAFETY: same size, same typeless family.
        unsafe {
            g.ctx.CopyResource(&t.tex, &src);
            g.ctx.Flush();
        }
        *s.tex.lock().map_err(|_| crate::missing())? = Some(Arc::new(t.open_shared(ui)?));
        *own = Some(t);
        return Ok(true);
    }
    let Some(dst) = own else { return Ok(false) };
    rects.clear();
    // SAFETY: metadata buffers are sized from TotalMetadataBufferSize.
    unsafe {
        let total = info.TotalMetadataBufferSize as usize;
        if total > 0 {
            let mut mv = vec![DXGI_OUTDUPL_MOVE_RECT::default(); total / size_of::<DXGI_OUTDUPL_MOVE_RECT>() + 1];
            let mut used = 0;
            dup.GetFrameMoveRects((mv.len() * size_of::<DXGI_OUTDUPL_MOVE_RECT>()) as u32, mv.as_mut_ptr(), &mut used)?;
            rects.extend(mv[..used as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>()].iter().map(|m| m.DestinationRect));
            let start = rects.len();
            rects.resize(start + total / size_of::<RECT>() + 1, RECT::default());
            let cap = ((rects.len() - start) * size_of::<RECT>()) as u32;
            dup.GetFrameDirtyRects(cap, rects[start..].as_mut_ptr(), &mut used)?;
            rects.truncate(start + used as usize / size_of::<RECT>());
        }
        let mut hit = false;
        for r in rects.iter() {
            // The full current image is available, so moves are copied like dirty areas.
            let b = D3D11_BOX {
                left: r.left.max(0) as u32,
                top: r.top.max(0) as u32,
                front: 0,
                right: (r.right.max(0) as u32).min(w),
                bottom: (r.bottom.max(0) as u32).min(h),
                back: 1,
            };
            if b.left >= b.right || b.top >= b.bottom {
                continue;
            }
            g.ctx.CopySubresourceRegion(&dst.tex, 0, b.left, b.top, 0, &src, 0, Some(&b));
            s.stats.copied_px.fetch_add((b.right - b.left) as u64 * (b.bottom - b.top) as u64, Relaxed);
            hit |= intersects(r, &region);
        }
        // Makes the copy visible to the UI device.
        g.ctx.Flush();
        if hit {
            s.stats.relevant.fetch_add(1, Relaxed);
        }
        Ok(hit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rect_intersection() {
        let r = |l, t, r, b| RECT { left: l, top: t, right: r, bottom: b };
        assert!(intersects(&r(0, 0, 10, 10), &r(9, 9, 20, 20)));
        assert!(!intersects(&r(0, 0, 10, 10), &r(10, 0, 20, 10)));
    }
}
