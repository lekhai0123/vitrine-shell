use glass_engine::{Glass, Gpu, Placement, Tex};
use theme::{Backend, GlassParams, Palette, metrics};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Error, Result};

pub struct Shot {
    pub w: u32,
    pub h: u32,
    /// BGRA, premultiplied.
    pub data: Vec<u8>,
}
impl Shot {
    pub fn px(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.w + x) * 4) as usize;
        [self.data[i], self.data[i + 1], self.data[i + 2], self.data[i + 3]]
    }
}

/// High-contrast source: checkerboard, color stripes, black and white blocks.
pub fn source(w: u32, h: u32) -> Vec<u32> {
    (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            if x < w / 3 {
                if (x / 12 + y / 12).is_multiple_of(2) { 0xFF000000 } else { 0xFFFFFFFF }
            } else if x < w * 2 / 3 {
                [0xFFE5484D, 0xFF30A46C, 0xFF0091FF, 0xFFFFC53D][(y as usize / 28) % 4]
            } else if y < h / 2 {
                0xFF000000
            } else {
                0xFFFFFFFF
            }
        })
        .collect()
}

pub fn render(p: GlassParams, pal: &Palette) -> Result<Shot> {
    let g = Gpu::new()?;
    let mut gl = Glass::new(&g)?;
    let m = metrics::SHADOW_MARGIN as u32;
    let (w, h) = (640 + 2 * m, 132 + 2 * m);
    let src = Tex::desktop_copy(&g.dev, w, h)?;
    let px = source(w, h);
    let b = D3D11_BOX { left: 0, top: 0, front: 0, right: w, bottom: h, back: 1 };
    let dst = Tex::target(&g.dev, w, h, DXGI_FORMAT_B8G8R8A8_UNORM)?;
    let mf = m as f32;
    let pl = Placement {
        rect: [mf, mf, 640.0, 132.0],
        radius: metrics::RADIUS_PANEL,
        shadow_sigma: metrics::SHADOW_SIGMA,
        solid: None,
        origin: (0.0, 0.0),
        region: (w as f32, h as f32),
        frame: None,
    };
    // SAFETY: buffers match the texture sizes; staging texture mapped and unmapped.
    unsafe {
        g.ctx.UpdateSubresource(&src.tex, 0, Some(&b), px.as_ptr().cast(), w * 4, 0);
        if p.backend == Backend::Flat {
            gl.flat(&dst.rtv, (w, h), &p, pal, &pl, pal.flat_strength)?;
        } else {
            gl.prepare(w, h, p.blur_passes)?;
            gl.downsample(&src, 0.0, 0.0, &p)?;
            gl.accept_if_changed()?;
            gl.upsample(&p)?;
            gl.composite(&dst.rtv, (w, h), &p, pal, &pl, false)?;
        }
        let mut d = D3D11_TEXTURE2D_DESC::default();
        dst.tex.GetDesc(&mut d);
        d.BindFlags = 0;
        d.Usage = D3D11_USAGE_STAGING;
        d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut st = None;
        g.dev.CreateTexture2D(&d, None, Some(&mut st))?;
        let st = st.ok_or_else(Error::empty)?;
        g.ctx.CopyResource(&st, &dst.tex);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        g.ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let row = (map.pData as *const u8).add((y * map.RowPitch) as usize);
            data.extend_from_slice(std::slice::from_raw_parts(row, (w * 4) as usize));
        }
        g.ctx.Unmap(&st, 0);
        Ok(Shot { w, h, data })
    }
}
