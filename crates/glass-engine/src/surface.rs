//! Premultiplied flip-model swap chain bound to a window through DirectComposition.
use crate::{Gpu, missing};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{HRESULT, Interface, Result};

pub struct Surface {
    pub sc: IDXGISwapChain1,
    pub rtv: Option<ID3D11RenderTargetView>,
    pub d2d: ID2D1DeviceContext,
    pub size: (u32, u32),
    /// Presents answered with DXGI_STATUS_OCCLUDED.
    pub occluded: u64,
    comp: (IDCompositionDevice, IDCompositionTarget, IDCompositionVisual),
    effect: IDCompositionEffectGroup,
}

impl Surface {
    pub fn new(g: &Gpu, hwnd: HWND, w: u32, h: u32) -> Result<Self> {
        // SAFETY: single-threaded D2D use; window outlives the surface (owner drops it first).
        unsafe {
            let dxgi: IDXGIDevice = g.dev.cast()?;
            let f: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let sd = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let sc = f.CreateSwapChainForComposition(&g.dev, &sd, None)?;
            let dc: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let target = dc.CreateTargetForHwnd(hwnd, true)?;
            let v = dc.CreateVisual()?;
            v.SetContent(&sc)?;
            let effect = dc.CreateEffectGroup()?;
            v.SetEffect(&effect)?;
            target.SetRoot(&v)?;
            dc.Commit()?;
            let df: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d = df.CreateDevice(&dxgi)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            // ClearType needs an opaque target; grayscale is correct over glass.
            d2d.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let mut me = Self { sc, rtv: None, d2d, size: (w, h), occluded: 0, comp: (dc, target, v), effect };
            me.bind(g)?;
            Ok(me)
        }
    }

    /// Binds D3D and D2D to the current back buffer.
    fn bind(&mut self, g: &Gpu) -> Result<()> {
        // SAFETY: single-threaded use.
        unsafe {
            let buf: ID3D11Texture2D = self.sc.GetBuffer(0)?;
            let mut rtv = None;
            g.dev.CreateRenderTargetView(&buf, None, Some(&mut rtv))?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let bmp = self.d2d.CreateBitmapFromDxgiSurface(&buf.cast::<IDXGISurface>()?, Some(&props))?;
            self.d2d.SetTarget(&bmp);
            self.rtv = Some(rtv.ok_or_else(missing)?);
        }
        Ok(())
    }

    pub fn resize(&mut self, g: &Gpu, w: u32, h: u32) -> Result<()> {
        // SAFETY: every back-buffer reference is released before ResizeBuffers.
        unsafe {
            self.d2d.SetTarget(None);
            self.rtv = None;
            g.ctx.OMSetRenderTargets(Some(&[None]), None);
            g.ctx.ClearState();
            g.ctx.Flush();
            self.sc.ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
        }
        self.size = (w, h);
        self.bind(g)
    }

    /// Blocks until the next DWM composition. Measured on build 19044 + GTX 1080 Ti: neither
    /// `Present(1)` nor the frame-latency waitable paces a composition swap chain (both return at
    /// once), while `DwmFlush` blocks one refresh. Animation loops must call this.
    pub fn wait_frame(&self) {
        // SAFETY: no arguments.
        if unsafe { DwmFlush() }.is_err() {
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
    }

    /// Opacity of the whole surface, composed by DWM.
    pub fn set_opacity(&self, a: f32) -> Result<()> {
        // SAFETY: live composition objects.
        unsafe {
            // After an animation the old constant still counts as current, so setting the same constant again
            // does nothing and the animation's end value stays. A different value first replaces it.
            self.effect.SetOpacity2(if a > 0.5 { 0.0 } else { 1.0 })?;
            self.effect.SetOpacity2(a)?;
            self.comp.0.Commit()
        }
    }
    /// Fades from 0 to 1 without any work on our side.
    pub fn fade_in(&self, seconds: f64) -> Result<()> {
        // SAFETY: live composition objects.
        unsafe {
            let a = self.comp.0.CreateAnimation()?;
            // Decelerating: 1 - (1 - t/T)^2.
            let k = (1.0 / seconds) as f32;
            a.AddCubic(0.0, 0.0, 2.0 * k, -k * k, 0.0)?;
            a.End(seconds, 1.0)?;
            self.effect.SetOpacity(&a)?;
            self.comp.0.Commit()
        }
    }

    pub fn present(&mut self) -> Result<()> {
        // SAFETY: live swap chain.
        let r = unsafe { self.sc.Present(1, DXGI_PRESENT(0)) };
        if r == HRESULT(0x087A_0001) {
            // DXGI_STATUS_OCCLUDED
            self.occluded += 1;
        }
        r.ok()
    }
}
