//! Graphics probes. Screen capture probes read back a single pixel and never persist images.
use crate::{Fail, R, Status::*};
use platform_windows::window::{TestWindow, pump_until};
use platform_windows::{ComApartment, from_wide, wide};
use windows::Foundation::Metadata::ApiInformation;
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::UI::Composition::Compositor;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

type Res<T> = std::result::Result<T, Fail>;

pub fn device(kind: D3D_DRIVER_TYPE) -> Res<(ID3D11Device, ID3D11DeviceContext, D3D_FEATURE_LEVEL)> {
    let levels = [
        D3D_FEATURE_LEVEL_12_1,
        D3D_FEATURE_LEVEL_12_0,
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let (mut d, mut c, mut fl) = (None, None, D3D_FEATURE_LEVEL_10_0);
    // SAFETY: out pointers valid for the call.
    unsafe {
        D3D11CreateDevice(
            None,
            kind,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut d),
            Some(&mut fl),
            Some(&mut c),
        )?;
    }
    Ok((d.ok_or("null device")?, c.ok_or("null context")?, fl))
}

pub fn adapter(d: &ID3D11Device) -> Res<IDXGIAdapter> {
    // SAFETY: every D3D11 device implements IDXGIDevice.
    Ok(unsafe { d.cast::<IDXGIDevice>()?.GetAdapter()? })
}

fn blob(src: &str, entry: PCSTR, target: PCSTR) -> Res<ID3DBlob> {
    let (mut code, mut err) = (None, None);
    // SAFETY: pointer/length from a live str.
    unsafe {
        D3DCompile(src.as_ptr().cast(), src.len(), None, None, None, entry, target, 0, 0, &mut code, Some(&mut err))?;
    }
    Ok(code.ok_or("no bytecode")?)
}

fn bytes(b: &ID3DBlob) -> &[u8] {
    // SAFETY: blob owns the buffer for its lifetime.
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer().cast(), b.GetBufferSize()) }
}

/// Reads one BGRA/RGBA pixel of `tex` through a 1x1 staging texture.
fn pixel(d: &ID3D11Device, c: &ID3D11DeviceContext, tex: &ID3D11Texture2D, x: u32, y: u32) -> Res<[u8; 4]> {
    // SAFETY: 1x1 staging texture, mapped for read and unmapped.
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut desc);
        let sd = D3D11_TEXTURE2D_DESC {
            Width: 1,
            Height: 1,
            MipLevels: 1,
            ArraySize: 1,
            Format: desc.Format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut st = None;
        d.CreateTexture2D(&sd, None, Some(&mut st))?;
        let st = st.ok_or("no staging")?;
        let bx = D3D11_BOX { left: x, top: y, front: 0, right: x + 1, bottom: y + 1, back: 1 };
        c.CopySubresourceRegion(&st, 0, 0, 0, 0, tex, 0, Some(&bx));
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        c.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        let px = *(m.pData as *const [u8; 4]);
        c.Unmap(&st, 0);
        Ok(px)
    }
}

const SMOKE: &str = "float4 vs(uint i:SV_VertexID):SV_Position{float2 t=float2((i<<1)&2,i&2);return float4(t*float2(2,-2)+float2(-1,1),0,1);}
float4 ps(float4 p:SV_Position):SV_Target{return float4(0.25,0.5,0.75,1);}";

fn draw_smoke(d: &ID3D11Device, c: &ID3D11DeviceContext) -> Res<[u8; 4]> {
    draw(d, c, SMOKE, 64)
}

