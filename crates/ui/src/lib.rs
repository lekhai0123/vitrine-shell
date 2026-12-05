//! Small drawing and theming helpers shared by the apps.
pub mod actions;
pub mod appearance;
pub mod chrome;
pub mod clip;
pub mod edit;
pub mod ime;
pub mod lang;
pub mod locale;
pub mod menu;
pub mod shell;
pub mod snip;
pub mod uia;

use platform_windows::registry::{self, HKCU};
use platform_windows::wide;
use std::collections::HashMap;
use theme::{Appearance, ColorMode, DARK, GlassParams, LIGHT, Palette, Preset, Role, metrics};
use windows::Win32::Foundation::{HWND, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_REMOTESESSION, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::{BOOL, Interface, PCWSTR, Result, w};

pub type Rgb = [f32; 3];

#[derive(Debug, Clone)]
pub struct Look {
    pub ap: Appearance,
    /// Content palette; glass surfaces use `on_glass`.
    pub palette: Palette,
    pub dark: bool,
    pub accent: Rgb,
    pub on_accent: Rgb,
    /// User disabled transparency or turned on high contrast.
    pub plain: bool,
    /// On battery, and allowed to save it.
    pub economical: bool,
    /// Shown through Remote Desktop.
    pub remote: bool,
}

impl Look {
    pub fn current() -> Self {
        const P: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
        let mut ap = appearance::load();
        // The remote picture is a capture: live glass would be missing from it. The setting itself stays.
        // SAFETY: plain query.
        let remote = unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0;
        ap.in_screenshots |= remote;
        lang::set(ap.language);
        let dark = match ap.mode {
            ColorMode::Auto => registry::dword(HKCU, P, "AppsUseLightTheme") == Some(0),
            ColorMode::Light => false,
            ColorMode::Dark => true,
        };
        let transparent = registry::dword(HKCU, P, "EnableTransparency") != Some(0);
        // ABGR.
        let a = registry::dword(HKCU, "Software\\Microsoft\\Windows\\DWM", "AccentColor").unwrap_or(0xFFD4_7800);
        let system = [a as u8, (a >> 8) as u8, (a >> 16) as u8];
        let mut accent = ap.accent.unwrap_or(system).map(|c| c as f32 / 255.0);
        // Mid-tone accents are darkened until white text reaches AA; light ones keep black text.
        while theme::luminance(accent) < 0.35 && theme::contrast(accent, [1.0; 3]) < 4.6 {
            accent = accent.map(|c| c * 0.97);
        }
        let white = theme::contrast(accent, [1.0; 3]) >= 4.5;
        Self {
            palette: if dark { DARK } else { LIGHT },
            dark,
            accent,
            on_accent: if white { [1.0; 3] } else { [0.0; 3] },
            plain: !transparent || high_contrast(),
            economical: ap.save_battery && on_battery(),
            remote,
            ap,
        }
    }

    pub fn params(&self, role: Role) -> GlassParams {
        let mut p = match (self.plain, self.economical) {
            (true, _) => GlassParams { in_screenshots: self.ap.in_screenshots, ..Preset::NoEffects.params() },
            (_, true) => self.ap.params(role).economical(),
            _ => self.ap.params(role),
        };

        if self.remote && p.backend == theme::Backend::Dda {
            p.backend = theme::Backend::Clear;
        }

        p
    }

    /// Palette for text on glass. Stable unless the user asked for it to follow the background.
    pub fn on_glass(&self, backdrop_dark: Option<bool>) -> Palette {
        match (self.ap.mode, backdrop_dark) {
            (ColorMode::Auto, Some(d)) if self.ap.adaptive => {
                if d {
                    DARK
                } else {
                    LIGHT
                }
            }
            _ => self.palette,
        }
    }
}

/// Dots per inch of the window's screen. `VITRINE_DPI` replaces it, to check layouts at scales this machine
/// does not have.
pub fn dpi(h: HWND) -> u32 {
    static TEST: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    let set = TEST.get_or_init(|| std::env::var("VITRINE_DPI").ok()?.parse().ok().filter(|d| (96..=480).contains(d)));
    // SAFETY: plain queries. Without a window (an installer's first question) the system's value applies;
    // 0 would make everything zero-sized.
    set.unwrap_or_else(|| match unsafe { GetDpiForWindow(h) } {
        0 => unsafe { GetDpiForSystem() }.max(96),
        d => d,
    })
}

fn on_battery() -> bool {
    let mut p = SYSTEM_POWER_STATUS::default();
    // SAFETY: out pointer. Desktops report mains power.
    unsafe { GetSystemPowerStatus(&mut p).is_ok() && p.ACLineStatus == 0 }
}

fn high_contrast() -> bool {
    let mut h = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    // SAFETY: sized struct.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            h.cbSize,
            Some((&raw mut h).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_ok() && h.dwFlags & HCF_HIGHCONTRASTON == HCF_HIGHCONTRASTON
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Font {
    Body,
    Small,
    Title,
    Search,
    Heading,
    /// Fixed width, for text file previews.
    Mono,
    /// Clock-sized numerals.
    Big,
    SmallBold,
    Glyph,
    /// Smaller toolbar glyph.
    Icon,
}

/// Text formats, created once and reused.
pub struct Text {
    f: IDWriteFactory,
    formats: HashMap<Font, IDWriteTextFormat>,
    /// Last layout per slot: shaping is the expensive part of a text frame.
    cache: HashMap<u64, (Font, String, f32, f32, IDWriteTextLayout)>,
}

impl Text {
    pub fn new() -> Result<Self> {
        // SAFETY: plain COM creation.
        let f: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        Ok(Self { f, formats: HashMap::new(), cache: HashMap::new() })
    }
    fn format(&mut self, k: Font) -> Result<IDWriteTextFormat> {
        if let Some(f) = self.formats.get(&k) {
            return Ok(f.clone());
        }
        let (name, size, weight) = match k {
            Font::Body => (metrics::FONT, 14.0, DWRITE_FONT_WEIGHT_NORMAL),
            Font::Small => (metrics::FONT, 12.0, DWRITE_FONT_WEIGHT_NORMAL),
            Font::Title => (metrics::FONT, 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            Font::Search => (metrics::FONT, 22.0, DWRITE_FONT_WEIGHT_NORMAL),
            Font::Mono => ("Consolas", 13.0, DWRITE_FONT_WEIGHT_NORMAL),
            Font::Big => (metrics::FONT, 30.0, DWRITE_FONT_WEIGHT_SEMI_LIGHT),
            Font::Heading => (metrics::FONT, 17.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            Font::SmallBold => (metrics::FONT, 12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            Font::Icon => ("Segoe MDL2 Assets", 15.0, DWRITE_FONT_WEIGHT_NORMAL),
            Font::Glyph => ("Segoe MDL2 Assets", 18.0, DWRITE_FONT_WEIGHT_NORMAL),
        };
        let n = wide(name);
        // SAFETY: strings outlive the calls.
        unsafe {
            let f = self.f.CreateTextFormat(
                PCWSTR(n.as_ptr()),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("vi-VN"),
            )?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            let sign = self.f.CreateEllipsisTrimmingSign(&f)?;
            let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
            if k != Font::Search {
                f.SetTrimming(&trim, &sign)?;
            }
            self.formats.insert(k, f.clone());
            Ok(f)
        }
    }
    /// `slot` identifies a place on screen; the layout is rebuilt only when its content changes.
    pub fn layout(&mut self, slot: u64, font: Font, s: &str, w: f32, h: f32) -> Result<IDWriteTextLayout> {
        if let Some((cf, t, cw, ch, l)) = self.cache.get(&slot)
            && (*cf, t.as_str(), *cw, *ch) == (font, s, w, h)
        {
            return Ok(l.clone());
        }
        let f = self.format(font)?;
        let t: Vec<u16> = s.encode_utf16().collect();
        // SAFETY: slice carries its length.
        let l = unsafe { self.f.CreateTextLayout(&t, &f, w.max(1.0), h.max(1.0))? };
        if self.cache.len() > 2048 {
            self.cache.clear();
        }
        self.cache.insert(slot, (font, s.into(), w, h, l.clone()));
        Ok(l)
    }
}

/// Drawing surface for one frame, in logical pixels.
pub struct Canvas<'a> {
    pub dc: &'a ID2D1DeviceContext,
    pub text: &'a mut Text,
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

impl Canvas<'_> {
    pub fn brush(&self, c: Rgb, a: f32) -> Result<ID2D1SolidColorBrush> {
        // SAFETY: called inside BeginDraw/EndDraw.
        unsafe { self.dc.CreateSolidColorBrush(&D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a }, None) }
    }
    pub fn rrect(&self, r: D2D_RECT_F, radius: f32, c: Rgb, a: f32) -> Result<()> {
        let b = self.brush(c, a)?;
        // SAFETY: as above.
        unsafe { self.dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }, &b) };
        Ok(())
    }
    pub fn measure(&mut self, slot: u64, font: Font, s: &str) -> Result<f32> {
        Self::measure_with(self.text, slot, font, s)
    }
    /// Width of a line of text, without a drawing in progress.
    pub fn measure_with(text: &mut Text, slot: u64, font: Font, s: &str) -> Result<f32> {
        let l = text.layout(slot, font, s, 2000.0, 30.0)?;
        let mut m = DWRITE_TEXT_METRICS::default();
        // SAFETY: out param.
        unsafe { l.GetMetrics(&mut m)? };
        Ok(m.width)
    }
    /// Rounded rectangle with a horizontal gradient.
    pub fn gradient(&self, r: D2D_RECT_F, radius: f32, stops: &[(f32, Rgb)]) -> Result<()> {
        let st: Vec<D2D1_GRADIENT_STOP> = stops
            .iter()
            .map(|(p, c)| D2D1_GRADIENT_STOP {
                position: *p,
                color: D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a: 1.0 },
            })
            .collect();
        // SAFETY: inside BeginDraw/EndDraw.
        unsafe {
            // The device context overloads this method; the render-target version is the simple one.
            let rt: ID2D1RenderTarget = self.dc.cast()?;
            let g = rt.CreateGradientStopCollection(&st, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
            let p = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: point(r.left, r.top),
                endPoint: point(r.right, r.top),
            };
            let b = self.dc.CreateLinearGradientBrush(&p, None, &g)?;
            self.dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }, &b);
        }
        Ok(())
    }
    /// App icon tile: vertical gradient, soft top light and a white glyph.
    pub fn tile(&mut self, slot: u64, r: D2D_RECT_F, glyph: &str, top: Rgb, bottom: Rgb) -> Result<()> {
        let side = r.right - r.left;
        let stop = |p: f32, c: Rgb| D2D1_GRADIENT_STOP {
            position: p,
            color: D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a: 1.0 },
        };
        // SAFETY: inside BeginDraw/EndDraw.
        unsafe {
            // The device context overloads this method; the render-target version is the simple one.
            let rt: ID2D1RenderTarget = self.dc.cast()?;
            let g = rt.CreateGradientStopCollection(
                &[stop(0.0, top), stop(1.0, bottom)],
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )?;
            let p = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: point(r.left, r.top),
                endPoint: point(r.left, r.bottom),
            };
            let b = self.dc.CreateLinearGradientBrush(&p, None, &g)?;
            let rr = D2D1_ROUNDED_RECT { rect: r, radiusX: side * 0.23, radiusY: side * 0.23 };
            self.dc.FillRoundedRectangle(&rr, &b);
            let edge = self.brush([1.0; 3], 0.35)?;
            self.dc.DrawRoundedRectangle(&rr, &edge, (side * 0.012).max(0.6), None);
        }
        self.glyph(slot, r, 0.52, glyph, [1.0; 3], 1.0)
    }
    /// One symbol centred in `r`, `share` of its width tall, scaled from a fixed layout so that resizing does
    /// not reshape text.
    pub fn glyph(&mut self, slot: u64, r: D2D_RECT_F, share: f32, glyph: &str, c: Rgb, a: f32) -> Result<()> {
        let side = r.right - r.left;
        let l = self.text.layout(slot, Font::Glyph, glyph, 100.0, 24.0)?;
        let mut m = DWRITE_TEXT_METRICS::default();
        // SAFETY: inside BeginDraw/EndDraw; transform restored.
        unsafe {
            l.GetMetrics(&mut m)?;
            let k = side * share / 18.0;
            let mut old = windows_numerics::Matrix3x2::identity();
            self.dc.GetTransform(&mut old);
            let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
            let t = windows_numerics::Matrix3x2 {
                M11: k,
                M12: 0.0,
                M21: 0.0,
                M22: k,
                M31: cx - m.width * k / 2.0,
                M32: cy - 12.0 * k,
            };
            self.dc.SetTransform(&(t * old));
            let w = self.brush(c, a)?;
            self.dc.DrawTextLayout(point(0.0, 0.0), &l, &w, D2D1_DRAW_TEXT_OPTIONS_NONE);
            self.dc.SetTransform(&old);
        }
        Ok(())
    }
    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: Rgb, a: f32) -> Result<()> {
        self.rrect(rect(x0, y0, (x1 - x0).max(1.0), (y1 - y0).max(1.0)), 0.0, c, a)
    }
    /// Centred text on as many lines as fit.
    pub fn wrapped(&mut self, slot: u64, font: Font, s: &str, r: D2D_RECT_F, c: Rgb) -> Result<()> {
        let l = self.text.layout(slot, font, s, r.right - r.left, r.bottom - r.top)?;
        let b = self.brush(c, 1.0)?;
        // SAFETY: the layout belongs to this slot; inside BeginDraw/EndDraw.
        unsafe {
            l.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            l.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
            self.dc.DrawTextLayout(point(r.left, r.top), &l, &b, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
        Ok(())
    }
    pub fn label(&mut self, slot: u64, font: Font, s: &str, r: D2D_RECT_F, c: Rgb) -> Result<IDWriteTextLayout> {
        let l = self.text.layout(slot, font, s, r.right - r.left, r.bottom - r.top)?;
        let b = self.brush(c, 1.0)?;
        // SAFETY: as above.
        unsafe {
            self.dc.DrawTextLayout(point(r.left, r.top), &l, &b, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT);
        }
        Ok(l)
    }
}

pub fn point(x: f32, y: f32) -> windows_numerics::Vector2 {
    windows_numerics::Vector2 { X: x, Y: y }
}

/// Creates a BGRA premultiplied bitmap usable by `dc`.
pub fn bitmap(dc: &ID2D1DeviceContext, px: &[u8], w: u32, h: u32) -> Result<ID2D1Bitmap1> {
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    assert!(px.len() >= (w * h * 4) as usize);
    let p = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    // SAFETY: length checked above.
    unsafe { dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(px.as_ptr().cast()), w * 4, &p) }
}

