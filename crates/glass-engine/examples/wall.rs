//! Design preview: glass over the current desktop wallpaper, composited offscreen into one BMP.
//! cargo run --example wall -- out.bmp [clarity blur refraction]
use glass_engine::{Glass, Gpu, Placement, Tex, wallpaper};
use theme::{Appearance, DARK, LIGHT, Preset, Role};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::core::{Error, Result};

const W: u32 = 1920;
const H: u32 = 1080;

fn read(g: &Gpu, t: &ID3D11Texture2D) -> Result<Vec<u8>> {
    // SAFETY: staging copy mapped and unmapped.
    unsafe {
        let mut d = D3D11_TEXTURE2D_DESC::default();
        t.GetDesc(&mut d);
        d.BindFlags = 0;
        d.MiscFlags = 0;
        d.Usage = D3D11_USAGE_STAGING;
        d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut st = None;
        g.dev.CreateTexture2D(&d, None, Some(&mut st))?;
        let st = st.ok_or_else(Error::empty)?;
        g.ctx.CopyResource(&st, t);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        g.ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        let mut v = vec![];
        for y in 0..d.Height {
            let row = (m.pData as *const u8).add((y * m.RowPitch) as usize);
            v.extend_from_slice(std::slice::from_raw_parts(row, (d.Width * 4) as usize));
        }
        g.ctx.Unmap(&st, 0);
        Ok(v)
    }
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    // SAFETY: process-lifetime apartment.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let a: Vec<String> = std::env::args().collect();
    let f = |i: usize, d: f32| a.get(i).and_then(|s| s.parse().ok()).unwrap_or(d);
    let d = Appearance::default();
    let ap = Appearance { clarity: f(2, d.clarity), blur: f(3, d.blur), refraction: f(4, d.refraction), ..d };
    let g = Gpu::new()?;
    let wall = wallpaper::load(&g, W, H)?;
    let mut img = read(&g, &wall.tex)?;
    let dst = Tex::target(&g.dev, W, H, DXGI_FORMAT_B8G8R8A8_UNORM)?;
    // x, y, w, h, radius, role, dark, preset
    let items = [
        ([560.0, 960.0, 800.0, 76.0], 26.0, Role::Icons, false, Preset::Quality),
        ([620.0, 200.0, 680.0, 64.0], 32.0, Role::Text, true, Preset::Balanced),
        ([620.0, 320.0, 680.0, 360.0], 28.0, Role::Text, true, Preset::Quality),
        ([1380.0, 320.0, 300.0, 300.0], 40.0, Role::Icons, false, Preset::Ultra),
        ([240.0, 320.0, 300.0, 300.0], 40.0, Role::Text, false, Preset::Balanced),
    ];
    for (rect, radius, role, dark, preset) in items {
        let p = Appearance { preset, ..ap.clone() }.params(role);
        let pal = if dark { DARK } else { LIGHT };
        let mut gl = Glass::new(&g)?;
        gl.prepare(W, H, p.blur_passes)?;
        gl.downsample(&wall, 0.0, 0.0, &p)?;
        gl.accept_if_changed()?;
        gl.upsample(&p)?;
        let pl = Placement {
            rect,
            radius,
            shadow_sigma: 14.0,
            solid: None,
            origin: (0.0, 0.0),
            region: (W as f32, H as f32),
            frame: None,
        };
        gl.composite(&dst.rtv, (W, H), &p, &pal, &pl, false)?;
        for (b, o) in read(&g, &dst.tex)?.chunks(4).zip(img.chunks_mut(4)) {
            for k in 0..3 {
                o[k] = (b[k] as u32 + o[k] as u32 * (255 - b[3] as u32) / 255).min(255) as u8;
            }
        }
    }
    let size = W * H * 4;
    let mut out = b"BM".to_vec();
    out.extend((54 + size).to_le_bytes());
    out.extend([0; 4]);
    out.extend(54u32.to_le_bytes());
    out.extend(40u32.to_le_bytes());
    out.extend(W.to_le_bytes());
    out.extend((-(H as i32)).to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(32u16.to_le_bytes());
    out.extend([0; 24]);
    out.extend(img);
    std::fs::write(a.get(1).map(String::as_str).unwrap_or("wall.bmp"), out)?;
    Ok(())
}
