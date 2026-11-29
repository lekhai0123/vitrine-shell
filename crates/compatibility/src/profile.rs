//! Read-only Windows and hardware profile.
use crate::gfx;
use platform_windows::registry::{self as reg, HKCU, HKLM};
use platform_windows::{Handle, from_wide, wide};
use serde_json::{Value, json};
use windows::Wdk::Graphics::Direct3D::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Services::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Shell::IsUserAnAdmin;
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
use windows::core::*;

const CV: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";

/// Maps build + edition to the LTSB/LTSC family named in the specification.
pub fn family(build: u32, edition: &str) -> &'static str {
    let ltsc = edition.ends_with('S') || edition.ends_with("SN") || edition.ends_with("SEval");
    match (build, ltsc) {
        (10240, true) => "Windows 10 LTSB 2015",
        (14393, true) => "Windows 10 LTSB 2016",
        (17763, true) => "Windows 10 LTSC 2019",
        (19044, true) => "Windows 10 LTSC 2021",
        (_, true) => "Other LTSC build",
        _ => "Not an LTSC/LTSB edition",
    }
}

fn service(name: &str) -> Value {
    let w = wide(name);
    // SAFETY: handles closed on every path.
    unsafe {
        let Ok(scm) = OpenSCManagerW(None, None, SC_MANAGER_CONNECT) else { return Value::Null };
        let out = match OpenServiceW(scm, PCWSTR(w.as_ptr()), SERVICE_QUERY_STATUS) {
            Ok(s) => {
                let mut st = SERVICE_STATUS::default();
                let ok = QueryServiceStatus(s, &mut st).is_ok();
                let _ = CloseServiceHandle(s);
                let start = reg::dword(HKLM, &format!("SYSTEM\\CurrentControlSet\\Services\\{name}"), "Start");
                json!({"running": ok && st.dwCurrentState == SERVICE_RUNNING,
                    "start_type": start.map(|s| match s { 2 => "automatic", 3 => "manual", 4 => "disabled", _ => "boot/system" })})
            }
            Err(e) => json!({"error": format!("0x{:08X}", e.code().0 as u32)}),
        };
        let _ = CloseServiceHandle(scm);
        out
    }
}

/// Runs a fixed, read-only PowerShell expression and parses its JSON.
fn ps(expr: &str) -> Value {
    let o = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("[Console]::OutputEncoding=[Text.Encoding]::UTF8; {expr} | ConvertTo-Json -Compress"),
        ])
        .output();
    o.ok().and_then(|o| serde_json::from_slice(&o.stdout).ok()).unwrap_or(Value::Null)
}

pub fn system() -> Value {
    let build: u32 = reg::string(HKLM, CV, "CurrentBuild").and_then(|s| s.parse().ok()).unwrap_or(0);
    let edition = reg::string(HKLM, CV, "EditionID").unwrap_or_default();
    // SAFETY: simple queries.
    let (admin, remote, session) = unsafe {
        let mut s = 0;
        let _ = ProcessIdToSessionId(std::process::id(), &mut s);
        (IsUserAnAdmin().as_bool(), GetSystemMetrics(SM_REMOTESESSION) != 0, s)
    };
    let pol = [
        (HKLM, "SOFTWARE\\Policies\\Microsoft\\Windows\\Windows Search", "AllowCortana"),
        (HKLM, "SOFTWARE\\Policies\\Microsoft\\Windows\\Windows Search", "PreventIndexingOutlook"),
        (HKLM, "SOFTWARE\\Policies\\Microsoft\\Windows\\AppPrivacy", "LetAppsAccessGraphicsCaptureProgrammatic"),
        (HKLM, "SOFTWARE\\Policies\\Microsoft\\Windows\\DWM", "DisallowAnimations"),
        (HKLM, "SOFTWARE\\Policies\\Microsoft\\Windows\\System", "EnableActivityFeed"),
        (HKLM, "SOFTWARE\\Policies\\Microsoft\\Windows Defender", "DisableAntiSpyware"),
        (HKCU, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\Explorer", "NoWinKeys"),
        (HKCU, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System", "DisableTaskMgr"),
    ];
    let policies: Vec<Value> =
        pol.iter().map(|(r, k, v)| json!({"key": k, "value": v, "data": reg::dword(*r, k, v)})).collect();
    let svcs: serde_json::Map<String, Value> =
        ["WSearch", "Themes", "UxSms", "WinDefend", "wuauserv", "Audiosrv", "DcomLaunch", "EventLog", "CDPUserSvc"]
            .iter()
            .map(|s| (s.to_string(), service(s)))
            .collect();
    let sdks: Vec<String> = std::fs::read_dir("C:\\Program Files (x86)\\Windows Kits\\10\\Lib")
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into()).collect())
        .unwrap_or_default();
    let dlls: serde_json::Map<String, Value> = [
        "d3d11.dll",
        "d2d1.dll",
        "dwrite.dll",
        "dcomp.dll",
        "d3dcompiler_47.dll",
        "dxcore.dll",
        "GraphicsCapture.dll",
        "Windows.UI.Xaml.dll",
        "tquery.dll",
        "uiautomationcore.dll",
        "Magnification.dll",
    ]
    .iter()
    .map(|d| (d.to_string(), json!(std::path::Path::new("C:\\Windows\\System32").join(d).exists())))
    .collect();
    let adv = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
    json!({
        "product_name": reg::string(HKLM, CV, "ProductName"),
        "edition_id": edition,
        "family": family(build, &edition),
        "iot": edition.starts_with("IoT"),
        "display_version": reg::string(HKLM, CV, "DisplayVersion"),
        "build": build,
        "ubr": reg::dword(HKLM, CV, "UBR"),
        "build_lab": reg::string(HKLM, CV, "BuildLabEx"),
        "kernel_file_version": ps("(Get-Item C:\\Windows\\System32\\ntoskrnl.exe).VersionInfo.ProductVersion"),
        "architecture": std::env::var("PROCESSOR_ARCHITECTURE").ok(),
        "recent_hotfixes": ps("Get-HotFix | Sort-Object InstalledOn -Descending | Select-Object -First 5 HotFixID,@{n='InstalledOn';e={$_.InstalledOn.ToString('yyyy-MM-dd')}}"),
        "elevated": admin, "remote_session": remote, "session_id": session,
        "services": svcs, "policies": policies, "system_dlls": dlls, "windows_sdks": sdks,
        "dotnet_framework_release": reg::dword(HKLM, "SOFTWARE\\Microsoft\\NET Framework Setup\\NDP\\v4\\Full", "Release"),
        "apps_light_theme": reg::dword(HKCU, adv, "AppsUseLightTheme"),
        "transparency_enabled": reg::dword(HKCU, adv, "EnableTransparency"),
        "kernel_display_hags": reg::dword(HKLM, "SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers", "HwSchMode"),
    })
}

