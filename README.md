<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/banner-light.svg">
    <img alt="Vitrine: a macOS-inspired desktop shell for Windows, written in pure Rust" src="docs/assets/banner-dark.svg" width="100%">
  </picture>
</p>

<p align="center">
  <b>Dock · Menu bar · Control Center · Spotlight-style search · Finder-style files · Launchpad · Mission Control-style overview</b><br>
  Real-time liquid glass, drawn natively with Direct3D 11, Direct2D and DirectComposition.
</p>

<p align="center">
  <img alt="Rust 2024" src="https://img.shields.io/badge/Rust-2024-000000?logo=rust&logoColor=white">
  <img alt="Windows 10" src="https://img.shields.io/badge/Windows-10%20LTSC%202021-0078D4?logo=windows&logoColor=white">
  <img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue">
  <img alt="No Electron, no WebView" src="https://img.shields.io/badge/UI-no%20Electron%20%C2%B7%20no%20WebView-success">
  <img alt="Status: early" src="https://img.shields.io/badge/status-early-orange">
</p>

<p align="center">
  <a href="#highlights">Highlights</a> ·
  <a href="#benchmarks">Benchmarks</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#faq">FAQ</a> ·
  <a href="docs/ARCHITECTURE.md">Architecture</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="README.vi.md">Tiếng Việt</a>
</p>

<p align="center">
  <img src="docs/assets/dock.gif" width="800" alt="The Dock slides up when the pointer reaches the bottom of the screen and magnifies its icons"><br>
  <sub>Recorded on Windows 10 with the fixed look: the live glass hides itself from every capture tool.</sub>
</p>

---

**Vitrine is a second shell that sits next to Windows instead of replacing it.** Every component is a small native Rust
program. Nothing is injected into Explorer, nothing needs administrator rights, and quitting it gives you back exactly the
desktop you had.

> [!NOTE]
> **Early release.** Developed and tested on one machine: Windows 10 LTSC 2021 (build 19044), a 1080p 60 Hz display at 100%
> scaling. One contributor runs it on Windows 11 25H2 at 4K and 200% scaling; beyond that, Windows 11 and multiple monitors
> are not tested yet.

## Highlights

<table>
<tr>
<td width="50%" valign="top">

### Fast where you feel it
Launchpad opens in **~18 ms**, a new Files window shows in **~32 ms**, and a filename search over **one million** names
answers in **~5 ms**. Idle components use **0% CPU**. Every number below comes from a harness in this repository.

</td>
<td width="50%" valign="top">

### Glass that is actually live
Blur, refraction, dispersion and highlights of whatever is behind the panel, at the display's refresh rate, for about
**0.17 ms of GPU time per 1080p frame**. Live glass is the default; a fixed look is one switch away when you share your
screen.

</td>
</tr>
<tr>
<td width="50%" valign="top">

### Coexists, never takes over
Explorer and the Windows shell keep running. Hiding the taskbar is optional, and a guard process brings it back even if
the Dock crashes or is killed. **Ctrl+Alt+Shift+Backspace** closes everything.

</td>
<td width="50%" valign="top">

### Public APIs only
No DLL injection, no patched system files, no kernel driver, no undocumented hooks. Screen pixels used for the glass stay in
GPU and process memory: they are never written to disk or sent anywhere.

</td>
</tr>
</table>

## Features

| | Component | What it does |
|:--:|---|---|
| 🧭 | **Dock** | Magnification, a dot per open window, live previews with close buttons, folder stacks, drag to pin, drop files on apps, Trash, smart auto-hide, optional replacement of the Windows taskbar |
| 🔲 | **Menu bar** | Control Center (network, microphone, stay awake, dark mode, display brightness, volume per app with the wheel, now playing, screenshots), calendar, system stats, optional notification icons |
| 🔎 | **Search** | Apps, files, calculator; typo tolerant, accent-insensitive Vietnamese and CJK; its own index next to Windows Search |
| 🗂️ | **Files** | Tabs, dual pane, folder compare and sync, Quick Look, column view, color tags, batch rename with undo, drive overview, a sort order per folder |
| 🚀 | **Launchpad** | Even icons, groups by dragging, most used first, type to filter; the Windows key can open it instead of Start |
| 🪟 | **Overview** | All windows with live thumbnails, windows of the current app, hot corners |
| 💎 | **Glass engine** | Live blur, refraction, dispersion and highlights; wallpaper and solid fallbacks; Remote Desktop and battery aware |
| ⚙️ | **Settings** | Live material preview; every change applies at once to every component; English, Vietnamese and Russian |

## Benchmarks

<p align="center"><img src="docs/assets/benchmarks.png" width="100%" alt="Vitrine opens folders 6.7 times faster than File Explorer and searches file names up to 50 times faster than Windows Search"></p>

