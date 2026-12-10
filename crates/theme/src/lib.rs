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
    /// Cached wallpaper texture ("Glass Lite"), for surfaces that only ever lie on the desktop.
    Wallpaper,
    /// Per-pixel transparency composed by DWM: always current, visible in screenshots, no blur or refraction.
    Clear,
    /// Tinted material without background source.
    Flat,
}

impl Backend {
    /// Next safer backend.
    pub fn downgrade(self) -> Option<Self> {
        match self {
            // Not the wallpaper: over an application it would show the wrong picture.
            Self::Dda => Some(Self::Clear),
            Self::Wallpaper | Self::Clear => Some(Self::Flat),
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
    /// Share of palette tint over the glass: 0 is clear.
    pub tint: f32,
    /// 0 = clear lens, 1 = fully blurred background.
    pub frost: f32,
    /// Opacity of the tint where no background is rendered (`Clear`, and before the first captured frame).
    pub clear: f32,
    /// How strictly body luminance is held where text stays readable (1 = WCAG AA everywhere).
    pub legibility: f32,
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
            // Caps, rounded to whole refreshes of the display: 60 Hz stays 60, 144 stays 144, 240 becomes 120.
            background_fps: 120,
            refraction_px: 26.0,
            edge_px: 20.0,
            chroma_px: 0.0,
            highlight: 0.6,
            noise: 0.008,
            saturation: 1.25,
            tint: 0.04,
            frost: 0.85,
            clear: 0.4,
            legibility: 1.0,
        };
        match self {
            Self::NoEffects => GlassParams { backend: Backend::Flat, highlight: 0.0, noise: 0.0, ..base },
            Self::Performance => GlassParams { backend: Backend::Clear, refraction_px: 0.0, highlight: 0.4, ..base },
            Self::Balanced => base,
            Self::Quality => GlassParams {
                blur_passes: 3,
                background_fps: 240,
                refraction_px: 40.0,
                edge_px: 26.0,
                highlight: 0.7,
                ..base
            },
            Self::Ultra => GlassParams {
                blur_passes: 2,
                background_fps: 240,
                refraction_px: 54.0,
                edge_px: 32.0,
                chroma_px: 5.0,
                highlight: 0.8,
                ..base
            },
        }
    }
}

/// What a surface is for decides how clear it may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Icons only (dock): as clear as the user wants.
    Icons,
    /// Text on glass (search, menu bar): clarity is bounded by readability.
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorMode {
    Auto,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Auto,
    English,
    Vietnamese,
    Russian,
}

impl Language {
    pub const ALL: [Self; 4] = [Self::Auto, Self::English, Self::Vietnamese, Self::Russian];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::English => "English",
            Self::Vietnamese => "Tiếng Việt",
            Self::Russian => "Русский",
        }
    }

    pub const LABELS: [&'static str; Self::ALL.len()] = {
        let mut labels = [""; Self::ALL.len()];
        let mut i = 0;

        while i < Self::ALL.len() {
            labels[i] = Self::ALL[i].label();
            i += 1;
        }

        labels
    };
}

/// How the dock looks: a floating shelf of icons, or a bar along the whole bottom edge (like the Windows taskbar).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DockStyle {
    #[default]
    Floating,
    Fixed,
}

/// Where the menu bar's contents are: a bar along the top, or the bottom corners next to the dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BarPlace {
    #[default]
    Top,
    Integrated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Bottom,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Hide {
    Never,
    /// Slides away while a window overlaps it.
    Smart,
    Always,
}

/// What a screen corner does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Corner {
    #[default]
    None,
    Overview,
    AppWindows,
    Launchpad,
    Search,
    Desktop,
    Lock,
}

impl Corner {
    pub const ALL: [Self; 7] =
        [Self::None, Self::Overview, Self::AppWindows, Self::Launchpad, Self::Search, Self::Desktop, Self::Lock];
}