fn cpu_features() -> Vec<&'static str> {
    let mut v = vec![];
    macro_rules! f { ($($n:tt),*) => { $( if std::is_x86_feature_detected!($n) { v.push($n); } )* } }
    f!(
        "sse2", "sse3", "ssse3", "sse4.1", "sse4.2", "popcnt", "aes", "avx", "f16c", "fma", "bmi1", "bmi2", "avx2",
        "avx512f"
    );
    v
}

fn adapters() -> Vec<Value> {
    let mut out = vec![];
    // SAFETY: DXGI enumeration; D3DKMT handle closed.
    unsafe {
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
        let mut i = 0;
        while let Ok(a) = f.EnumAdapters1(i) {
            i += 1;
            let Ok(d) = a.GetDesc1() else { continue };
            let sw = d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0;
            let drv = a
                .CheckInterfaceSupport(&IDXGIDevice::IID)
                .ok()
                .map(|v| format!("{}.{}.{}.{}", v >> 48, v >> 32 & 0xFFFF, v >> 16 & 0xFFFF, v & 0xFFFF));
            let mut oa = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: d.AdapterLuid, ..Default::default() };
            let mut wddm = None;
            if D3DKMTOpenAdapterFromLuid(&mut oa).is_ok() {
                let mut ver = D3DKMT_DRIVERVERSION::default();
                let mut q = D3DKMT_QUERYADAPTERINFO {
                    hAdapter: oa.hAdapter,
                    Type: KMTQAITYPE_DRIVERVERSION,
                    pPrivateDriverData: (&raw mut ver).cast(),
                    PrivateDriverDataSize: 4,
                };
                if D3DKMTQueryAdapterInfo(&mut q).is_ok() {
                    wddm = Some(ver.0 as f64 / 1000.0);
                }
                let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: oa.hAdapter });
            }
            let mut outs = vec![];
            let mut j = 0;
            while let Ok(o) = a.EnumOutputs(j) {
                j += 1;
                if let Ok(od) = o.GetDesc() {
                    outs.push(display(&od));
                }
            }
            out.push(json!({"name": from_wide(&d.Description), "vendor_id": d.VendorId, "device_id": d.DeviceId, "software": sw,
                "dedicated_vram": d.DedicatedVideoMemory, "dedicated_system": d.DedicatedSystemMemory, "shared_memory": d.SharedSystemMemory,
                "kind": if sw {"software"} else if d.DedicatedVideoMemory > 512 << 20 {"discrete (inferred from dedicated VRAM)"} else {"integrated (inferred)"},
                "umd_driver_version": drv, "wddm_version": wddm, "outputs": outs}));
        }
    }
    out
}

