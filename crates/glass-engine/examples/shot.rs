//! Writes every preset composited over the synthetic source as one BMP: cargo run --example shot -- out.bmp
mod common;
use theme::{DARK, LIGHT, Preset};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::env::args().nth(1).unwrap_or("shot.bmp".into());
    let mut rows: Vec<Vec<u8>> = vec![];
    let mut w = 0;
    let list = [
        (Preset::NoEffects, &LIGHT),
        (Preset::Balanced, &LIGHT),
        (Preset::Quality, &LIGHT),
        (Preset::Ultra, &LIGHT),
        (Preset::Ultra, &DARK),
    ];
    for (p, pal) in list {
        let s = common::render(p.params(), pal)?;
        let bg = common::source(s.w, s.h);
        w = s.w;
        for y in 0..s.h {
            let mut r = vec![];
            for x in 0..s.w {
                let c = s.px(x, y);
                let b = bg[(y * s.w + x) as usize].to_le_bytes();
                for k in 0..3 {
                    r.push((c[k] as u32 + b[k] as u32 * (255 - c[3] as u32) / 255).min(255) as u8);
                }
                r.push(255);
            }
            rows.push(r);
        }
    }
    let h = rows.len() as i32;
    let size = w * h as u32 * 4;
    let mut f = b"BM".to_vec();
    f.extend((54 + size).to_le_bytes());
    f.extend([0; 4]);
    f.extend(54u32.to_le_bytes());
    f.extend(40u32.to_le_bytes());
    f.extend(w.to_le_bytes());
    f.extend((-h).to_le_bytes());
    f.extend(1u16.to_le_bytes());
    f.extend(32u16.to_le_bytes());
    f.extend([0; 24]);
    rows.iter().for_each(|r| f.extend(r));
    std::fs::write(out, f)?;
    Ok(())
}
