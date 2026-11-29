//! Shared design tokens and graphics presets. Plain data: no Windows dependency.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
    NoEffects,
    Performance,
    Balanced,
    Quality,
    Ultra,
}

/// Where the background comes from, best first. WGC is absent on purpose: on build 19044 its
/// yellow border cannot be disabled (reports/compatibility-matrix.json).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    /// DXGI Desktop Duplication, own windows excluded from capture.
    Dda,
    /// Cached wallpaper texture ("Glass Lite").
    Wallpaper,
    /// Tinted material without background source.
    Flat,
}

impl Backend {
    /// Next safer backend.
    pub fn downgrade(self) -> Option<Self> {
        match self {
            Self::Dda => Some(Self::Wallpaper),
            Self::Wallpaper => Some(Self::Flat),
            Self::Flat => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlassParams {
    pub backend: Backend,
    /// Dual-Kawase halvings; the blurred texture is 1/2 per axis after the final upsample chain.
    pub blur_passes: usize,
    pub blur_offset: f32,
    /// Capture rate cap. Independent of the UI frame rate.
    pub background_fps: u32,
    pub refraction_px: f32,
    pub edge_px: f32,
    pub chroma_px: f32,
    pub highlight: f32,
    pub noise: f32,
    pub saturation: f32,
}

impl Preset {
    pub const ALL: [Self; 5] = [Self::NoEffects, Self::Performance, Self::Balanced, Self::Quality, Self::Ultra];

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| format!("{p:?}").eq_ignore_ascii_case(s))
    }

    pub fn params(self) -> GlassParams {
        let base = GlassParams {
            backend: Backend::Dda,
            blur_passes: 3,
            blur_offset: 1.0,
            background_fps: 30,
            refraction_px: 10.0,
            edge_px: 16.0,
            chroma_px: 0.0,
            highlight: 0.35,
            noise: 0.012,
            saturation: 1.3,
        };
        match self {
            Self::NoEffects => GlassParams { backend: Backend::Flat, highlight: 0.0, noise: 0.0, ..base },
            Self::Performance => {
                GlassParams { backend: Backend::Wallpaper, refraction_px: 0.0, highlight: 0.25, ..base }
            }
            Self::Balanced => base,
            Self::Quality => GlassParams {
                blur_passes: 3,
                background_fps: 60,
                refraction_px: 22.0,
                edge_px: 22.0,
                highlight: 0.45,
                ..base
            },
            Self::Ultra => GlassParams {
                blur_passes: 2,
                background_fps: 60,
                refraction_px: 44.0,
                edge_px: 30.0,
                chroma_px: 3.0,
                highlight: 0.55,
                ..base
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// sRGB, 0..1.
    pub tint: [f32; 3],
    pub tint_strength: f32,
    /// Tint strength used when there is no blurred background: text must stay legible.
    pub flat_strength: f32,
    pub text: [f32; 3],
    pub shadow: f32,
}

pub const LIGHT: Palette = Palette {
    tint: [0.97, 0.97, 0.98],
    tint_strength: 0.55,
    flat_strength: 0.94,
    text: [0.08, 0.08, 0.1],
    shadow: 0.28,
};
pub const DARK: Palette = Palette {
    tint: [0.10, 0.10, 0.12],
    tint_strength: 0.55,
    flat_strength: 0.92,
    text: [0.96, 0.96, 0.98],
    shadow: 0.45,
};

pub mod metrics {
    pub const RADIUS_PANEL: f32 = 24.0;
    pub const RADIUS_CONTROL: f32 = 10.0;
    pub const SPACE: [f32; 6] = [4.0, 8.0, 12.0, 16.0, 24.0, 32.0];
    pub const SHADOW_SIGMA: f32 = 14.0;
    /// Transparent border around a panel that holds its shadow.
    pub const SHADOW_MARGIN: i32 = 40;
    pub const FONT: &str = "Segoe UI";
}

pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

pub fn luminance(c: [f32; 3]) -> f32 {
    0.2126 * srgb_to_linear(c[0]) + 0.7152 * srgb_to_linear(c[1]) + 0.0722 * srgb_to_linear(c[2])
}

impl Palette {
    /// Body luminance bound for 5:1 text contrast (AA is 4.5; the rest absorbs noise and rounding).
    /// Positive: ceiling for light text. Negative: floor for dark text.
    pub fn luminance_limit(&self) -> f32 {
        let l = luminance(self.text);
        if l > 0.5 { (l + 0.05) / 5.0 - 0.05 } else { -((l + 0.05) * 5.0 - 0.05) }
    }
}

/// WCAG contrast ratio of two sRGB colors.
pub fn contrast(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// Critically damped-ish spring; unconditionally stable closed form, so any dt is safe.
#[derive(Debug, Clone, Copy)]
pub struct Spring {
    pub x: f32,
    pub v: f32,
    pub target: f32,
    pub omega: f32,
}
impl Spring {
    pub fn new(x: f32, omega: f32) -> Self {
        Self { x, v: 0.0, target: x, omega }
    }
    pub fn step(&mut self, dt: f32) {
        let (e, w) = (self.x - self.target, self.omega);
        let decay = (-w * dt).exp();
        let k = self.v + w * e;
        self.x = self.target + (e + k * dt) * decay;
        self.v = (self.v - w * k * dt) * decay;
    }
    pub fn settled(&self) -> bool {
        (self.x - self.target).abs() < 0.05 && self.v.abs() < 0.5
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn luminance_limit_leaves_readable_text() {
        for p in [LIGHT, DARK] {
            let (l, t) = (p.luminance_limit().abs(), luminance(p.text));
            let c = (l.max(t) + 0.05) / (l.min(t) + 0.05);
            assert!((4.5..5.1).contains(&c), "{c}");
        }
    }
    #[test]
    fn spring_converges_for_any_step() {
        for dt in [0.001, 0.016, 0.5, 5.0] {
            let mut s = Spring::new(0.0, 18.0);
            s.target = 100.0;
            let mut t = 0.0;
            while t < 10.0 {
                s.step(dt);
                assert!(s.x.is_finite());
                t += dt;
            }
            assert!(s.settled(), "dt {dt}: {s:?}");
        }
    }
    #[test]
    fn downgrade_terminates() {
        assert_eq!(Backend::Dda.downgrade().and_then(Backend::downgrade).and_then(Backend::downgrade), None);
    }
}
