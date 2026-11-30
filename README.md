# Vitrine

**A macOS-inspired desktop shell for Windows 10, written in pure Rust.** Dock, menu bar, Control Center, instant search,
file explorer, Launchpad, window overview and real-time liquid glass, drawn natively with Direct3D 11 and Direct2D.

No Electron. No WebView. No administrator rights. No code injected into Explorer. Quit it and Windows is exactly as it was.

[Features](#features) · [Why Vitrine](#why-vitrine) · [Benchmarks](#benchmarks) · [Build](#build-from-source) · [FAQ](#faq) · [Architecture](docs/ARCHITECTURE.md) · [Tiếng Việt](README.vi.md)

> **Status: early.** Developed and tested on one machine: Windows 10 LTSC 2021 (build 19044), one 1080p 60 Hz display at 100%
> scaling. Windows 11, other DPI settings and multiple monitors are untested. There are no binary releases yet.

## Features

| Component | What it does |
|---|---|
| **Dock** | Magnification, running indicators, live window previews, folder stacks, drag to pin, drop files on apps, Trash, smart auto-hide, optional hiding of the Windows taskbar |
| **Menu bar** | Control Center (network, microphone, stay awake, dark mode, per-app volume, media, screenshots), calendar and system stats |
| **Search** | Spotlight-style launcher: apps, files, calculator, typo tolerance, accent-insensitive Vietnamese and CJK |
| **Explorer** | Finder-style file manager: tabs, dual pane, folder compare and sync, Quick Look, column view, color tags, batch rename with undo, drive overview |
| **Launchpad** | Apps without the clutter, even icons, groups by dragging, most used first, type to filter |
| **Overview** | Mission Control-style view of all windows with live thumbnails, plus hot corners |
| **Glass engine** | Real-time blur, refraction, dispersion and highlights of whatever is behind the panel |
| **Settings** | Live preview of the material; every change applies at once to every component. English and Vietnamese |

## Why Vitrine

- **Coexists instead of replacing.** Explorer and the Windows shell keep running. Hiding the taskbar is opt-in, and a guard
  process puts it back even if the Dock crashes or is killed.
- **Public Windows APIs.** No DLL injection, no patched system files, no kernel driver.
- **Safe by default.** A supervisor restarts crashed components, falls back to a safe mode, and **Ctrl+Alt+Shift+Backspace** closes
  everything.
- **Private.** Screen pixels used for the glass stay in GPU and process memory; they are never written to disk or sent anywhere.
- **Measured, not claimed.** The repository contains the benchmark harness and its raw data. Outliers are kept, and what could
  not be measured is reported as N/A.

## Benchmarks

Medians, 29–30 November 2026, Xeon E3-1240 v5 + GTX 1080 Ti, Windows 10 19044. Raw data: [benchmark-results](benchmark-results/).

| Case | Windows | Vitrine |
|---|---|---|
| Explorer, open a folder of 1,000 files (warm) | 386 ms | **126 ms** |
| Explorer, open a folder of 100,000 files (warm) | 607 ms | **260 ms** |
| Filename search, exact | 8.9 ms | **1.0 ms** |
| Filename search, prefix | 46.0 ms | **1.4 ms** |
| Filename search, no result | 2.8 ms | 2.7 ms |
| Window switch from Dock/taskbar, 10 windows | 23.7 ms | 16.4 ms (inconclusive) |
| Glass demo, frame interval P50 / P99 (60 Hz) | N/A | 16.7 / 18.4 ms |

Fair warning: Windows Search is measured across processes and Vitrine inside its own process, and the features are not identical.

Memory, one sample in daily use (Dock, menu bar, hidden search, supervisor): about 56 MiB of private working set in total.
Committed memory is higher, 120–150 MiB per graphical process.

## Build from source

Requirements: Windows 10, Rust (edition 2024), MSVC Build Tools 2022 and the Windows SDK.

```powershell
git clone https://github.com/lekhai0123/vitrine-shell
cd vitrine-shell
cargo build --release --workspace
.\target\release\vitrine.exe            # start menu bar, dock and search
.\target\release\vitrine.exe --quit     # stop everything and give the screen back
.\target\release\vitrine.exe --safe     # no glass, no capture
```

| Shortcut | Action |
|---|---|
| Alt+Space | Search |
| Ctrl+Alt+A | Launchpad |
| Ctrl+Alt+Up / Down | All windows / windows of the current app |
| Ctrl+Alt+D | Show desktop |
| Ctrl+Alt+Shift+Backspace | Emergency quit |

Nothing starts with Windows unless *Settings > General > Start with Windows* is on. Settings live in `%LOCALAPPDATA%\Vitrine`.

## FAQ

**Does it replace explorer.exe or the Windows shell?** No. It runs next to it and can be closed at any time.

**Does it work on Windows 11?** Untested. Reports are welcome.

**Why do live glass panels not appear in recordings?** They exclude themselves from capture so they do not reflect themselves.
Turn on *Fixed look* in Settings if they must appear; Win+Shift+S works either way.

**Where is the system tray?** Windows has no public API to read tray icons, so they stay on the native taskbar.

**How is it different from Electron, Tauri or WebView based shells?** Every pixel is drawn with Direct3D 11, Direct2D and
DirectComposition. No browser engine is loaded.

**Is it affiliated with Apple or Microsoft?** No. It contains no Apple code, fonts, icons or artwork.

## Known limitations

Primary display only. Sleep/resume, session lock, display changes and 150% scaling were only simulated; remote desktop and real
screen readers are untested (the UI Automation tree was checked with a script). The system tray and the notification list
stay native. When the live glass is visible over moving content the Dock uses about 20% of one core; the *Light* preset avoids it, and a hidden
Dock uses close to none.
See [ARCHITECTURE.md](docs/ARCHITECTURE.md) (Vietnamese) for the details.

## Contributing

Bug reports with your Windows build, GPU, display scaling and refresh rate help most, especially from Windows 11 and
multi-monitor setups. Run `cargo fmt`, `cargo clippy --workspace --all-targets` and `cargo test --workspace` before a pull request.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option. Unless you state
otherwise, any contribution you intentionally submit for inclusion is dual licensed as above, without additional terms.

macOS, Finder, Spotlight, Launchpad and Mission Control are trademarks of Apple Inc. Windows is a trademark of Microsoft.
They are named here only for comparison.