fn draw(d: &ID3D11Device, c: &ID3D11DeviceContext, src: &str, size: u32) -> Res<[u8; 4]> {
    let (v, p) = (blob(src, s!("vs"), s!("vs_4_0"))?, blob(src, s!("ps"), s!("ps_4_0"))?);
    // SAFETY: all resources live until the end of the function.
    unsafe {
        let (mut vs, mut ps, mut tex, mut rtv) = (None, None, None, None);
        d.CreateVertexShader(bytes(&v), None, Some(&mut vs))?;
        d.CreatePixelShader(bytes(&p), None, Some(&mut ps))?;
        let td = D3D11_TEXTURE2D_DESC {
            Width: size,
            Height: size,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        d.CreateTexture2D(&td, None, Some(&mut tex))?;
        let tex = tex.ok_or("no texture")?;
        d.CreateRenderTargetView(&tex, None, Some(&mut rtv))?;
        c.OMSetRenderTargets(Some(&[rtv]), None);
        c.RSSetViewports(Some(&[D3D11_VIEWPORT {
            Width: size as f32,
            Height: size as f32,
            MaxDepth: 1.0,
            ..Default::default()
        }]));
        c.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        c.VSSetShader(&vs.ok_or("vs")?, None);
        c.PSSetShader(&ps.ok_or("ps")?, None);
        c.Draw(3, 0);
        pixel(d, c, &tex, size / 2, size / 2)
    }
}

/// Keeps the GPU busy with repeated full-screen draws for `ms`.
pub fn load(d: &ID3D11Device, c: &ID3D11DeviceContext, ms: f64) -> Res<()> {
    const HEAVY: &str = "float4 vs(uint i:SV_VertexID):SV_Position{float2 t=float2((i<<1)&2,i&2);return float4(t*float2(2,-2)+float2(-1,1),0,1);}
float4 ps(float4 p:SV_Position):SV_Target{float a=p.x;for(int i=0;i<200;i++)a=sin(a+p.y);return a;}";
    let t = platform_windows::qpc();
    while platform_windows::ms_since(t) < ms {
        draw(d, c, HEAVY, 1024)?;
    }
    Ok(())
}

pub fn load_device() -> Res<(ID3D11Device, ID3D11DeviceContext)> {
    let (d, c, _) = device(D3D_DRIVER_TYPE_HARDWARE)?;
    Ok((d, c))
}

pub fn d3d11() -> R {
    let (d, c, fl) = device(D3D_DRIVER_TYPE_HARDWARE)?;
    // SAFETY: desc out param.
    let name = unsafe { from_wide(&adapter(&d)?.GetDesc()?.Description) };
    let px = draw_smoke(&d, &c)?;
    let ok = px[0].abs_diff(64) <= 1 && px[1].abs_diff(128) <= 1 && px[2].abs_diff(191) <= 1;
    let ev = format!("{name}; feature level 0x{:04X}; shader draw pixel {px:?}", fl.0);
    Ok((if ok { Supported } else { Limited }, ev))
}

pub fn warp() -> R {
    let (d, c, fl) = device(D3D_DRIVER_TYPE_WARP)?;
    let t = platform_windows::qpc();
    let px = draw_smoke(&d, &c)?;
    Ok((
        Supported,
        format!(
            "feature level 0x{:04X}; pixel {px:?}; compile+draw {:.1} ms. Never auto-selected for glass",
            fl.0,
            platform_windows::ms_since(t)
        ),
    ))
}

pub fn timestamp() -> R {
    let (d, c, _) = device(D3D_DRIVER_TYPE_HARDWARE)?;
    // SAFETY: query lifecycle Begin/End/GetData with correctly sized outputs.
    unsafe {
        let mk = |q| -> Res<ID3D11Query> {
            let mut o = None;
            d.CreateQuery(&D3D11_QUERY_DESC { Query: q, MiscFlags: 0 }, Some(&mut o))?;
            Ok(o.ok_or("no query")?)
        };
        let (dj, a, b) = (mk(D3D11_QUERY_TIMESTAMP_DISJOINT)?, mk(D3D11_QUERY_TIMESTAMP)?, mk(D3D11_QUERY_TIMESTAMP)?);
        c.Begin(&dj);
        c.End(&a);
        draw_smoke(&d, &c)?;
        c.End(&b);
        c.End(&dj);
        c.Flush();
        let (mut ta, mut tb, mut j) = (0u64, 0u64, D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default());
        // GetData returns S_FALSE (Ok) until data is ready, so poll on the non-zero frequency.
        let t = platform_windows::qpc();
        while j.Frequency == 0 && platform_windows::ms_since(t) < 2000.0 {
            c.GetData(&dj, Some((&raw mut j).cast()), size_of_val(&j) as u32, 0)?;
        }
        c.GetData(&a, Some((&raw mut ta).cast()), 8, 0)?;
        c.GetData(&b, Some((&raw mut tb).cast()), 8, 0)?;
        if j.Frequency == 0 || tb <= ta {
            return Ok((Limited, "timestamps not returned".into()));
        }
        Ok((
            Supported,
            format!(
                "frequency {} Hz, disjoint={}, sample draw {:.1} us",
                j.Frequency,
                j.Disjoint.as_bool(),
                (tb - ta) as f64 * 1e6 / j.Frequency as f64
            ),
        ))
    }
}

pub fn d2d() -> R {
    let (d, _, _) = device(D3D_DRIVER_TYPE_HARDWARE)?;
    // SAFETY: COM objects used on the creating thread.
    unsafe {
        let f: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let dev = f.CreateDevice(&d.cast::<IDXGIDevice>()?)?;
        let dc = dev.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            ..Default::default()
        };
        let bmp = dc.CreateBitmap(D2D_SIZE_U { width: 64, height: 64 }, None, 0, &props)?;
        dc.SetTarget(&bmp);
        let br = dc.CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 0.0, b: 0.0, a: 1.0 }, None)?;
        dc.BeginDraw();
        dc.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: 4.0, top: 4.0, right: 60.0, bottom: 60.0 },
                radiusX: 8.0,
                radiusY: 8.0,
            },
            &br,
        );
        dc.EndDraw(None, None)?;
        Ok((Supported, "ID2D1DeviceContext on hardware DXGI device; rounded rect drawn, EndDraw S_OK".into()))
    }
}

