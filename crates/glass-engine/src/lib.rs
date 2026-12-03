//! Shared glass renderer: source texture -> dual-Kawase blur -> refraction/lighting -> target.
//! GPU only; no resource is created per frame once sizes are stable.
pub mod capture;
pub mod panel;
pub mod surface;
pub mod wallpaper;

use theme::{GlassParams, Palette, srgb_to_linear};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGIResource;
use windows::core::{Error, Interface, Result};

pub(crate) fn missing() -> Error {
    Error::from(windows::Win32::Foundation::E_POINTER)
}

#[derive(Clone)]
pub struct Gpu {
    pub dev: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
}

/// A device made ahead of time on another thread. Measured on build 19044 + GTX 1080 Ti: creating the first
/// device of a process takes about 190 ms (the driver loads), more than all other start-up work together.
struct Ready(Gpu);
// SAFETY: the device is free-threaded; the immediate context is handed over whole and only ever used by the
// one thread that takes it.
unsafe impl Send for Ready {}

static PREWARM: std::sync::Mutex<Option<std::thread::JoinHandle<Option<Ready>>>> = std::sync::Mutex::new(None);

// Never released by the thread-local destructor: that runs while the process exits, when releasing a device
// made the driver fail (exit code 0x87A on build 19044 + GTX 1080 Ti). The system frees it with the process.
type Kept = std::mem::ManuallyDrop<Gpu>;
thread_local!(static SHARED: std::cell::RefCell<Option<Kept>> = const { std::cell::RefCell::new(None) });

impl Gpu {
    /// Starts making the device now, while the caller does its other start-up work. The first `shared` call
    /// takes it.
    pub fn prewarm() {
        let Ok(mut p) = PREWARM.lock() else { return };
        if p.is_none() {
            *p = std::thread::Builder::new().name("gpu".into()).spawn(|| Gpu::new().ok().map(Ready)).ok();
        }
    }

    /// The device of this thread, shared by all its panels; made (or taken from `prewarm`) on first use.
    pub fn shared() -> Result<Self> {
        if let Some(g) = SHARED.with_borrow(|s| s.as_deref().cloned()) {
            return Ok(g);
        }
        let pre = PREWARM.lock().ok().and_then(|mut p| p.take()).and_then(|j| j.join().ok().flatten());
        let g = match pre {
            Some(Ready(g)) => g,
            None => Gpu::new()?,
        };
        SHARED.set(Some(std::mem::ManuallyDrop::new(g.clone())));
        Ok(g)
    }

    /// After the device was lost: the next `shared` call makes a new one.
    pub fn forget_shared() {
        if let Some(mut g) = SHARED.take() {
            // SAFETY: taken out of the slot, dropped once, while the process still runs normally.
            unsafe { std::mem::ManuallyDrop::drop(&mut g) };
        }
    }

    /// Hardware only. WARP is never selected silently; callers fall back to `Backend::Flat`.
    pub fn new() -> Result<Self> {
        let (mut d, mut c) = (None, None);
        // SAFETY: valid out pointers. Each thread owns its own device and immediate context.
        unsafe {
            platform_windows::log::mark("gpu: creating device");
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_0]),
                D3D11_SDK_VERSION,
                Some(&mut d),
                None,
                Some(&mut c),
            )?;
            let (dev, ctx) = (d.ok_or_else(missing)?, c.ok_or_else(missing)?);
            Ok(Self { dev, ctx })
        }
    }
}

/// Render target that can be sampled.
#[derive(Clone)]
pub struct Tex {
    pub tex: ID3D11Texture2D,
    pub rtv: Option<ID3D11RenderTargetView>,
    pub srv: Option<ID3D11ShaderResourceView>,
    pub w: u32,
    pub h: u32,
}

