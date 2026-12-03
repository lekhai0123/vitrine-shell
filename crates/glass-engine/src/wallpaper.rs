//! Cached wallpaper texture for Glass Lite, scaled to "Fill" the monitor.
use crate::{Gpu, Tex, missing};
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Direct3D11::D3D11_BOX;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::{PCWSTR, Result};

/// The last texture made on this thread: (device, size, wallpaper file and its change time, texture). Reading
/// and scaling the picture took about 25 ms per window; every panel of the thread shares the device, so one
/// texture serves them all until the wallpaper or the size changes.
/// Kept until the process ends, for the same reason as the shared device (see `Gpu::shared`).
type Cached = (usize, u32, u32, Vec<u16>, u64, std::mem::ManuallyDrop<Tex>);
thread_local!(static CACHE: std::cell::RefCell<Option<Cached>> = const { std::cell::RefCell::new(None) });

fn changed_at(path: &[u16]) -> u64 {
    let s = String::from_utf16_lossy(&path[..path.iter().position(|c| *c == 0).unwrap_or(path.len())]);
    std::fs::metadata(s)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as u64)
}

/// Requires COM on this thread. Fails when there is no image wallpaper (solid color, slideshow off...).
pub fn load(g: &Gpu, w: u32, h: u32) -> Result<Tex> {
    let mut path = [0u16; 260];
    // SAFETY: buffer sized as documented.
    unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            260,
            Some(path.as_mut_ptr().cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )?;
    }
    if path[0] == 0 {
        return Err(missing());
    }
    let dev = windows::core::Interface::as_raw(&g.dev) as usize;
    let stamp = changed_at(&path);
    let hit = CACHE.with_borrow(|c| {
        c.as_ref()
            .filter(|c| c.0 == dev && c.1 == w && c.2 == h && c.3 == path && c.4 == stamp)
            .map(|c| Tex::clone(&c.5))
    });
    if let Some(t) = hit {
        return Ok(t);
    }
    let t = decode(g, &path, w, h)?;
    // The texture it replaces is released now, while the process runs normally.
    if let Some(old) = CACHE.take() {
        drop(std::mem::ManuallyDrop::into_inner(old.5));
    }
    CACHE.set(Some((dev, w, h, path.to_vec(), stamp, std::mem::ManuallyDrop::new(t.clone()))));
    Ok(t)
}

fn decode(g: &Gpu, path: &[u16; 260], w: u32, h: u32) -> Result<Tex> {
    // SAFETY: buffers sized as documented; WIC objects used on this thread only.
    unsafe {
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let dec =
            f.CreateDecoderFromFilename(PCWSTR(path.as_ptr()), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
        let frame = dec.GetFrame(0)?;
        let (mut iw, mut ih) = (0, 0);
        frame.GetSize(&mut iw, &mut ih)?;
        let k = (w as f64 / iw as f64).max(h as f64 / ih as f64);
        let (sw, sh) = (((iw as f64 * k).ceil() as u32).max(w), ((ih as f64 * k).ceil() as u32).max(h));
        let sc = f.CreateBitmapScaler()?;
        sc.Initialize(&frame, sw, sh, WICBitmapInterpolationModeFant)?;
        let cv = f.CreateFormatConverter()?;
        cv.Initialize(
            &sc,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let rc = WICRect { X: ((sw - w) / 2) as i32, Y: ((sh - h) / 2) as i32, Width: w as i32, Height: h as i32 };
        let mut px = vec![0u8; (w * h * 4) as usize];
        cv.CopyPixels(&rc, w * 4, &mut px)?;
        let t = Tex::desktop_copy(&g.dev, w, h)?;
        let b = D3D11_BOX { left: 0, top: 0, front: 0, right: w, bottom: h, back: 1 };
        g.ctx.UpdateSubresource(&t.tex, 0, Some(&b), px.as_ptr().cast(), w * 4, 0);
        Ok(t)
    }
}