/// Everything the user can customise, shared by all apps through appearance.json.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub mode: ColorMode,
    pub language: Language,
    /// Every surface switches between light and dark with what is behind it. Off: one stable look.
    pub adaptive: bool,
    pub preset: Preset,
    /// 0 = tinted, 1 = clear.
    pub clarity: f32,
    pub blur: f32,
    pub refraction: f32,
    pub dispersion: f32,
    pub highlight: f32,
    /// Extra readability for text surfaces, 0..1.
    pub legibility: f32,
    pub radius: f32,
    /// sRGB; `None` follows Windows.
    pub accent: Option<[u8; 3]>,
    pub dock_size: f32,
    pub dock_zoom: f32,
    pub dock_edge: Edge,
    pub dock_hide: Hide,
    pub dock_running: bool,
    /// Recycle Bin at the end of the dock.
    pub dock_trash: bool,
    /// Icons bounce while an app starts.
    pub dock_bounce: bool,
    /// Keep maximised windows off a dock that never hides.
    pub dock_reserve: bool,
    /// The hiding to go back to when the dock is unlocked (locked = never hides).
    pub dock_unlocked_hide: Hide,
    pub dock_style: DockStyle,
    pub bar_place: BarPlace,
    /// Vitrine's Files opens folders, drives, Win+E and This PC (see ui::default_files). Off unless asked for.
    pub default_files: bool,
    /// Wallpaper instead of live glass, so the surfaces appear in screenshots.
    pub in_screenshots: bool,
    /// Hide the Windows taskbar while the dock runs.
    pub replace_taskbar: bool,
    /// Notification icons of other programs in the menu bar (experimental).
    pub tray_icons: bool,
    /// Row of most used apps in Launchpad.
    pub launchpad_frequent: bool,
    /// Cheaper live glass while running on battery.
    pub save_battery: bool,
    /// Top left, top right, bottom left, bottom right.
    pub corners: [Corner; 4],
    pub shortcuts: bool,
    pub bar_reserve: bool,
    pub bar_seconds: bool,
    pub bar_system: bool,
    /// CPU, memory and disk in the Today panel.
    pub today_system: bool,
    /// How much one notch of the mouse wheel turns volume or brightness, 0.01 to 0.1.
    pub wheel_step: f32,
    /// The Windows key on its own opens Launchpad instead of Start.
    pub win_launchpad: bool,
    /// Daily check for a new release; None until the user was asked.
    pub update_check: Option<bool>,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            mode: ColorMode::Auto,
            language: Language::Auto,
            adaptive: false,
            preset: Preset::Balanced,
            clarity: 0.85,
            blur: 1.0,
            refraction: 0.6,
            dispersion: 0.25,
            highlight: 0.6,
            legibility: 0.6,
            radius: 26.0,
            accent: None,
            dock_size: 52.0,
            dock_zoom: 1.6,
            dock_edge: Edge::Bottom,
            dock_hide: Hide::Smart,
            dock_running: true,
            dock_trash: true,
            dock_bounce: true,
            dock_reserve: false,
            dock_unlocked_hide: Hide::Smart,
            dock_style: DockStyle::Floating,
            bar_place: BarPlace::Top,
            default_files: false,
            // Live glass by default; the fixed look ("Visible when sharing" in the Vitrine menu, or Settings) is for screen sharing.
            in_screenshots: false,
            replace_taskbar: false,
            save_battery: true,
            launchpad_frequent: true,
            tray_icons: false,
            corners: [Corner::None; 4],
            shortcuts: true,
            bar_reserve: true,
            bar_seconds: false,
            bar_system: false,
            today_system: true,
            wheel_step: 0.04,
            win_launchpad: false,
            update_check: None,
        }
    }
}

impl GlassParams {
    /// Same look, less work: the background follows at 24 fps at most, and the colour fringes' extra samples go.
    pub fn economical(self) -> Self {
        Self { background_fps: self.background_fps.min(24), chroma_px: 0.0, ..self }
    }
}

impl Appearance {
    /// Locked: the dock stays in sight and never hides. The fixed bar always is.
    pub fn dock_locked(&self) -> bool {
        self.dock_hide == Hide::Never || self.dock_fixed()
    }
    /// The dock is a bar along the whole bottom edge: centred icons, always in sight, screen space kept for it.
    pub fn dock_fixed(&self) -> bool {
        self.dock_style == DockStyle::Fixed
    }
    /// Icon size on the fixed bar: as low as the Windows taskbar, following the size setting within that.
    pub fn fixed_bar_icon(&self) -> f32 {
        (self.dock_size * 0.62).clamp(24.0, 40.0)
    }
    /// Height of the fixed bar, logical; the integrated menu bar matches it.
    pub fn fixed_bar_height(&self) -> f32 {
        self.fixed_bar_icon() + 16.0
    }
    /// The menu bar's contents sit in the bottom corners instead of a bar along the top.
    pub fn bar_integrated(&self) -> bool {
        self.bar_place == BarPlace::Integrated
    }
    /// Locks the dock, or unlocks it back to the hiding it had.
    pub fn lock_dock(&mut self, on: bool) {
        if on == self.dock_locked() {
            return;
        }
        if on {
            self.dock_unlocked_hide = self.dock_hide;
            self.dock_hide = Hide::Never;
        } else {
            self.dock_hide = if self.dock_unlocked_hide == Hide::Never { Hide::Smart } else { self.dock_unlocked_hide };
        }
    }
    /// Brings hand-edited or damaged values into range.
    pub fn sanitized(mut self) -> Self {
        let fix = |v: &mut f32, lo: f32, hi: f32, d: f32| *v = if v.is_finite() { v.clamp(lo, hi) } else { d };
        let d = Self::default();
        fix(&mut self.clarity, 0.0, 1.0, d.clarity);
        fix(&mut self.blur, 0.0, 1.0, d.blur);
        fix(&mut self.refraction, 0.0, 1.0, d.refraction);
        fix(&mut self.dispersion, 0.0, 1.0, d.dispersion);
        fix(&mut self.highlight, 0.0, 1.0, d.highlight);
        fix(&mut self.legibility, 0.0, 1.0, d.legibility);
        fix(&mut self.radius, 0.0, 40.0, d.radius);
        fix(&mut self.dock_size, 32.0, 96.0, d.dock_size);
        fix(&mut self.dock_zoom, 1.0, 2.2, d.dock_zoom);
        fix(&mut self.wheel_step, 0.01, 0.1, d.wheel_step);
        self
    }

