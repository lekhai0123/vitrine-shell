//! Capability detection by *executing* each API. One probe = one function; the inspector runs
//! every probe in its own child process so a driver crash or hang cannot take the rest down.
pub mod gfx;
pub mod profile;
pub mod sys;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Status {
    Supported,
    Limited,
    Fallback,
    Unsupported,
    Unverified,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Outcome {
    pub status: Status,
    pub evidence: String,
    pub hresult: Option<String>,
}

#[derive(Debug)]
pub struct Fail {
    pub msg: String,
    pub hr: Option<i32>,
}
impl From<windows::core::Error> for Fail {
    fn from(e: windows::core::Error) -> Self {
        Fail { msg: e.message(), hr: Some(e.code().0) }
    }
}
impl From<String> for Fail {
    fn from(msg: String) -> Self {
        Fail { msg, hr: None }
    }
}
impl From<&str> for Fail {
    fn from(m: &str) -> Self {
        m.to_string().into()
    }
}
pub type R = std::result::Result<(Status, String), Fail>;

pub struct ProbeDef {
    pub id: &'static str,
    pub name: &'static str,
    /// Documented minimum build (Microsoft Learn); 0 = predates Windows 10.
    pub min_build: u32,
    pub run: fn() -> R,
    /// What the product does when the probe is not SUPPORTED.
    pub fallback: &'static str,
}

macro_rules! p {
    ($id:literal, $name:literal, $min:literal, $f:path, $fb:literal) => {
        ProbeDef { id: $id, name: $name, min_build: $min, run: $f, fallback: $fb }
    };
}

pub fn all() -> Vec<ProbeDef> {
    vec![
        p!(
            "d3d11",
            "Direct3D 11 hardware device + shader draw",
            0,
            gfx::d3d11,
            "WARP only for static opaque UI; glass off"
        ),
        p!("warp", "WARP software adapter", 0, gfx::warp, "None needed"),
        p!("d3d11_timestamp", "D3D11 GPU timestamp queries", 0, gfx::timestamp, "CPU-side timing only; GPU time N/A"),
        p!("d2d", "Direct2D device context on D3D11", 0, gfx::d2d, "GDI text"),
        p!("dwrite", "DirectWrite layout", 0, gfx::dwrite, "GDI text"),
        p!("dcomp", "DirectComposition + premultiplied flip swap chain", 0, gfx::dcomp, "UpdateLayeredWindow"),
        p!("wuc", "Windows.UI.Composition desktop target", 17763, gfx::wuc, "DirectComposition"),
        p!("dda", "DXGI Desktop Duplication frame", 0, gfx::dda, "Wallpaper texture (Glass Lite)"),
        p!("wgc", "Windows Graphics Capture monitor frame (interop)", 18362, gfx::wgc, "Desktop Duplication"),
        p!(
            "wgc_border",
            "WGC borderless capture (IsBorderRequired)",
            20348,
            gfx::wgc_border,
            "Desktop Duplication (draws no border)"
        ),
        p!(
            "wda_dda",
            "WDA_EXCLUDEFROMCAPTURE honoured by Desktop Duplication",
            19041,
            gfx::wda_dda,
            "Glass Lite; never capture own windows"
        ),
        p!(
            "wda_wgc",
            "WDA_EXCLUDEFROMCAPTURE honoured by WGC",
            19041,
            gfx::wda_wgc,
            "Desktop Duplication or Glass Lite"
        ),
        p!("dwm", "DWM composition and window attributes", 0, gfx::dwm, "Opaque frames"),
        p!("mica", "Native Mica / system backdrop", 22621, gfx::mica, "Own glass engine"),
        p!("gpu_memory", "DXGI video memory budget", 10240, gfx::video_memory, "PDH GPU counters"),
        p!("hdr", "HDR output (advanced color)", 16299, gfx::hdr, "SDR sRGB pipeline"),
        p!("layered", "Layered windows (UpdateLayeredWindow)", 0, sys::layered, "DirectComposition"),
        p!("dpi", "Per-monitor DPI awareness v2", 15063, sys::dpi, "System DPI awareness"),
        p!(
            "hotkey",
            "Global hotkeys (Alt+Space and alternatives)",
            0,
            sys::hotkey,
            "Choose another combination in Settings"
        ),
        p!("winevent", "WinEvent hooks (out of context)", 0, sys::winevent, "RegisterShellHookWindow"),
        p!("shnotify", "Shell change notifications", 0, sys::shnotify, "ReadDirectoryChangesW"),
        p!("appbar", "SHAppBarMessage", 0, sys::appbar, "Floating dock without reserved work area"),
        p!("fileop", "IFileOperation copy, verified by content", 0, sys::fileop, "None: write features disabled"),
        p!("shellitem", "IShellItem parsing", 0, sys::shellitem, "Win32 paths only"),
        p!("imagefactory", "IShellItemImageFactory thumbnail", 0, sys::imagefactory, "SHGetFileInfo icons"),
        p!("wsearch", "Windows Search index query", 0, sys::wsearch, "Own lightweight filename index"),
        p!("everything", "Everything SDK service", 0, sys::everything, "Own index or Windows Search"),
        p!("uia", "UI Automation client", 0, sys::uia, "Benchmarks restricted to window messages"),
        p!("etw_provider", "ETW provider registration", 0, sys::etw_provider, "File tracing"),
        p!(
            "etw_session",
            "ETW real-time session control",
            0,
            sys::etw_session,
            "QPC instrumentation + PDH; kernel traces need elevation"
        ),
        p!(
            "gpu_counters",
            "GPU performance counters (PDH)",
            16299,
            sys::gpu_counters,
            "DXGI budget + timestamp queries"
        ),
        p!("wpr", "Windows Performance Recorder", 0, sys::wpr, "PDH sampling"),
        p!(
            "presentmon",
            "Intel PresentMon",
            0,
            sys::presentmon,
            "IDXGISwapChain::GetFrameStatistics / DComp statistics"
        ),
    ]
}

pub fn run(def: &ProbeDef) -> Outcome {
    match (def.run)() {
        Ok((status, evidence)) => Outcome { status, evidence, hresult: None },
        Err(f) => Outcome {
            status: Status::Unsupported,
            evidence: f.msg,
            hresult: f.hr.map(|h| format!("0x{:08X}", h as u32)),
        },
    }
}
