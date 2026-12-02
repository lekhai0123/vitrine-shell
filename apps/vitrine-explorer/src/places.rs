//! What the sidebar and the overview page show, gathered off the UI thread, plus the remembered layout.
use crate::icons::{self, Kind};
use platform_windows::{ComApartment, wide};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use ui::lang::t;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoTaskMemFree, IPersistFile, STGM_READ};
use windows::Win32::UI::Shell::*;
use windows::core::{HSTRING, Interface, PCWSTR, Result, w};

/// Pseudo path of the overview page. Never reaches the file system.
pub const OVERVIEW: &str = "vitrine:overview";
pub const TRASH: &str = "shell:RecycleBinFolder";

pub fn is_overview(p: &Path) -> bool {
    p.as_os_str() == OVERVIEW
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Top,
    Favorites,
    Locations,
}

impl Section {
    pub fn name(self) -> &'static str {
        match self {
            Self::Top => "",
            Self::Favorites => "Favorites",
            Self::Locations => "Locations",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Place {
    pub label: String,
    pub path: PathBuf,
    pub kind: Kind,
    pub section: Section,
    /// (free, total) bytes of a drive.
    pub space: Option<(u64, u64)>,
    pub file_system: String,
}

#[derive(Debug, Clone)]
pub struct Recent {
    pub path: PathBuf,
    /// FILETIME ticks of the last use.
    pub used: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Data {
    pub places: Vec<Place>,
    pub recent: Vec<Recent>,
}

impl Data {
    pub fn drives(&self) -> impl Iterator<Item = &Place> {
        self.places.iter().filter(|p| p.kind.is_drive())
    }
}

fn place(label: &str, path: impl Into<PathBuf>, kind: Kind, section: Section) -> Place {
    Place { label: label.into(), path: path.into(), kind, section, space: None, file_system: String::new() }
}

/// Results of a search everywhere live under this pseudo path.
pub const SEARCH: &str = "::search::";
pub fn is_search(p: &Path) -> bool {
    p.to_string_lossy().starts_with(SEARCH)
}

pub fn gather() -> Data {
    let Ok(_com) = ComApartment::new(COINIT_APARTMENTTHREADED) else { return Data::default() };
    let mut v = vec![place(t("Overview"), OVERVIEW, Kind::Overview, Section::Top)];
    if let Some(a) = std::env::var_os("APPDATA") {
        let p = PathBuf::from(a).join("Microsoft\\Windows\\Recent");
        v.push(place(t("Recent"), p, Kind::Recent, Section::Top));
    }
    for (k, id) in &icons::FOLDERS {
        if let Some(p) = icons::known(id).map(PathBuf::from).filter(|p| p.is_dir()) {
            v.push(place(ui::lang::own(&format!("{k:?}")), p, *k, Section::Favorites));
        }
    }
    for p in quick_access().unwrap_or_default().into_iter().take(12) {
        if v.iter().any(|x| same(&x.path, &p)) {
            continue;
        }
        let label = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string());
        v.push(place(&label, p.clone(), icons::kind(&p), Section::Favorites));
    }
    if let Some(p) = std::env::var_os("OneDrive").map(PathBuf::from).filter(|p| p.is_dir())
        && !v.iter().any(|x| same(&x.path, &p))
    {
        v.push(place("OneDrive", p, Kind::Cloud, Section::Locations));
    }
    v.extend(drives());
    v.push(place(t("Recycle Bin"), TRASH, Kind::Trash, Section::Locations));
    Data { places: v, recent: recent(12) }
}

fn same(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

fn drives() -> Vec<Place> {
    let mut out = vec![];
    // SAFETY: bitmask query and NUL-terminated root paths.
    unsafe {
        let mask = GetLogicalDrives();
        for i in 0..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let root = format!("{}:\\", (b'A' + i as u8) as char);
            let z = wide(&root);
            let kind = match GetDriveTypeW(PCWSTR(z.as_ptr())) {
                2 => Kind::Usb,
                4 => Kind::Network,
                5 => Kind::Optical,
                _ => Kind::Drive,
            };
            let (mut name, mut fs) = ([0u16; 64], [0u16; 32]);
            let (mut free, mut total) = (0u64, 0u64);
            let mut space = None;
            // Network drives may block for a long time; they show without details.
            if kind != Kind::Network {
                let z = PCWSTR(z.as_ptr());
                let _ = GetVolumeInformationW(z, Some(&mut name), None, None, None, Some(&mut fs));
                if GetDiskFreeSpaceExW(z, None, Some(&mut total), Some(&mut free)).is_ok() && total > 0 {
                    space = Some((free, total));
                }
            }
            let l = platform_windows::from_wide(&name);
            let label = match (l.is_empty(), kind) {
                (false, _) => format!("{l} ({})", &root[..2]),
                (true, Kind::Drive) => format!("{} ({})", t("Local Disk"), &root[..2]),
                _ => root[..2].to_string(),
            };
            out.push(Place {
                space,
                file_system: platform_windows::from_wide(&fs),
                ..place(&label, root, kind, Section::Locations)
            });
        }
    }
    out
}

/// Files and folders opened recently, from the shell's own list of shortcuts, newest first.
fn recent(max: usize) -> Vec<Recent> {
    let Some(dir) = icons::known(&FOLDERID_Recent) else { return vec![] };
    let mut links: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")))
        .filter_map(|e| {
            use std::os::windows::fs::MetadataExt;
            Some((e.metadata().ok()?.last_write_time(), e.path()))
        })
        .collect();
    links.sort_unstable_by_key(|l| std::cmp::Reverse(l.0));
    let mut out: Vec<Recent> = vec![];
    for (used, l) in links.into_iter().take(max * 3) {
        if let Some(path) = target(&l)
            // Only local drives: probing a network path can hang.
            && path.to_string_lossy().as_bytes().get(1) == Some(&b':')
            && path.exists()
            && !out.iter().any(|r| same(&r.path, &path))
        {
            out.push(Recent { path, used });
            if out.len() == max {
                break;
            }
        }
    }
    out
}

fn target(link: &Path) -> Option<PathBuf> {
    // SAFETY: COM on this thread; buffer length passed.
    unsafe {
        use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
        let s: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        s.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(link.as_os_str()), STGM_READ).ok()?;
        let mut b = [0u16; 1024];
        s.GetPath(&mut b, std::ptr::null_mut(), 0).ok()?;
        let p = platform_windows::from_wide(&b);
        (!p.is_empty()).then(|| p.into())
    }
}

fn quick_access() -> Result<Vec<PathBuf>> {
    use windows::Win32::System::SystemServices::{SFGAO_FOLDER, SFGAO_STREAM};
    let mut out = vec![];
    // SAFETY: COM on this thread's apartment; shell strings freed.
    unsafe {
        let f: IShellItem = SHCreateItemFromParsingName(w!("shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}"), None)?;
        let en: IEnumShellItems = f.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let (mut one, mut got) = ([None], 0);
            if en.Next(&mut one, Some(&mut got)).is_err() || got == 0 {
                break;
            }
            let Some(i) = one[0].take() else { break };
            // Quick Access mixes folders with recent files; archives are both folder and stream.
            let at = i.GetAttributes(SFGAO_FOLDER | SFGAO_STREAM).unwrap_or_default();
            if at & SFGAO_FOLDER != SFGAO_FOLDER || at & SFGAO_STREAM == SFGAO_STREAM {
                continue;
            }
            if let Ok(p) = i.GetDisplayName(SIGDN_FILESYSPATH) {
                if let Ok(s) = p.to_string() {
                    out.push(s.into());
                }
                CoTaskMemFree(Some(p.0.cast()));
            }
        }
    }
    Ok(out)
}