pub fn dwrite() -> R {
    // SAFETY: plain COM usage.
    unsafe {
        let f: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let tf = f.CreateTextFormat(
            w!("Segoe UI"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            14.0,
            w!("vi-VN"),
        )?;
        let text: Vec<u16> = "Tìm kiếm tiếng Việt".encode_utf16().collect();
        let l = f.CreateTextLayout(&text, &tf, 500.0, 100.0)?;
        let mut m = DWRITE_TEXT_METRICS::default();
        l.GetMetrics(&mut m)?;
        let mut coll = None;
        f.GetSystemFontCollection(&mut coll, false)?;
        let coll = coll.ok_or("no font collection")?;
        let mut fonts = vec![];
        for n in ["Segoe UI", "Segoe UI Variable Display", "Inter", "Segoe MDL2 Assets", "Segoe Fluent Icons"] {
            let w = wide(n);
            let (mut idx, mut ex) = (0, BOOL(0));
            coll.FindFamilyName(PCWSTR(w.as_ptr()), &mut idx, &mut ex)?;
            fonts.push(format!("{n}={}", if ex.as_bool() { "yes" } else { "no" }));
        }
        Ok((Supported, format!("Vietnamese layout {:.1}x{:.1}; {}", m.width, m.height, fonts.join(", "))))
    }
}

fn swapchain(d: &ID3D11Device, w: u32, h: u32) -> Res<IDXGISwapChain1> {
    // SAFETY: standard factory chain.
    unsafe {
        let f: IDXGIFactory2 = adapter(d)?.GetParent()?;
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
        Ok(f.CreateSwapChainForComposition(d, &sd, None)?)
    }
}

pub fn dcomp() -> R {
    let (d, _, _) = device(D3D_DRIVER_TYPE_HARDWARE)?;
    let w = TestWindow::new(
        WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        WS_POPUP,
        "probe",
        (0, 0, 64, 64),
    )?;
    // SAFETY: window outlives the target.
    unsafe {
        let dev: IDCompositionDevice = DCompositionCreateDevice(&d.cast::<IDXGIDevice>()?)?;
        let target = dev.CreateTargetForHwnd(w.0, true)?;
        let v = dev.CreateVisual()?;
        let sc = swapchain(&d, 64, 64)?;
        v.SetContent(&sc)?;
        target.SetRoot(&v)?;
        sc.Present(1, DXGI_PRESENT(0)).ok()?;
        dev.Commit()?;
        dev.WaitForCommitCompletion()?;
        let st = dev.GetFrameStatistics()?;
        let rate = st.currentCompositionRate;
        Ok((
            Supported,
            format!(
                "premultiplied flip swap chain committed; composition rate {}/{} Hz",
                rate.Numerator, rate.Denominator
            ),
        ))
    }
}

pub fn wuc() -> R {
    // SAFETY: dispatcher queue lives for the probe process.
    unsafe {
        let opt = DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        };
        let _q = CreateDispatcherQueueController(opt)?;
        let c = Compositor::new()?;
        let w = TestWindow::new(WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW, WS_POPUP, "probe", (0, 0, 64, 64))?;
        let t = c.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(w.0, true)?;
        let v = c.CreateSpriteVisual()?;
        v.SetBrush(&c.CreateBackdropBrush()?)?;
        t.SetRoot(&v)?;
        let host = c.CreateHostBackdropBrush().is_ok();
        pump_until(100.0, || false);
        Ok((
            Supported,
            format!(
                "desktop window target + backdrop brush created; CreateHostBackdropBrush ok={host} (object creation only: blur of windows behind is not implied on Windows 10 desktop windows)"
            ),
        ))
    }
}