    pub fn params(&self, role: Role) -> GlassParams {
        let p = self.preset.params();
        if p.backend == Backend::Flat {
            return p;
        }
        let performance = self.preset == Preset::Performance;
        GlassParams {
            backend: if self.in_screenshots && p.backend == Backend::Dda { Backend::Clear } else { p.backend },
            // Linear-light mixing makes even 10 % white look milky, hence the square.
            tint: 0.02 + 0.62 * (1.0 - self.clarity).powi(2),
            // Without blur, text needs more body than icons do.
            clear: match role {
                Role::Icons => 0.77 + (1.0 - self.clarity),
                Role::Text => 0.80 + (1.0 - self.clarity) + 0.15 * (self.legibility - 0.6),
            }
            .clamp(0.2, 0.98),
            frost: if self.blur < 0.02 { 0.0 } else { 0.35 + 0.65 * self.blur },
            blur_passes: 1 + (self.blur * 3.0).round() as usize,
            refraction_px: if performance { 0.0 } else { 80.0 * self.refraction },
            edge_px: 14.0 + 24.0 * self.refraction,
            // Dispersion needs a second and third sample per pixel: Quality and above only.
            chroma_px: if matches!(self.preset, Preset::Quality | Preset::Ultra) {
                12.0 * self.dispersion
            } else {
                0.0
            },
            highlight: 1.2 * self.highlight,
            legibility: match role {
                Role::Icons => 0.0,
                Role::Text => self.legibility,
            },
            ..p
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// sRGB, 0..1.
    pub tint: [f32; 3],
    /// Tint of `Backend::Clear`. Chosen with its high opacity so a surface looks nearly the same on black and
    /// on white.
    pub clear: [f32; 3],
    /// Tint strength used when there is no blurred background: text must stay legible.
    pub flat_strength: f32,
    pub text: [f32; 3],
    pub shadow: f32,
}

pub const LIGHT: Palette = Palette {
    tint: [0.97, 0.97, 0.98],
    clear: [0.85, 0.85, 0.86],
    flat_strength: 0.94,
    text: [0.08, 0.08, 0.1],
    shadow: 0.28,
};
pub const DARK: Palette = Palette {
    tint: [0.10, 0.10, 0.12],
    clear: [0.13, 0.13, 0.15],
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
    fn appearance_is_robust() {
        let a: Appearance = serde_json::from_str("{\"clarity\": 7, \"dock_zoom\": -3, \"preset\": \"ultra\"}").unwrap();
        let a = a.sanitized();
        assert_eq!((a.clarity, a.dock_zoom, a.preset), (1.0, 1.0, Preset::Ultra));
        assert_eq!(serde_json::from_str::<Appearance>("{}").unwrap(), Appearance::default());
        let round: Appearance = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        assert_eq!(round, a);
        let d = Appearance::default();
        assert_eq!(d.params(Role::Icons).legibility, 0.0);
        assert!(d.params(Role::Icons).tint < 0.2, "default glass must be clear");
        assert_eq!(Appearance { preset: Preset::NoEffects, ..d }.params(Role::Text).backend, Backend::Flat);
    }
    #[test]
    fn locking_the_dock_remembers_its_hiding() {
        let mut a = Appearance { dock_hide: Hide::Always, ..Appearance::default() };
        a.lock_dock(true);
        assert!(a.dock_locked() && a.dock_hide == Hide::Never);
        a.lock_dock(false);
        assert_eq!(a.dock_hide, Hide::Always);
        // Never hiding to begin with: unlocking gives the usual hiding.
        let mut b = Appearance { dock_hide: Hide::Never, dock_unlocked_hide: Hide::Never, ..Appearance::default() };
        b.lock_dock(false);
        assert_eq!(b.dock_hide, Hide::Smart);
    }
    #[test]
    fn appearing_in_screenshots_keeps_the_colours() {
        let a = Appearance { in_screenshots: false, ..Appearance::default() };
        let b = Appearance { in_screenshots: true, ..a.clone() };
        for r in [Role::Icons, Role::Text] {
            let (x, y) = (a.params(r), b.params(r));
            assert_eq!((x.backend, y.backend), (Backend::Dda, Backend::Clear));
            assert_eq!(GlassParams { backend: x.backend, ..y }, x);
        }
    }
    #[test]
    fn clear_panels_look_alike_on_any_background() {
        let a = Appearance::default().params(Role::Text).clear;
        for p in [LIGHT, DARK] {
            let on = |bg: f32| p.clear[0] * a + bg * (1.0 - a);
            assert!(on(1.0) - on(0.0) < 0.06, "{} .. {}", on(0.0), on(1.0));
            // Text stays readable on both extremes.
            for bg in [0.0, 1.0] {
                assert!(contrast([on(bg); 3], p.text) > 4.5, "{}", contrast([on(bg); 3], p.text));
            }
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
        assert_eq!(Backend::Dda.downgrade(), Some(Backend::Clear));
    }
}
