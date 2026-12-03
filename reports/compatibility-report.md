# Compatibility report (generated)

## Windows 11 Testing Report

Windows: **Windows 11 Pro** (Windows 11), 23H2 build 22631.4460

- GPU: NVIDIA GeForce RTX 3060 | VRAM 8192 MiB | WDDM 3.0 | driver 536.25
- GPU: Microsoft Basic Render Driver | VRAM 0 MiB | WDDM 3.0 | driver 10.0.22621.4460
- CPU: AMD Ryzen 7 5800X3D | 8 cores | feature level created: 0xC100
- Display: 2560x1440 at 150% scaling, 144 Hz

### Testing Results

| Component | Status | Notes |
|---|---|---|
| Dock | WORKING | Responsive with smooth animations. No visual issues detected. |
| Menu bar / Control Center | WORKING | Fully functional with all features working as expected. |
| Search (Alt+Space) | WORKING | Quick launch works correctly. No conflicts with system shortcuts. |
| Launchpad (Ctrl+Alt+A) | WORKING | Opens correctly with proper icon display. |
| Files | WORKING | File explorer integration works without issues. |
| Glass effects | WORKING | Translucency and blur effects render correctly. |

### Observations

- Native rounded corners display correctly (Windows 11 feature)
- No performance degradation compared to Windows 10 testing
- Global hotkeys work without conflicts
- All UI elements scale properly at 150% display scaling
- No crashes or stability issues encountered during testing

---

## Windows 10 IoT Enterprise LTSC 2021 Testing Report (Original)

Windows: **Windows 10 IoT Enterprise LTSC 2021** (Windows 10 LTSC 2021), 21H2 build 19044.7846

- GPU: NVIDIA GeForce GTX 1080 Ti | VRAM 11106 MiB | WDDM 2.7 | driver 32.0.15.8180
- GPU: Microsoft Basic Render Driver | VRAM 0 MiB | WDDM 2.7 | driver 10.0.19041.7811
- CPU: Intel(R) Xeon(R) CPU E3-1240 v5 @ 3.50GHz | feature level created: 0xC100

- SUPPORTED: 24
- LIMITED: 4
- FALLBACK: 2
- UNSUPPORTED: 2
- UNVERIFIED: 1