/// Virtual key and modifier state of a key message.
pub fn key(w: WPARAM) -> (u16, bool, bool, bool) {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    // SAFETY: no preconditions.
    let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
    (w.0 as u16, down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU))
}

/// X offset of byte position `at` inside a layout of `t`.
pub fn hit_x(l: &IDWriteTextLayout, t: &str, at: usize) -> Result<f32> {
    let pos = t[..at].encode_utf16().count() as u32;
    let (mut x, mut y, mut m) = (0.0, 0.0, DWRITE_HIT_TEST_METRICS::default());
    // SAFETY: out params.
    unsafe { l.HitTestTextPosition(pos, false, &mut x, &mut y, &mut m)? };
    Ok(x)
}

/// Byte index in the field's text under logical `x`, with the same scrolling as `field`.
pub fn caret_at(text: &mut Text, slot: u64, e: &edit::Edit, r: D2D_RECT_F, x: f32) -> Result<usize> {
    let h = r.bottom - r.top;
    let l = text.layout(slot, Font::Body, &e.text, 10_000.0, h)?;
    let caret = hit_x(&l, &e.text, e.caret)?;
    let scroll = (caret - (r.right - r.left - 4.0)).max(0.0);
    let (mut trailing, mut inside, mut m) = (BOOL(0), BOOL(0), DWRITE_HIT_TEST_METRICS::default());
    // SAFETY: out params.
    unsafe { l.HitTestPoint(x - (r.left - scroll), h / 2.0, &mut trailing, &mut inside, &mut m)? };
    let units = m.textPosition as usize + if trailing.as_bool() { m.length as usize } else { 0 };
    let mut n = 0;
    Ok(e.text
        .char_indices()
        .find(|(_, c)| {
            n += c.len_utf16();
            n > units
        })
        .map_or(e.text.len(), |(i, _)| i))
}