fn monitor() -> HMONITOR {
    // SAFETY: no preconditions.
    unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) }
}

fn duplication(d: &ID3D11Device) -> Res<IDXGIOutputDuplication> {
    // SAFETY: output enumerated from the device's own adapter.
    unsafe { Ok(adapter(d)?.EnumOutputs(0)?.cast::<IDXGIOutput1>()?.DuplicateOutput(d)?) }
}

/// Full desktop frame (first frame delivered after duplication starts), sampled at (x, y).
fn dda_pixel(d: &ID3D11Device, c: &ID3D11DeviceContext, x: u32, y: u32) -> Res<([u8; 4], f64)> {
    let dup = duplication(d)?;
    let t = platform_windows::qpc();
    loop {
        let (mut info, mut res) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
        // SAFETY: frame released after the copy.
        unsafe {
            match dup.AcquireNextFrame(500, &mut info, &mut res) {
                Ok(()) if info.LastPresentTime != 0 => {
                    let tex: ID3D11Texture2D = res.ok_or("no frame")?.cast()?;
                    let px = pixel(d, c, &tex, x, y);
                    let _ = dup.ReleaseFrame();
                    return Ok((px?, platform_windows::ms_since(t)));
                }
                Ok(()) => dup.ReleaseFrame()?,
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
                Err(e) => return Err(e.into()),
            }
        }
        if platform_windows::ms_since(t) > 4000.0 {
            return Err("no desktop frame within 4 s".into());
        }
    }
}

pub fn dda() -> R {
    let (d, c, _) = device(D3D_DRIVER_TYPE_HARDWARE)?;
    let (_, ms) = dda_pixel(&d, &c, 0, 0)?;
    Ok((
        Supported,
        format!("desktop frame acquired as GPU texture in {ms:.1} ms (includes waiting for a desktop update)"),
    ))
}

fn wgc_pixel(d: &ID3D11Device, c: &ID3D11DeviceContext, x: u32, y: u32) -> Res<([u8; 4], f64)> {
    // SAFETY: WinRT objects are used and closed on this thread.
    unsafe {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = interop.CreateForMonitor(monitor())?;
        let dev: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&d.cast::<IDXGIDevice>()?)?.cast()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &dev,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            item.Size()?,
        )?;
        let s = pool.CreateCaptureSession(&item)?;
        let t = platform_windows::qpc();
        s.StartCapture()?;
        let mut out = None;
        pump_until(4000.0, || {
            if let Ok(f) = pool.TryGetNextFrame() {
                out = Some(f);
            }
            out.is_some()
        });
        let ms = platform_windows::ms_since(t);
        let f = out.ok_or("no WGC frame within 4 s")?;
        let tex: ID3D11Texture2D = f.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()?;
        let px = pixel(d, c, &tex, x, y)?;
        f.Close()?;
        s.Close()?;
        pool.Close()?;
        Ok((px, ms))
    }
}

pub fn wgc() -> R {
    let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
    if !GraphicsCaptureSession::IsSupported()? {
        return Err("GraphicsCaptureSession::IsSupported = false".into());
    }
    let (d, c, _) = device(D3D_DRIVER_TYPE_HARDWARE)?;
    let (_, ms) = wgc_pixel(&d, &c, 0, 0)?;
    Ok((Supported, format!("monitor frame in {ms:.1} ms after StartCapture")))
}

pub fn wgc_border() -> R {
    let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
    let has = ApiInformation::IsPropertyPresent(
        h!("Windows.Graphics.Capture.GraphicsCaptureSession"),
        h!("IsBorderRequired"),
    )?;
    if has {
        Ok((Unverified, "IsBorderRequired present; consent flow not exercised".into()))
    } else {
        Err("IsBorderRequired absent: the system's yellow capture border cannot be turned off here, and we do not bypass it".into())
    }
}

type Sampler = fn(&ID3D11Device, &ID3D11DeviceContext, u32, u32) -> Res<([u8; 4], f64)>;

