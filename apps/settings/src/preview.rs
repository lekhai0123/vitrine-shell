//! Sample of the material over light, coloured and dark content, drawn from the same numbers the apps use.
//! Live glass is approximated: what lies behind is shown softened, without refraction.
use theme::{Appearance, Backend, Preset, Role, srgb_to_linear};
use ui::chrome::Ink;
use ui::lang::t;
use ui::{Canvas, Font, Look, Rgb, rect};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::core::Result;

const SCENE: [(Rgb, Rgb); 3] =
    [([1.0, 1.0, 1.0], [0.25, 0.25, 0.28]), ([0.16, 0.48, 0.86], [0.93, 0.96, 1.0]), ([0.06, 0.06, 0.07], [0.86; 3])];

fn mix(a: Rgb, b: Rgb, k: f32) -> Rgb {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k)
}

/// Opacity and colour of the tint over content, for a role.
fn material(look: &Look, a: &Appearance, role: Role) -> (Rgb, f32, bool) {
    let p = if look.plain { Preset::NoEffects.params() } else { a.params(role) };
    match p.backend {
        Backend::Flat => (look.palette.tint, look.palette.flat_strength, false),
        Backend::Clear => (look.palette.clear, p.clear, false),
        // Live: linear-light tint plus the readability lift.
        _ => {
            let t = p.tint + (1.0 - p.tint) * p.legibility * 0.55;
            (look.palette.tint, srgb_share(t), true)
        }
    }
}

/// A share in linear light looks like a larger one to the eye.
fn srgb_share(t: f32) -> f32 {
    let l = srgb_to_linear(1.0) * t;
    if l <= 0.0031308 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 }
}

pub fn draw(c: &mut Canvas, ink: &Ink, look: &Look, a: &Appearance, r: D2D_RECT_F) -> Result<()> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let part = w / 3.0;
    // Content: three backgrounds with lines of "text".
    for (i, (bg, fg)) in SCENE.iter().enumerate() {
        let x = r.left + i as f32 * part;
        c.rrect(rect(x, r.top, part, h), if i == 1 { 0.0 } else { 14.0 }, *bg, 1.0)?;
        if i != 1 {
            let inner = if i == 0 { x + part - 14.0 } else { x };
            c.rrect(rect(inner, r.top, 14.0, h), 0.0, *bg, 1.0)?;
        }
        for k in 0..9 {
            let lw = part * [0.62, 0.48, 0.70, 0.40, 0.58, 0.66, 0.36, 0.60, 0.5][k];
            c.rrect(rect(x + 16.0, r.top + 14.0 + k as f32 * 15.0, lw, 4.0), 2.0, *fg, 0.75)?;
        }
    }
    let panel = rect(r.left + 44.0, r.top + 18.0, w - 88.0, 44.0);
    let dock = rect(r.left + 84.0, r.bottom - 68.0, w - 168.0, 54.0);
    for (s, role, slot) in [(panel, Role::Text, 8000u64), (dock, Role::Icons, 8010)] {
        let (tint, alpha, live) = material(look, a, role);
        let rad = a.radius.min((s.bottom - s.top) / 2.0);
        c.rrect(rect(s.left - 1.0, s.top + 2.0, s.right - s.left + 2.0, s.bottom - s.top), rad, [0.0; 3], 0.18)?;
        if live {
            // Softened content: the more blur, the wider the transitions.
            let soft = (0.03 + 0.30 * a.blur) / 2.0;
            let col = |k: usize| mix(mix(SCENE[k].0, SCENE[k].1, 0.16), tint, alpha);
            // Where the content changes, as a share of this surface.
            let at = |k: f32| (r.left + part * k - s.left) / (s.right - s.left);
            let stops = [
                ((at(1.0) - soft).max(0.0), col(0)),
                (at(1.0) + soft, col(1)),
                (at(2.0) - soft, col(1)),
                ((at(2.0) + soft).min(1.0), col(2)),
            ];
            c.gradient(s, rad, &stops)?;
        } else {
            c.rrect(s, rad, tint, alpha)?;
        }
        let rim = 0.35 * a.highlight;
        c.rrect(rect(s.left + rad * 0.6, s.top, s.right - s.left - rad * 1.2, 1.2), 0.6, [1.0; 3], rim)?;
        if role == Role::Text {
            let word = if live { t("Live glass") } else { t("Aa  Panel text") };
            let col = look.palette.text;
            c.label(slot, Font::Title, word, rect(s.left + 18.0, s.top, 200.0, s.bottom - s.top), col)?;
            let sub = if live { t("approximate") } else { t("Fixed") };
            let tw = c.measure(slot + 1, Font::Small, sub)?;
            let tr = rect(s.right - tw - 18.0, s.top, tw + 2.0, s.bottom - s.top);
            c.label(slot + 2, Font::Small, sub, tr, col)?;
        } else {
            let icons: [(&str, Rgb); 5] = [
                ("\u{EC50}", [0.0, 0.48, 0.97]),
                ("\u{E721}", [0.40, 0.41, 0.46]),
                ("\u{E80A}", [0.45, 0.38, 0.90]),
                ("\u{E713}", [0.50, 0.52, 0.56]),
                ("\u{E74D}", [0.35, 0.60, 0.80]),
            ];
            let total = icons.len() as f32 * 48.0 - 8.0;
            let x0 = (s.left + s.right - total) / 2.0;
            for (k, (g, col)) in icons.into_iter().enumerate() {
                let t = rect(x0 + k as f32 * 48.0, s.top + 7.0, 40.0, 40.0);
                c.tile(slot + 3 + k as u64, t, g, mix(col, [1.0; 3], 0.22), col)?;
            }
        }
    }
    let _ = ink;
    Ok(())
}