/// Single-line text field: selection, composition underline, caret, horizontal scroll.
pub fn field(c: &mut Canvas, slot: u64, e: &edit::Edit, r: D2D_RECT_F, fg: Rgb, accent: Rgb) -> Result<()> {
    let h = r.bottom - r.top;
    let l = c.text.layout(slot, Font::Body, &e.text, 10_000.0, h)?;
    let caret = hit_x(&l, &e.text, e.caret)?;
    let scroll = (caret - (r.right - r.left - 4.0)).max(0.0);
    let x0 = r.left - scroll;
    // SAFETY: inside BeginDraw/EndDraw; balanced clip.
    unsafe { c.dc.PushAxisAlignedClip(&r, D2D1_ANTIALIAS_MODE_ALIASED) };
    let draw = || -> Result<()> {
        let (a, b) = e.selection();
        if a != b {
            let (xa, xb) = (hit_x(&l, &e.text, a)?, hit_x(&l, &e.text, b)?);
            c.rrect(rect(x0 + xa, r.top + 4.0, xb - xa, h - 8.0), 2.0, accent, 0.35)?;
        }
        if let Some((a, b)) = e.composing() {
            let (xa, xb) = (hit_x(&l, &e.text, a)?, hit_x(&l, &e.text, b)?);
            c.rrect(rect(x0 + xa, r.bottom - 6.0, xb - xa, 1.0), 0.0, fg, 1.0)?;
        }
        let br = c.brush(fg, 1.0)?;
        // SAFETY: inside BeginDraw/EndDraw.
        unsafe { c.dc.DrawTextLayout(point(x0, r.top), &l, &br, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT) };
        c.rrect(rect(x0 + caret, r.top + 5.0, 1.5, h - 10.0), 0.0, accent, 1.0)
    };
    let out = draw();
    // SAFETY: balanced even after an error.
    unsafe { c.dc.PopAxisAlignedClip() };
    out
}

