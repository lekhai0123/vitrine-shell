//! Our own folder artwork: one shape, with a colour and a symbol per kind of folder.
use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;
use ui::{Canvas, Rgb, rect};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::*;
use windows::core::{GUID, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Plain,
    Overview,
    Home,
    Desktop,
    Downloads,
    Documents,
    Pictures,
    Music,
    Videos,
    Cloud,
    Programs,
    System,
    Users,
    Trash,
    Recent,
    Drive,
    Usb,
    Network,
    Optical,
}

impl Kind {
    /// Symbol (Segoe MDL2 Assets); empty for a plain folder.
    pub fn glyph(self) -> &'static str {
        match self {
            Self::Plain => "",
            Self::Overview => "\u{E80F}",
            Self::Home => "\u{E77B}",
            Self::Desktop => "\u{E7F4}",
            Self::Downloads => "\u{E896}",
            Self::Documents => "\u{E7C3}",
            Self::Pictures => "\u{E91B}",
            Self::Music => "\u{E8D6}",
            Self::Videos => "\u{E714}",
            Self::Cloud => "\u{E753}",
            Self::Programs => "\u{E71D}",
            Self::System => "\u{E713}",
            Self::Users => "\u{E716}",
            Self::Trash => "\u{E74D}",
            Self::Recent => "\u{E81C}",
            Self::Drive => "\u{EDA2}",
            Self::Usb => "\u{E88E}",
            Self::Network => "\u{E968}",
            Self::Optical => "\u{E958}",
        }
    }
    pub fn color(self) -> Rgb {
        match self {
            Self::Plain | Self::Home | Self::Overview => [0.20, 0.58, 0.96],
            Self::Desktop => [0.36, 0.45, 0.95],
            Self::Downloads => [0.13, 0.67, 0.52],
            Self::Documents => [0.24, 0.52, 0.90],
            Self::Pictures => [0.12, 0.62, 0.78],
            Self::Music => [0.93, 0.28, 0.45],
            Self::Videos => [0.60, 0.36, 0.90],
            Self::Cloud => [0.16, 0.56, 0.90],
            Self::Programs => [0.95, 0.58, 0.14],
            Self::System => [0.45, 0.49, 0.56],
            Self::Users => [0.28, 0.60, 0.72],
            Self::Trash | Self::Recent | Self::Drive | Self::Usb | Self::Network | Self::Optical => [0.42, 0.45, 0.51],
        }
    }
    pub fn is_drive(self) -> bool {
        matches!(self, Self::Drive | Self::Usb | Self::Network | Self::Optical)
    }
}

pub fn known(id: &GUID) -> Option<String> {
    // SAFETY: string freed with the COM allocator.
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast()));
        s
    }
}

/// Folders with a fixed meaning, in sidebar order.
pub const FOLDERS: [(Kind, GUID); 7] = [
    (Kind::Home, FOLDERID_Profile),
    (Kind::Desktop, FOLDERID_Desktop),
    (Kind::Downloads, FOLDERID_Downloads),
    (Kind::Documents, FOLDERID_Documents),
    (Kind::Pictures, FOLDERID_Pictures),
    (Kind::Music, FOLDERID_Music),
    (Kind::Videos, FOLDERID_Videos),
];

fn table() -> &'static HashMap<String, Kind> {
    static T: OnceLock<HashMap<String, Kind>> = OnceLock::new();
    T.get_or_init(|| {
        let more = [
            (Kind::Cloud, FOLDERID_SkyDrive),
            (Kind::Programs, FOLDERID_ProgramFiles),
            (Kind::Programs, FOLDERID_ProgramFilesX86),
            (Kind::Programs, FOLDERID_ProgramData),
            (Kind::System, FOLDERID_Windows),
            (Kind::Users, FOLDERID_UserProfiles),
        ];
        FOLDERS.iter().chain(more.iter()).filter_map(|(k, id)| Some((known(id)?.to_lowercase(), *k))).collect()
    })
}

pub fn kind(p: &Path) -> Kind {
    table().get(&p.to_string_lossy().to_lowercase()).copied().unwrap_or(Kind::Plain)
}

fn shade(c: Rgb, k: f32) -> Rgb {
    c.map(|x| if k > 0.0 { x + (1.0 - x) * k } else { x * (1.0 + k) })
}

/// Back plate with a tab, a sheet of paper, and a lighter front plate carrying the symbol.
pub fn folder(c: &mut Canvas, slot: u64, r: D2D_RECT_F, k: Kind, hidden: bool) -> Result<()> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let a = if hidden { 0.5 } else { 1.0 };
    let base = k.color();
    let rad = (w * 0.09).min(h * 0.14);
    c.rrect(rect(r.left, r.top, w * 0.44, h * 0.5), rad, shade(base, -0.12), a)?;
    c.rrect(rect(r.left, r.top + h * 0.11, w, h * 0.82), rad, shade(base, -0.12), a)?;
    if w > 30.0 {
        c.rrect(rect(r.left + w * 0.06, r.top + h * 0.17, w * 0.88, h * 0.5), rad * 0.5, [1.0; 3], 0.85 * a)?;
    }
    let front = rect(r.left, r.top + h * 0.25, w, h * 0.75);
    c.rrect(front, rad, shade(base, 0.26), a)?;
    c.rrect(rect(r.left + rad * 0.7, front.top, w - rad * 1.4, (h * 0.025).max(0.7)), 0.4, [1.0; 3], 0.6 * a)?;
    if !k.glyph().is_empty() {
        let share = if w > 30.0 { 0.40 } else { 0.50 };
        // Darker tone of the folder itself: reads as embossed, like a symbol pressed into the plate.
        c.glyph(slot, front, share, k.glyph(), shade(base, -0.42), 0.85 * a)?;
    }
    Ok(())
}

/// Symbol on a rounded coloured tile, for drives and places.
pub fn tile(c: &mut Canvas, slot: u64, r: D2D_RECT_F, k: Kind) -> Result<()> {
    c.tile(slot, r, k.glyph(), shade(k.color(), 0.22), shade(k.color(), -0.08))
}

/// Outlined window split into panes: widths as shares, with the filled ones marked.
pub fn panes(c: &Canvas, r: D2D_RECT_F, parts: &[(f32, bool)], ink: Rgb, a: f32) -> Result<()> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let t = 1.3;
    let mut x = r.left;
    for (i, (share, full)) in parts.iter().enumerate() {
        let pw = w * share - if i + 1 < parts.len() { 1.6 } else { 0.0 };
        if *full {
            c.rrect(rect(x, r.top, pw, h), 2.0, ink, a)?;
        } else {
            for q in [
                rect(x, r.top, pw, t),
                rect(x, r.bottom - t, pw, t),
                rect(x, r.top, t, h),
                rect(x + pw - t, r.top, t, h),
            ] {
                c.rrect(q, 0.6, ink, a)?;
            }
        }
        x += w * share;
    }
    let _ = h;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn system_folders_are_told_apart() {
        let p = std::path::PathBuf::from(known(&FOLDERID_Downloads).unwrap_or_default());
        assert_eq!(kind(&p), Kind::Downloads);
        assert_eq!(kind(Path::new("C:\\definitely\\not\\special")), Kind::Plain);
        let mut seen = std::collections::HashSet::new();
        for (k, _) in FOLDERS {
            assert!(!k.glyph().is_empty() && seen.insert(k.glyph()), "{k:?}");
        }
    }
}
