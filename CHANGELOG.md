# Changelog

All notable changes to Vitrine. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions
follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.1.1] - 2026-12-04

### Fixed
- The installer opened no window: its first question had no owner to size and focus itself on, so setup ended as if
  *Cancel* had been chosen.
- Files: hovering a drive in the sidebar highlights the whole row, including the usage numbers under its bar.

### Changed
- Setup uses ordinary Windows dialogs with Vitrine's icon: a welcome page (what is installed and where, *Show details*,
  *Start Vitrine when setup is done*), a progress bar and a finish page. The uninstaller works the same way.

### Added
- A benchmark card at the top of the README's benchmark section.

## [0.1.0] - 2026-12-04

First public release.

### Added
- **Dock:** magnification, a dot per open window, live previews with close buttons, folder stacks, drag to pin, drop files
  on apps, Trash, smart auto-hide, optional replacement of the Windows taskbar with a guard that always brings it back.
- **Menu bar and Control Center:** network, microphone, stay awake, dark mode, display brightness (DDC/CI), volume per app
  with the wheel, now playing, screenshots, calendar, system stats, optional notification icons (experimental).
- **Search:** apps, files and a calculator; typo tolerant; Vietnamese without accents and CJK; its own index next to
  Windows Search.
- **Files:** tabs, dual pane, folder compare and sync, Quick Look, column view, color tags, batch rename with undo, drive
  overview, a sort order per folder.
- **Launchpad**, **Overview**, hot corners, and an optional Windows key that opens Launchpad.
- **Glass engine:** live blur, refraction, dispersion and highlights through Desktop Duplication, with wallpaper and solid
  fallbacks, Remote Desktop and battery awareness.
- **Settings** in English and Vietnamese, applied live to every component.
- Per-user installer (no administrator rights) and portable zip; `scripts/package.ps1` builds both.
- Benchmark harness (`apps/benchmark`) comparing every measured case with the native Windows shell on the same build.

[Unreleased]: https://github.com/lekhai0123/vitrine-shell/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/lekhai0123/vitrine-shell/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/lekhai0123/vitrine-shell/releases/tag/v0.1.0