/// `field` with an opaque background, for editing over other content.
pub fn field_box(
    c: &mut Canvas,
    slot: u64,
    e: &edit::Edit,
    r: D2D_RECT_F,
    bg: Rgb,
    fg: Rgb,
    accent: Rgb,
) -> Result<()> {
    c.rrect(rect(r.left - 5.0, r.top + 1.0, r.right - r.left + 8.0, r.bottom - r.top - 2.0), 4.0, accent, 1.0)?;
    c.rrect(rect(r.left - 3.5, r.top + 2.5, r.right - r.left + 5.0, r.bottom - r.top - 5.0), 3.0, bg, 1.0)?;
    field(c, slot, e, r, fg, accent)
}

/// Glyph and gradient for our own executables.
pub fn own_icon(target: &str) -> Option<(&'static str, Rgb, Rgb)> {
    let t = target.to_lowercase();
    let name = t.rsplit('\\').next()?;
    Some(match name {
        "vitrine-explorer.exe" => ("\u{EC50}", [0.36, 0.78, 1.0], [0.0, 0.42, 0.95]),
        "launchpad.exe" => ("\u{E80A}", [0.62, 0.60, 1.0], [0.36, 0.28, 0.86]),
        "overview.exe" => ("\u{E7C4}", [0.45, 0.86, 0.80], [0.05, 0.55, 0.55]),
        "search.exe" => ("\u{E721}", [0.62, 0.64, 0.70], [0.30, 0.31, 0.36]),
        "settings.exe" => ("\u{E713}", [0.72, 0.74, 0.78], [0.40, 0.41, 0.45]),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn colour_follows_the_background_only_on_request() {
        let mut l = Look::current();
        for mode in [ColorMode::Auto, ColorMode::Light, ColorMode::Dark] {
            l.ap.mode = mode;
            l.ap.adaptive = false;
            for d in [None, Some(true), Some(false)] {
                assert_eq!(l.on_glass(d).text, l.palette.text);
            }
        }
        l.ap.adaptive = true;
        // An explicit choice wins over the background.
        assert_eq!(l.on_glass(Some(true)).text, l.on_glass(Some(false)).text);
        l.ap.mode = ColorMode::Auto;
        assert_ne!(l.on_glass(Some(true)).text, l.on_glass(Some(false)).text);
    }
}