fn display(o: &DXGI_OUTPUT_DESC) -> Value {
    let mut dm = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    // SAFETY: sized structs.
    unsafe {
        let ok = EnumDisplaySettingsW(PCWSTR(o.DeviceName.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm).as_bool();
        let (mut x, mut y) = (0, 0);
        let dpi = GetDpiForMonitor(o.Monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y).is_ok().then_some(x);
        json!({"device": from_wide(&o.DeviceName), "width": ok.then_some(dm.dmPelsWidth), "height": ok.then_some(dm.dmPelsHeight),
            "refresh_hz": ok.then_some(dm.dmDisplayFrequency), "dpi": dpi, "scale_percent": dpi.map(|d| d * 100 / 96)})
    }
}

fn volumes() -> Vec<Value> {
    let mut out = vec![];
    for l in b'A'..=b'Z' {
        let root = wide(&format!("{}:\\", l as char));
        // SAFETY: fixed-size buffers; zero-access device handle closed by RAII.
        unsafe {
            if GetDriveTypeW(PCWSTR(root.as_ptr())) != 3 {
                continue;
            }
            let mut fs = [0u16; 32];
            let _ = GetVolumeInformationW(PCWSTR(root.as_ptr()), None, None, None, None, Some(&mut fs));
            let (mut free, mut total) = (0, 0);
            let _ = GetDiskFreeSpaceExW(PCWSTR(root.as_ptr()), None, Some(&mut total), Some(&mut free));
            let dev = wide(&format!("\\\\.\\{}:", l as char));
            let (mut bus, mut seek) = (None, None);
            if let Ok(h) = CreateFileW(
                PCWSTR(dev.as_ptr()),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            ) {
                let h = Handle(h);
                let mut q = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceProperty, ..Default::default() };
                let mut buf = [0u64; 128];
                let mut n = 0;
                let sz = size_of::<STORAGE_PROPERTY_QUERY>() as u32;
                if DeviceIoControl(
                    h.0,
                    IOCTL_STORAGE_QUERY_PROPERTY,
                    Some((&raw const q).cast()),
                    sz,
                    Some(buf.as_mut_ptr().cast()),
                    1024,
                    Some(&mut n),
                    None,
                )
                .is_ok()
                {
                    bus = Some((*(buf.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR)).BusType.0);
                }
                q.PropertyId = StorageDeviceSeekPenaltyProperty;
                let mut sp = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
                if DeviceIoControl(
                    h.0,
                    IOCTL_STORAGE_QUERY_PROPERTY,
                    Some((&raw const q).cast()),
                    sz,
                    Some((&raw mut sp).cast()),
                    size_of_val(&sp) as u32,
                    Some(&mut n),
                    None,
                )
                .is_ok()
                {
                    seek = Some(sp.IncursSeekPenalty);
                }
            }
            let media = match (bus, seek) {
                (Some(17), _) => "NVMe SSD",
                (_, Some(false)) => "SSD",
                (_, Some(true)) => "HDD",
                _ => "unknown",
            };
            out.push(json!({"drive": format!("{}:", l as char), "file_system": from_wide(&fs), "total": total, "free": free, "bus_type": bus, "media": media}));
        }
    }
    out
}

pub fn hardware() -> Value {
    // SAFETY: sized out-structs; policy-independent queries.
    unsafe {
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        let _ = GlobalMemoryStatusEx(&mut m);
        let mut p = SYSTEM_POWER_STATUS::default();
        let pw = GetSystemPowerStatus(&mut p).is_ok();
        let mut scheme = std::ptr::null_mut();
        let plan = (PowerGetActiveScheme(None, &mut scheme) == ERROR_SUCCESS).then(|| {
            let g = format!("{:?}", *scheme);
            let _ = LocalFree(Some(HLOCAL(scheme.cast())));
            g
        });
        let fl = gfx::device(D3D_DRIVER_TYPE_HARDWARE).map(|d| format!("0x{:04X}", d.2.0)).ok();
        json!({
            "cpu": {"model": reg::string(HKLM, "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0", "ProcessorNameString"),
                "logical_processors": std::thread::available_parallelism().map(|n| n.get()).ok(),
                "topology": ps("Get-CimInstance Win32_Processor | Select-Object NumberOfCores,NumberOfLogicalProcessors,MaxClockSpeed"),
                "instruction_sets": cpu_features()},
            "memory": {"total": m.ullTotalPhys, "available": m.ullAvailPhys, "load_percent": m.dwMemoryLoad},
            "adapters": adapters(),
            "d3d11_hardware_feature_level_created": fl,
            "volumes": volumes(),
            "power": {"ac_online": pw.then_some(p.ACLineStatus == 1), "battery_present": pw.then_some(p.BatteryFlag & 128 == 0), "active_plan_guid": plan},
        })
    }
}

#[cfg(test)]
mod tests {
    use super::family;
    #[test]
    fn families() {
        assert_eq!(family(19044, "IoTEnterpriseS"), "Windows 10 LTSC 2021");
        assert_eq!(family(17763, "EnterpriseS"), "Windows 10 LTSC 2019");
        assert_eq!(family(14393, "EnterpriseS"), "Windows 10 LTSB 2016");
        assert_eq!(family(10240, "EnterpriseS"), "Windows 10 LTSB 2015");
        assert_eq!(family(19045, "Professional"), "Not an LTSC/LTSB edition");
    }
}