Medians on one machine (Xeon E3-1240 v5, GTX 1080 Ti, 24 GiB, Windows 10 19044, 1080p 60 Hz), full profile, all suites
built from the same commit. Native and Vitrine rows are compared only when both runs were on that build and the machine was
quiet; outliers are kept, and anything that could not be measured is reported as N/A.

| Case | Windows | Vitrine | |
|---|--:|--:|:--:|
| Files: open a folder of 1,000 files, first items on screen | 417 ms | **63 ms** (48 ms resident) | 6.7× faster |
| Files: open a folder of 100,000 files, every entry listed | 480 ms | **213 ms** | 2.3× faster |
| Search 10,000 files: exact name | 9.5 ms | **1.0 ms** | 9.7× faster |
| Search 10,000 files: prefix | 43.8 ms | **1.5 ms** | 30× faster |
| Search 10,000 files: substring | 54.9 ms | **1.1 ms** | 50× faster |
| Search 10,000 files: Vietnamese without accents | 42.3 ms | **2.5 ms** | 17× faster |
| Search 10,000 files: no result | 3.2 ms | **2.7 ms** | 1.2× faster |
| Window switch from the Dock / taskbar, 10 windows | 28.0 ms | **23.7 ms** | on par (not significant) |

| Vitrine only | Median |
|---|--:|
| Launchpad opens (resident) · closes | 17.7 ms · 13.7 ms |
| Search panel, hotkey to composed frame | 46 ms |
| Search one million names, common word · Vietnamese | 4.9 ms · 9.4 ms |
| Glass, GPU time per 1080p frame | 0.17 ms |
| Glass over an animation, frame interval (60 Hz) | 16.66 ms |
| CPU while idle: Dock · Launchpad (hidden) · Search (hidden) | 0.04% · 0% · 0% |
| Private working set while idle: Dock · Launchpad · Search | 17 · 41 · 25 MiB |

```mermaid
xychart-beta
    title "Filename search, 10,000 files (ms, lower is better)"
    x-axis ["exact", "prefix", "substring", "Vietnamese", "CJK"]
    y-axis "ms" 0 --> 60
    bar [9.5, 43.8, 54.9, 42.3, 42.8]
    bar [1.0, 1.5, 1.1, 2.5, 1.5]
```
<sub>First bar: Windows Search. Second bar: Vitrine. Windows Search is measured across processes and Vitrine inside its own process,
and the two do not offer the same features.</sub>

<details>
<summary><b>Method and caveats</b></summary>

- Latencies are software-estimated (message or process start to the first presented frame, about 1 ms polling); there is no
  input-to-photon measurement.
- Warm file-system cache; process-cold starts are single observations per run.
- One machine and one GPU driver. On this driver, creating a Direct3D 11 device takes about 200 ms, which is why the
  components stay resident and share one device per thread.
- The harness is in [`apps/benchmark`](apps/benchmark): `benchmark baseline`, the `custom-*` suites and `benchmark report`
  reproduce every number on your own machine.

</details>

## Quick start

### Install