/// Magenta window over a larger green window. Exclusion must make the *green* pixel appear,
/// proving that what lies behind is delivered (not black, not stale).
fn exclusion(sample: Sampler) -> R {
    let (d, c, _) = device(D3D_DRIVER_TYPE_HARDWARE)?;
    // SAFETY: windows and GDI objects owned by this thread.
    unsafe {
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let back = TestWindow::new(ex, WS_POPUP, "probe", (268, 268, 128, 128))?;
        let w = TestWindow::new(ex, WS_POPUP, "probe", (300, 300, 64, 64))?;
        let fill = |h: HWND, size: i32, color: u32| {
            let dc = GetDC(Some(h));
            let b = CreateSolidBrush(COLORREF(color));
            FillRect(dc, &RECT { left: 0, top: 0, right: size, bottom: size }, b);
            let _ = DeleteObject(b.into());
            ReleaseDC(Some(h), dc);
        };
        let _ = ShowWindow(back.0, SW_SHOWNOACTIVATE);
        let _ = ShowWindow(w.0, SW_SHOWNOACTIVATE);
        pump_until(150.0, || false);
        fill(back.0, 128, 0x0000FF00);
        fill(w.0, 64, 0x00FF00FF);
        pump_until(250.0, || false);
        let (before, _) = sample(&d, &c, 332, 332)?;
        SetWindowDisplayAffinity(w.0, WDA_EXCLUDEFROMCAPTURE)?;
        fill(w.0, 64, 0x00FF00FF);
        pump_until(350.0, || false);
        let (after, _) = sample(&d, &c, 332, 332)?;
        let magenta = |p: [u8; 4]| p[0] > 240 && p[1] < 15 && p[2] > 240;
        let green = after[0] < 15 && after[1] > 240 && after[2] < 15;
        let ev = format!(
            "control pixel {before:?} (magenta expected), excluded pixel {after:?} (green from the window behind expected)"
        );
        Ok(match (magenta(before), green, magenta(after)) {
            (true, true, _) => (Supported, ev),
            (true, false, false) => (Limited, ev),
            (false, ..) => (Unverified, ev),
            _ => (Unsupported, ev),
        })
    }
}

pub fn wda_dda() -> R {
    exclusion(dda_pixel)
}
pub fn wda_wgc() -> R {
    let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
    exclusion(wgc_pixel)
}

pub fn dwm() -> R {
    // SAFETY: attribute sizes match the documented types.
    unsafe {
        let w = TestWindow::new(WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW, "probe", (0, 0, 64, 64))?;
        let on = DwmIsCompositionEnabled()?.as_bool();
        let t = BOOL(1);
        let dark = DwmSetWindowAttribute(w.0, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const t).cast(), 4).is_ok();
        let corner = DWMWCP_ROUND;
        let round = DwmSetWindowAttribute(w.0, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const corner).cast(), 4).is_ok();
        let mut ti = DWM_TIMING_INFO { cbSize: size_of::<DWM_TIMING_INFO>() as u32, ..Default::default() };
        DwmGetCompositionTimingInfo(HWND::default(), &mut ti)?;
        let r = ti.rateRefresh;
        let den = r.uiDenominator;
        let num = r.uiNumerator;
        Ok((
            if on { Supported } else { Unsupported },
            format!(
                "composition={on}, immersive dark title={dark}, native rounded corners={round} (Windows 11 only), refresh {num}/{den}"
            ),
        ))
    }
}

pub fn mica() -> R {
    // SAFETY: attribute size matches.
    unsafe {
        let w = TestWindow::new(WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW, "probe", (0, 0, 64, 64))?;
        let v = DWMSBT_MAINWINDOW;
        DwmSetWindowAttribute(w.0, DWMWA_SYSTEMBACKDROP_TYPE, (&raw const v).cast(), 4)?;
        Ok((Supported, "DWMWA_SYSTEMBACKDROP_TYPE accepted".into()))
    }
}

pub fn video_memory() -> R {
    let (d, _, _) = device(D3D_DRIVER_TYPE_HARDWARE)?;
    // SAFETY: out param.
    unsafe {
        let a: IDXGIAdapter3 = adapter(&d)?.cast()?;
        let mut l = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        a.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut l)?;
        Ok((Supported, format!("budget {} MiB, this process {} MiB", l.Budget >> 20, l.CurrentUsage >> 20)))
    }
}

pub fn hdr() -> R {
    let (d, _, _) = device(D3D_DRIVER_TYPE_HARDWARE)?;
    // SAFETY: out param.
    unsafe {
        let o: IDXGIOutput6 = adapter(&d)?.EnumOutputs(0)?.cast()?;
        let de = o.GetDesc1()?;
        let hdr = de.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
        Ok((
            if hdr { Supported } else { Fallback },
            format!("color space id {}, {} bpc, HDR active={hdr}", de.ColorSpace.0, de.BitsPerColor),
        ))
    }
}