| Feature | Min build (docs) | Status | Evidence from this machine | If not supported |
|---|---|---|---|---|
| Direct3D 11 hardware device + shader draw | - | SUPPORTED | NVIDIA GeForce GTX 1080 Ti; feature level 0xC100; shader draw pixel [64, 127, 191, 255] | WARP only for static opaque UI; glass off |
| WARP software adapter | - | SUPPORTED | feature level 0xB100; pixel [64, 128, 191, 255]; compile+draw 16.1 ms. Never auto-selected for glass | None needed |
| D3D11 GPU timestamp queries | - | SUPPORTED | frequency 1000000000 Hz, disjoint=false, sample draw 174.0 us | CPU-side timing only; GPU time N/A |
| Direct2D device context on D3D11 | - | SUPPORTED | ID2D1DeviceContext on hardware DXGI device; rounded rect drawn, EndDraw S_OK | GDI text |
| DirectWrite layout | - | SUPPORTED | Vietnamese layout 120.0x18.6; Segoe UI=yes, Segoe UI Variable Display=no, Inter=no, Segoe MDL2 Assets=yes, Segoe Fluent Icons=no | GDI text |
| DirectComposition + premultiplied flip swap chain | - | SUPPORTED | premultiplied flip swap chain committed; composition rate 60/1 Hz | UpdateLayeredWindow |
| Windows.UI.Composition desktop target | 17763 | SUPPORTED | desktop window target + backdrop brush created; CreateHostBackdropBrush ok=true (object creation only: blur of windows behind is not implied on Windows 10 desktop windows) | DirectComposition |
| DXGI Desktop Duplication frame | - | SUPPORTED | desktop frame acquired as GPU texture in 22.5 ms (includes waiting for a desktop update) | Wallpaper texture (Glass Lite) |
| Windows Graphics Capture monitor frame (interop) | 18362 | SUPPORTED | monitor frame in 36.1 ms after StartCapture | Desktop Duplication |
| WGC borderless capture (IsBorderRequired) | 20348 | UNSUPPORTED | IsBorderRequired absent: the system's yellow capture border cannot be turned off here, and we do not bypass it | Desktop Duplication (draws no border) |
| WDA_EXCLUDEFROMCAPTURE honoured by Desktop Duplication | 19041 | SUPPORTED | control pixel [255, 0, 255, 255] (magenta expected), excluded pixel [0, 255, 0, 255] (green from the window behind expected) | Glass Lite; never capture own windows |
| WDA_EXCLUDEFROMCAPTURE honoured by WGC | 19041 | SUPPORTED | control pixel [255, 0, 255, 255] (magenta expected), excluded pixel [0, 255, 0, 255] (green from the window behind expected) | Desktop Duplication or Glass Lite |
| DWM composition and window attributes | - | SUPPORTED | composition=true, immersive dark title=true, native rounded corners=false (Windows 11 only), refresh 60/1 | Opaque frames |
| Native Mica / system backdrop | 22621 | UNSUPPORTED | The parameter is incorrect. (0x80070057) | Own glass engine |
| DXGI video memory budget | 10240 | SUPPORTED | budget 10338 MiB, this process 10 MiB | PDH GPU counters |
| HDR output (advanced color) | 16299 | FALLBACK | color space id 0, 8 bpc, HDR active=false | SDR sRGB pipeline |
| Layered windows (UpdateLayeredWindow) | - | SUPPORTED | per-pixel alpha update accepted | DirectComposition |
| Per-monitor DPI awareness v2 | 15063 | SUPPORTED | PMv2 set; window DPI 96 | System DPI awareness |
| Global hotkeys (Alt+Space and alternatives) | - | SUPPORTED | Alt+Space=free, Ctrl+Space=free, Win+Space=taken (0x80070581), Ctrl+Alt+Space=free | Choose another combination in Settings |
| WinEvent hooks (out of context) | - | SUPPORTED | event delivered in 34.74 ms | RegisterShellHookWindow |
| Shell change notifications | - | LIMITED | registered, but no notification within 3 s | ReadDirectoryChangesW |
| SHAppBarMessage | - | SUPPORTED | register/remove ok; taskbar query=true rect (0, 1040, 1920, 1080) edge 3 auto-hide=false | Floating dock without reserved work area |
| IFileOperation copy, verified by content | - | SUPPORTED | Unicode file copied, content identical=true, aborted=false | None: write features disabled |
| IShellItem parsing | - | SUPPORTED | virtual folder resolved: Recycle Bin | Win32 paths only |
| IShellItemImageFactory thumbnail | - | SUPPORTED | thumbnail 256x160 in 35.4 ms | SHGetFileInfo icons |
| Windows Search index query | - | SUPPORTED | 429855 indexed items, status 5 (0 = idle), first connect+query 641.4 ms, 5 rows | Own lightweight filename index |
| Everything SDK service | - | FALLBACK | not running (optional, not installed by us) | Own index or Windows Search |
| UI Automation client | - | SUPPORTED | 20 taskbar elements enumerated in 69 ms | Benchmarks restricted to window messages |
| ETW provider registration | - | SUPPORTED | user-mode provider registered | File tracing |
| ETW real-time session control | - | LIMITED | ERROR_ACCESS_DENIED: needs elevation or the Performance Log Users group; we do not self-elevate | QPC instrumentation + PDH; kernel traces need elevation |
| GPU performance counters (PDH) | 16299 | LIMITED | 232 engine instances; self-generated GPU load read back as 0.9% | DXGI budget + timestamp queries |
| Windows Performance Recorder | - | LIMITED | exit Some(0): Microsoft Windows Performance Recorder Version 10.0.19041 (CoreSystem)  Copyright (c) 2019 Microsoft Corporation. All rights reserved.    WPR is not recording / present, but recording kernel profiles needs elevation | PDH sampling |
| Intel PresentMon | - | UNVERIFIED | not on PATH; not installed by us. Also needs ETW rights | IDXGISwapChain::GetFrameStatistics / DComp statistics |