Download from [Releases](https://github.com/lekhai0123/vitrine-shell/releases/latest):

- **`Vitrine-0.1.2-setup.exe`**: installs for your account only, into `%LOCALAPPDATA%\Programs\Vitrine`. No administrator
  rights; adds a Start menu entry and an uninstall entry in *Settings › Apps*. Your settings are kept on removal.
- **`Vitrine-0.1.2-portable.zip`**: unzip anywhere and run `vitrine.exe`.

> [!IMPORTANT]
> The files are not code-signed yet, so Windows SmartScreen warns on first run: choose *More info › Run anyway*.
> Each release lists SHA-256 checksums to compare with `Get-FileHash`.

### Build from source

Requirements: Windows 10, [Rust](https://rustup.rs) (edition 2024), Visual Studio 2022 Build Tools with the Windows SDK.

```powershell
git clone https://github.com/lekhai0123/vitrine-shell
cd vitrine-shell
cargo build --release --workspace
.\target\release\vitrine.exe            # menu bar, Dock, Search, Launchpad and Files
.\target\release\vitrine.exe --quit     # stop everything and give the desktop back
.\target\release\vitrine.exe --safe     # no glass, no capture
.\scripts\package.ps1                   # installer and portable zip in dist\
```

| Shortcut | Action |
|---|---|
| <kbd>Alt</kbd> + <kbd>Space</kbd> | Search (configurable) |
| <kbd>Win</kbd> | Launchpad, when *Settings › Shortcuts › Windows key opens Launchpad* is on (<kbd>Ctrl</kbd> + <kbd>Esc</kbd> still opens Start) |
| <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>A</kbd> | Launchpad |
| <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>↑</kbd> / <kbd>↓</kbd> | All windows / windows of the current app |
| <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>D</kbd> | Show desktop |
| <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>Shift</kbd> + <kbd>Backspace</kbd> | Emergency quit |

Nothing starts with Windows unless *Settings › General › Start with Windows* is on. Settings live in `%LOCALAPPDATA%\Vitrine`.

## How it works

```mermaid
flowchart LR
    S["vitrine.exe<br/>supervisor"] --> M["menu-bar.exe<br/>Control Center, tray icons"]
    S --> D["dock.exe<br/>+ taskbar guard"]
    S --> Q["search.exe<br/>index + engine"]
    S --> L["launchpad.exe<br/>resident"]
    S --> F["vitrine-explorer.exe<br/>resident"]
    M & D & Q & L & F --> G[["glass-engine<br/>D3D11 · DirectComposition"]]
    G --> C["Desktop Duplication<br/>(live background)"]
    G --> W["Wallpaper / solid<br/>(fixed look)"]
```

- **One process per component.** A crash stays contained; the supervisor restarts it, falls back to a safe mode after
  repeated crashes, and the taskbar guard restores Windows' own taskbar.
- **Glass engine.** The panel excludes itself from capture, reads the desktop behind it through Desktop Duplication, and
  blurs, refracts and composes it on the GPU. When something must appear in screenshots, it switches to a fixed look.
- **Resident and ready.** Launchpad and Files wait hidden, so opening them is showing a window that is already drawn.

More in [ARCHITECTURE.md](docs/ARCHITECTURE.md) (Vietnamese).

## FAQ

<details>
<summary><b>Does it replace explorer.exe or the Windows shell?</b></summary>

No. It runs next to it and can be closed at any time. Explorer is never patched, injected or stopped.
</details>

<details>
<summary><b>Does it work on Windows 11?</b></summary>

It starts and runs there: a contributor uses it on Windows 11 25H2 (build 26200) with a 4K display at 200% scaling, and
the Russian translation was made on that machine. It has not been tested there feature by feature, so reports are very
welcome.
</details>

<details>
<summary><b>Why does the live glass not appear in recordings or screen sharing?</b></summary>

To see what is behind it, a live panel must exclude itself from capture, and Windows applies that to every capture tool
alike. Win+Shift+S works anyway (the glass holds its last frame for the shot). Before recording or sharing your screen,
tick **Visible when sharing** in the Vitrine menu of the menu bar (or *Fixed look* in Settings): the panels then show
a fixed frosted look that every capture tool sees.
</details>

<details>
<summary><b>Where is the system tray?</b></summary>

The Dock's tray button shows Windows' own notification area. An experimental option also mirrors notification icons into
the menu bar, using the documented messages programs send to the taskbar.
</details>

<details>
<summary><b>How is it different from Electron, Tauri or WebView-based shells?</b></summary>

Every pixel is drawn with Direct3D 11, Direct2D and DirectComposition. No browser engine is loaded, which is where the
memory and latency numbers above come from.
</details>

<details>
<summary><b>Does Vitrine use the network?</b></summary>

Only for updates, and only if you agree when it first asks (*Settings › General › Updates* changes it). Once a day it
asks GitHub for the latest release; nothing about you or your computer is sent. When there is a new version, it asks
before installing, downloads the installer from the release, checks it against the SHA-256 GitHub publishes, installs
it quietly and starts again.
</details>

<details>
<summary><b>Is it affiliated with Apple or Microsoft?</b></summary>

No. It contains no Apple code, fonts, icons or artwork.
</details>

## Known limitations

Primary display only. Sleep and resume, session lock, display changes and 150% scaling were only simulated; Remote Desktop
and real screen readers are untested (the UI Automation tree, including sliders, was checked with scripts). The live glass
over moving content costs a few percent of one core; the Performance preset and a hidden Dock cost close to nothing.

## Contributing

Bug reports with your Windows build, GPU, display scaling and refresh rate help most, especially from Windows 11 and
multi-monitor setups: use the [bug report form](https://github.com/lekhai0123/vitrine-shell/issues/new/choose). Issues
labelled [good first issue](https://github.com/lekhai0123/vitrine-shell/labels/good%20first%20issue) are a gentle start;
[CONTRIBUTING.md](CONTRIBUTING.md) explains the build, the checks and the ground rules.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option. Unless you state
otherwise, any contribution you intentionally submit for inclusion is dual licensed as above, without additional terms.

<sub>macOS, Finder, Spotlight, Launchpad and Mission Control are trademarks of Apple Inc. Windows is a trademark of Microsoft.
They are named here only for comparison.</sub>