impl Tex {
    pub fn target(dev: &ID3D11Device, w: u32, h: u32, fmt: DXGI_FORMAT) -> Result<Self> {
        Self::make(dev, w, h, fmt, fmt, fmt != DXGI_FORMAT_B8G8R8A8_TYPELESS)
    }
    /// BGRA copy destination read through an sRGB view, so sampling yields linear light.
    pub fn desktop_copy(dev: &ID3D11Device, w: u32, h: u32) -> Result<Self> {
        Self::make(dev, w, h, DXGI_FORMAT_B8G8R8A8_TYPELESS, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, false)
    }
    /// Same, shareable between devices of one adapter (typed: typeless formats cannot be shared).
    pub fn desktop_shared(dev: &ID3D11Device, w: u32, h: u32) -> Result<Self> {
        let d = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
            ..Default::default()
        };
        let mut t = None;
        // SAFETY: descriptor outlives the call.
        unsafe { dev.CreateTexture2D(&d, None, Some(&mut t))? };
        Ok(Self { tex: t.ok_or_else(missing)?, rtv: None, srv: None, w, h })
    }
    /// Opens a `desktop_shared` texture on another device for sampling.
    pub fn open_shared(&self, dev: &ID3D11Device) -> Result<Self> {
        let (mut t, mut s) = (None::<ID3D11Texture2D>, None);
        // SAFETY: legacy shared handles are not owned and need no CloseHandle.
        unsafe {
            let h = self.tex.cast::<IDXGIResource>()?.GetSharedHandle()?;
            dev.OpenSharedResource(h, &mut t)?;
            let tex = t.ok_or_else(missing)?;
            dev.CreateShaderResourceView(&tex, None, Some(&mut s))?;
            Ok(Self { tex, rtv: None, srv: s, w: self.w, h: self.h })
        }
    }
    fn make(dev: &ID3D11Device, w: u32, h: u32, fmt: DXGI_FORMAT, view: DXGI_FORMAT, rt: bool) -> Result<Self> {
        let bind = D3D11_BIND_SHADER_RESOURCE.0 | if rt { D3D11_BIND_RENDER_TARGET.0 } else { 0 };
        let d = D3D11_TEXTURE2D_DESC {
            Width: w.max(1),
            Height: h.max(1),
            MipLevels: 1,
            ArraySize: 1,
            Format: fmt,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BindFlags: bind as u32,
            ..Default::default()
        };
        let vd = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: view,
            ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 },
            },
        };
        let (mut t, mut r, mut s) = (None, None, None);
        // SAFETY: descriptors outlive the calls.
        unsafe {
            dev.CreateTexture2D(&d, None, Some(&mut t))?;
            let tex = t.ok_or_else(missing)?;
            dev.CreateShaderResourceView(&tex, Some(&vd), Some(&mut s))?;
            if rt {
                dev.CreateRenderTargetView(&tex, None, Some(&mut r))?;
            }
            Ok(Self { tex, rtv: r, srv: s, w: d.Width, h: d.Height })
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Constants {
    rect: [f32; 4],
    map: [f32; 4],
    tint: [f32; 4],
    lens: [f32; 4],
    look: [f32; 4],
    misc: [f32; 4],
    texel: [f32; 4],
    solid: [f32; 4],
    frame: [f32; 4],
    edge: [f32; 4],
}

pub struct Glass {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    down: ID3D11PixelShader,
    up: ID3D11PixelShader,
    glass: ID3D11PixelShader,
    glass_chroma: ID3D11PixelShader,
    flat: ID3D11PixelShader,
    diff: ID3D11PixelShader,
    avg: ID3D11PixelShader,
    /// 1x1 luminance target and its CPU-readable copy.
    lum: (Tex, ID3D11Texture2D),
    predicate: ID3D11Query,
    smp: ID3D11SamplerState,
    cb: ID3D11Buffer,
    /// chain[0] is half the region size, chain[i] = chain[0] / 2^i.
    chain: Vec<Tex>,
    /// Last accepted chain[0] before blurring, the diff scratch target, and whether `prev` is filled.
    prev: Option<(Tex, Tex)>,
    prev_valid: bool,
}

/// Panel rectangle and where its pixels lie inside the blurred region.
#[derive(Clone, Copy)]
pub struct Placement {
    /// x, y, w, h inside the target.
    pub rect: [f32; 4],
    pub radius: f32,
    pub shadow_sigma: f32,
    /// Opaque sRGB color around the panel; `None` leaves the target transparent there.
    pub solid: Option<[f32; 3]>,
    /// Target origin relative to the region origin, and region size.
    pub origin: (f32, f32),
    pub region: (f32, f32),
    pub frame: Option<Frame>,
}

/// Rounded outline of a whole window, with its own shadow.
#[derive(Clone, Copy, PartialEq)]
pub struct Frame {
    /// x, y, w, h inside the target, physical pixels.
    pub rect: [f32; 4],
    pub radius: f32,
    pub sigma: f32,
    pub alpha: f32,
}

macro_rules! cso {
    ($n:literal) => {
        include_bytes!(concat!(env!("OUT_DIR"), "/", $n, ".cso"))
    };
}

impl Glass {
    pub fn new(g: &Gpu) -> Result<Self> {
        // SAFETY: bytecode is embedded; out pointers valid.
        unsafe {
            let ps = |b: &[u8]| -> Result<ID3D11PixelShader> {
                let mut o = None;
                g.dev.CreatePixelShader(b, None, Some(&mut o))?;
                o.ok_or_else(missing)
            };
            let mut vs = None;
            g.dev.CreateVertexShader(cso!("vs"), None, Some(&mut vs))?;
            let sd = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut smp = None;
            g.dev.CreateSamplerState(&sd, Some(&mut smp))?;
            let bd = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Constants>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut cb = None;
            g.dev.CreateBuffer(&bd, None, Some(&mut cb))?;
            let t = Tex::target(&g.dev, 1, 1, DXGI_FORMAT_R32_FLOAT)?;
            let mut d = D3D11_TEXTURE2D_DESC::default();
            t.tex.GetDesc(&mut d);
            d.BindFlags = 0;
            d.Usage = D3D11_USAGE_STAGING;
            d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut st = None;
            g.dev.CreateTexture2D(&d, None, Some(&mut st))?;
            let lum = (t, st.ok_or_else(missing)?);
            let mut predicate = None;
            g.dev.CreateQuery(
                &D3D11_QUERY_DESC { Query: D3D11_QUERY_OCCLUSION_PREDICATE, MiscFlags: 0 },
                Some(&mut predicate),
            )?;
            Ok(Self {
                dev: g.dev.clone(),
                ctx: g.ctx.clone(),
                vs: vs.ok_or_else(missing)?,
                down: ps(cso!("down"))?,
                up: ps(cso!("up"))?,
                glass: ps(cso!("glass"))?,
                glass_chroma: ps(cso!("glass_chroma"))?,
                flat: ps(cso!("flat"))?,
                smp: smp.ok_or_else(missing)?,
                cb: cb.ok_or_else(missing)?,
                diff: ps(cso!("diff"))?,
                avg: ps(cso!("avg"))?,
                lum,
                predicate: predicate.ok_or_else(missing)?,
                chain: vec![],
                prev: None,
                prev_valid: false,
            })
        }
    }

    fn pass(
        &self,
        ps: &ID3D11PixelShader,
        src: &Option<ID3D11ShaderResourceView>,
        dst: &Option<ID3D11RenderTargetView>,
        size: (u32, u32),
        c: &Constants,
    ) -> Result<()> {
        // SAFETY: constant buffer is dynamic and at least sizeof(Constants).
        unsafe {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&self.cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
            *(m.pData as *mut Constants) = *c;
            self.ctx.Unmap(&self.cb, 0);
            // Unbind first: the new target may still be bound as an input.
            self.ctx.PSSetShaderResources(0, Some(&[None]));
            self.ctx.OMSetRenderTargets(Some(std::slice::from_ref(dst)), None);
            self.ctx.OMSetBlendState(None, None, u32::MAX);
            self.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: size.0 as f32,
                Height: size.1 as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            self.ctx.IASetInputLayout(None);
            self.ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(&self.vs, None);
            self.ctx.PSSetShader(ps, None);
            self.ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            self.ctx.PSSetSamplers(0, Some(&[Some(self.smp.clone())]));
            self.ctx.PSSetShaderResources(0, Some(std::slice::from_ref(src)));
            self.ctx.Draw(3, 0);
        }
        Ok(())
    }

    /// Ensures the intermediate chain fits a `w` x `h` region with `passes` levels.
    pub fn prepare(&mut self, w: u32, h: u32, passes: usize) -> Result<()> {
        let want = (w.div_ceil(2), h.div_ceil(2));
        if self.chain.len() == passes && self.chain.first().is_some_and(|t| (t.w, t.h) == want) {
            return Ok(());
        }
        self.chain.clear();
        self.prev_valid = false;
        let mk = || Tex::target(&self.dev, want.0, want.1, DXGI_FORMAT_R11G11B10_FLOAT);
        self.prev = Some((mk()?, mk()?));
        let (mut w, mut h) = want;
        for _ in 0..passes {
            self.chain.push(Tex::target(&self.dev, w, h, DXGI_FORMAT_R11G11B10_FLOAT)?);
            (w, h) = (w.div_ceil(2), h.div_ceil(2));
        }
        Ok(())
    }

    /// Whether a blurred background exists.
    pub fn ready(&self) -> bool {
        self.prev_valid && !self.chain.is_empty()
    }

    /// Fills the chain from the region whose top-left is (x, y) in `src`; sampled in place, no copy.
    pub fn downsample(&self, src: &Tex, x: f32, y: f32, p: &GlassParams) -> Result<()> {
        let mut off = [x / src.w as f32, y / src.h as f32];
        let mut s = (src.srv.clone(), src.w, src.h);
        for t in &self.chain {
            let c = Constants {
                map: [0.0, 0.0, off[0], off[1]],
                texel: [1.0 / s.1 as f32, 1.0 / s.2 as f32, p.blur_offset, 0.0],
                ..Default::default()
            };
            self.pass(&self.down, &s.0, &t.rtv, (t.w, t.h), &c)?;
            off = [0.0; 2];
            s = (t.srv.clone(), t.w, t.h);
        }
        Ok(())
    }

    /// After `downsample`: does the background differ from the last accepted one? Accepts it if so.
    /// Needed because DWM reports dirty rectangles for our own (capture-excluded) presents; without
    /// this check every present would trigger the next one. Result is one GPU predicate, no readback.
    pub fn accept_if_changed(&mut self) -> Result<bool> {
        let (Some(cur), Some((prev, scratch))) = (self.chain.first(), &self.prev) else { return Ok(true) };
        let mut changed = true;
        // SAFETY: query protocol; BOOL-sized output.
        unsafe {
            if self.prev_valid {
                self.ctx.PSSetShaderResources(1, Some(std::slice::from_ref(&prev.srv)));
                self.ctx.Begin(&self.predicate);
                self.pass(&self.diff, &cur.srv, &scratch.rtv, (scratch.w, scratch.h), &Constants::default())?;
                self.ctx.End(&self.predicate);
                self.ctx.PSSetShaderResources(1, Some(&[None]));
                let (mut v, start) = (-1i32, std::time::Instant::now());
                while v == -1 {
                    self.ctx.GetData(&self.predicate, Some((&raw mut v).cast()), 4, 0)?;
                    // A saturated GPU must not stall the UI: assume changed.
                    if v == -1 && start.elapsed().as_millis() > 8 {
                        break;
                    }
                }
                changed = v != 0;
            }
            if changed {
                self.ctx.CopyResource(&prev.tex, &cur.tex);
            }
        }
        self.prev_valid = true;
        Ok(changed)
    }

    pub fn upsample(&self, p: &GlassParams) -> Result<()> {
        for i in (1..self.chain.len()).rev() {
            let (s, d) = (&self.chain[i], &self.chain[i - 1]);
            let c = Constants { texel: [1.0 / s.w as f32, 1.0 / s.h as f32, p.blur_offset, 0.0], ..Default::default() };
            self.pass(&self.up, &s.srv, &d.rtv, (d.w, d.h), &c)?;
        }
        Ok(())
    }

    /// Mean linear luminance of the blurred background. Reads back four bytes; call it only when the
    /// background changed.
    pub fn luminance(&self) -> Result<f32> {
        let src = &self.chain.last().ok_or_else(missing)?.srv;
        self.pass(&self.avg, src, &self.lum.0.rtv, (1, 1), &Constants::default())?;
        // SAFETY: 1x1 R32_FLOAT staging texture.
        unsafe {
            self.ctx.CopyResource(&self.lum.1, &self.lum.0.tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&self.lum.1, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let v = *(m.pData as *const f32);
            self.ctx.Unmap(&self.lum.1, 0);
            Ok(v)
        }
    }

    fn constants(p: &GlassParams, pal: &Palette, pl: &Placement, strength: f32) -> Constants {
        let t = pal.tint.map(srgb_to_linear);
        Constants {
            rect: pl.rect,
            map: [1.0 / pl.region.0, 1.0 / pl.region.1, pl.origin.0 / pl.region.0, pl.origin.1 / pl.region.1],
            tint: [t[0], t[1], t[2], strength],
            lens: [pl.radius, p.edge_px, p.refraction_px, p.chroma_px],
            look: [p.highlight, pal.shadow, pl.shadow_sigma, p.noise],
            misc: [-0.6, -0.8, p.saturation, pal.luminance_limit()],
            texel: [p.legibility, p.frost, 0.0, 0.0],
            solid: pl.solid.map_or([0.0; 4], |c| [c[0], c[1], c[2], 1.0]),
            frame: pl.frame.map_or([0.0; 4], |f| f.rect),
            edge: pl.frame.map_or([0.0; 4], |f| [f.radius, f.sigma, f.alpha, 1.0]),
        }
    }

    pub fn composite(
        &self,
        dst: &Option<ID3D11RenderTargetView>,
        size: (u32, u32),
        p: &GlassParams,
        pal: &Palette,
        pl: &Placement,
        backdrop: bool,
    ) -> Result<()> {
        let ps = if p.chroma_px > 0.0 { &self.glass_chroma } else { &self.glass };
        let src = &self.chain.first().ok_or_else(missing)?.srv;
        let sharp = &self.prev.as_ref().ok_or_else(missing)?.0.srv;
        // SAFETY: plain state setting; `pass` only touches slot 0.
        unsafe { self.ctx.PSSetShaderResources(1, Some(std::slice::from_ref(sharp))) };
        let mut k = Self::constants(p, pal, pl, p.tint);
        k.texel[2] = f32::from(u8::from(backdrop));
        let r = self.pass(ps, src, dst, size, &k);
        // SAFETY: as above; `prev` becomes a copy target on the next refresh.
        unsafe { self.ctx.PSSetShaderResources(1, Some(&[None])) };
        r
    }

    pub fn flat(
        &self,
        dst: &Option<ID3D11RenderTargetView>,
        size: (u32, u32),
        p: &GlassParams,
        pal: &Palette,
        pl: &Placement,
        strength: f32,
    ) -> Result<()> {
        self.pass(&self.flat, &None, dst, size, &Self::constants(p, pal, pl, strength))
    }
}

/// Blocking GPU timer for benchmarks only (it flushes and waits).
pub struct GpuTimer {
    ctx: ID3D11DeviceContext,
    dj: ID3D11Query,
    a: ID3D11Query,
    b: ID3D11Query,
}
impl GpuTimer {
    pub fn new(g: &Gpu) -> Result<Self> {
        let mk = |q| -> Result<ID3D11Query> {
            let mut o = None;
            // SAFETY: out pointer valid.
            unsafe { g.dev.CreateQuery(&D3D11_QUERY_DESC { Query: q, MiscFlags: 0 }, Some(&mut o))? };
            o.ok_or_else(missing)
        };
        Ok(Self {
            ctx: g.ctx.clone(),
            dj: mk(D3D11_QUERY_TIMESTAMP_DISJOINT)?,
            a: mk(D3D11_QUERY_TIMESTAMP)?,
            b: mk(D3D11_QUERY_TIMESTAMP)?,
        })
    }
    /// GPU microseconds of `work`; `None` when the clock was disjoint.
    pub fn time(&self, work: impl FnOnce() -> Result<()>) -> Result<Option<f64>> {
        // SAFETY: query protocol Begin/End/GetData with correctly sized outputs.
        unsafe {
            self.ctx.Begin(&self.dj);
            self.ctx.End(&self.a);
            work()?;
            self.ctx.End(&self.b);
            self.ctx.End(&self.dj);
            let (mut ta, mut tb, mut j) = (0u64, 0u64, D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default());
            while j.Frequency == 0 {
                self.ctx.GetData(&self.dj, Some((&raw mut j).cast()), size_of_val(&j) as u32, 0)?;
            }
            while ta == 0 {
                self.ctx.GetData(&self.a, Some((&raw mut ta).cast()), 8, 0)?;
            }
            while tb == 0 {
                self.ctx.GetData(&self.b, Some((&raw mut tb).cast()), 8, 0)?;
            }
            Ok((!j.Disjoint.as_bool()).then(|| tb.saturating_sub(ta) as f64 * 1e6 / j.Frequency as f64))
        }
    }
}