/// Remembered layout of the window.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Layout {
    pub sidebar: bool,
    pub width: f32,
    /// Share of the left pane.
    pub ratio: f32,
    /// Names of collapsed sidebar sections.
    pub collapsed: BTreeSet<String>,
    /// Sort order chosen per folder (lower-case path): column and descending.
    pub sorts: std::collections::BTreeMap<String, (u8, bool)>,
}

impl Default for Layout {
    fn default() -> Self {
        Self { sidebar: true, width: 216.0, ratio: 0.5, collapsed: BTreeSet::new(), sorts: Default::default() }
    }
}

impl Layout {
    pub fn load() -> Self {
        let mut l: Self = std::fs::read(ui::appearance::data_dir().join("explorer.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        l.width = if l.width.is_finite() { l.width.clamp(160.0, 360.0) } else { 216.0 };
        l.ratio = if l.ratio.is_finite() { l.ratio.clamp(0.2, 0.8) } else { 0.5 };
        l
    }
    pub fn save(&self) {
        let d = ui::appearance::data_dir();
        let _ = std::fs::create_dir_all(&d);
        let tmp = d.join("explorer.tmp");
        if serde_json::to_vec_pretty(self).is_ok_and(|b| std::fs::write(&tmp, b).is_ok()) {
            let _ = std::fs::rename(tmp, d.join("explorer.json"));
        }
    }
}
