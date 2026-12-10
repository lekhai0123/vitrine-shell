# Changelog

All notable changes to Vitrine. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions
follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Changed
- Live glass is the default look for new installs (it was the fixed look). Settings already saved keep their choice.
  For recording or screen sharing, *Visible when sharing* in the Vitrine menu switches to the fixed look, which every
  capture tool sees.

### Added
- Files as the default file manager, on request (*Settings › General › File manager*, off by default): folders and
  drives opened from the desktop and from other programs, Win+E and This PC open in Vitrine's Files. Only keys of this
  user (HKCU) are written; turning it off, uninstalling, or a missing Files removes them. Open and Save dialogs, and
  folders that a program opens through Explorer directly, stay Windows'. A folder Files cannot open goes to Explorer.
- Files: an address bar at the top, as in Explorer: each folder of the path is a button, a click anywhere else in it
  edits the path (all of it selected), a right click copies or edits it. The path left the status bar.
- Text fields (renaming, the address, filters, Launchpad and Search): Ctrl+Left/Right move by words and Ctrl+Shift
  selects by words, Ctrl+Delete deletes the next word, Ctrl+Z undoes, a double click selects the word and a third click
  all of it. Words end where letters, punctuation and spaces meet, as in Windows.
- Dock: a *fixed* style, in *Settings › Dock › Style* and the dock's menu (*Fixed bar*): a glass bar along the whole
  bottom edge with the icons in the middle, like the Windows taskbar. It is always in sight and keeps its space, so
  maximised windows and web pages end above it; icons still grow under the pointer. Only the wallpaper is ever
  behind it, so its glass is made from the wallpaper: it looks the same as live glass and also shows in screenshots,
  recordings, screen sharing and Remote Desktop. Over an animated wallpaper (Wallpaper Engine, Lively) it takes one
  frame of the screen behind it instead and holds it, so it still shows there; a new wallpaper or a screenshot takes
  a fresh frame.
- Menu bar: an *integrated* place, in *Settings › Menu Bar › Place*: its contents move to the bottom corners. On the
  left the Vitrine menu and CPU and memory; on the right a ^ button for the notification icons, network, volume and
  battery, and the time over the date, as on the Windows taskbar. With the fixed dock they sit on its glass in one
  bar; beside the floating dock each corner is a rounded pill of the dock's liquid glass. Panels open upwards. The
  application's name is not shown there.
- Menu bar: the notification icons that do not fit open in a grid, as in the Windows taskbar's overflow, instead of a
  list with submenus: the name shows under the pointer, a left click opens the program, a right click its own menu.
  It hangs centred on the chevron, without a shadow, and stays open while a program's menu opened from it is up;
  it closes on a click outside it, on the bar, or on the chevron again.
- Dock: *Lock Dock*, in the dock's right-click menu and in *Settings › Dock*, keeps the dock in sight (it never
  hides); unlocking brings back the hiding it had before.
- Russian translation, chosen by Auto on a Russian Windows; the language list in Settings is now built from the
  languages Vitrine knows, so adding one takes fewer changes. Thanks
  [@vadzimshpak](https://github.com/vadzimshpak) ([#5](https://github.com/lekhai0123/vitrine-shell/pull/5)).
- First report from Windows 11: 25H2 (build 26200), 4K at 200% scaling (in #5).

### Fixed
- Fixed dock with the integrated menu bar: clicking a dock icon (and other things that raise the dock) covered both
  corners for a moment or until the next refresh. The dock's windows now always stay below the corners.
- Dock: with *Reserve screen space* on, quitting the dock kept the space reserved (it registered again instead of
  leaving); maximised windows now get it back at once.
- Menu bar: fullscreen videos, games and presentations were covered at the top. The bar now goes out of sight while
  the window in front covers the screen, including one that goes fullscreen without a change of focus, as the dock
  does; Explorer's own notice of fullscreen windows does not reach it while the Windows taskbar is hidden.
- Menu bar: right-clicking some notification icons showed no menu. Programs that ask where their icon is
  (`Shell_NotifyIconGetRect`) to place a menu got an error while the Windows taskbar was hidden; the menu bar now
  answers with the icon's place in the bar.
- Menu bar: programs using NOTIFYICON_VERSION 3 (Qt programs such as Garena) now get the `WM_CONTEXTMENU` and
  `NIN_SELECT` that Explorer sends them; right-clicking their icon opened nothing.
- Menu bar: a program started from Start or Task Manager (Tailscale, for one) could register its icon with Explorer's
  hidden taskbar, which had come ahead of the menu bar for up to three seconds; the bar then got only later updates,
  without the message for clicks. It now gets ahead again as soon as another window comes to the front.
- Menu bar: changing or deleting an icon the bar never saw added now fails, as it does with Explorer. Programs such as
  Tailscale answer that failure by adding their icon again in full; before, the bar said yes and the icon showed up
  late or not at all, without the message for clicks.
- Menu bar: Explorer brings its hidden taskbar ahead of the bar whenever it changes its own icons, so a program's
  next call went there: Tailscale deletes a stale icon and adds its own right after, and the add landed in Explorer.
  Icons added to the bar now stay with the bar: Explorer is told about one only when its program shows a
  notification (which Explorer displays), a quarter of a second later, and programs add their icons to Explorer again
  when the bar stops, as after an Explorer restart.
- Menu bar: white notification icons made for the dark taskbar (speaker, network, Meet Now, many apps' own) are drawn
  in the text colour on a light bar instead of vanishing; coloured icons and coloured parts stay as they are.

## [0.1.2] - 2026-12-04

### Fixed
- Dock: a click sometimes left the window behind the others (it was restored before it was brought to the front), and
  Windows' focus rules could refuse it with nothing else tried; the Alt+Tab switch now takes over.
- Dock: repeated clicks on an icon alternate reliably between bringing the window in front and minimising it; what is in
  front is read at the moment of the click, and a dialog of the app counts as the app.
- Dock: a window that does not close from the preview within three seconds comes to the front, to show its question.
- Dock: a file dragged over a running app's icon and held there brings its window to the front, so it can be dropped
  exactly where it belongs in the app; with several windows the preview opens, and holding the file on one of them
  brings that one, as on the Windows taskbar.
- Dock: files dropped on an app pinned from the applications folder (VS Code, for one) open in it instead of being
  refused; packaged (Store) apps receive them through their documented file activation.
- Dock: pins of Vitrine's own programs (Files, Search, Launchpad, Settings) follow the copy that is running, so after
  installing or moving Vitrine a pin lights up for its windows instead of a second icon appearing beside it.

### Changed
- Launchpad and Search find apps more like the Start menu: by the name of their program too ("cmd" finds Command
  Prompt, ahead of shortcuts that merely start cmd.exe), the shorter of two equal names first ("command p" gives
  Command Prompt before Command Palette), and in Launchpad the apps you start often first among close matches.
- Launchpad: one Esc closes it while searching (it cleared the search first).

### Added
- Dock: resting the pointer on a window in the preview shows that window at its place and size over a dimmed screen,
  as on the Windows taskbar; moving to another thumbnail switches at once, leaving the preview ends it. Drawn with the
  documented DWM thumbnail API; nothing is captured or stored.
- Updates: after asking once, Vitrine checks GitHub daily for a new release; it asks before installing, verifies the
  installer against the SHA-256 GitHub publishes, installs quietly and restarts. *Settings › General › Updates* has the
  switch and *Check now*. Copies not made by the installer open the release page instead.
- Icons for every program: Vitrine, Files, Launchpad, Search, Settings, Overview and the installer, in Start, the
  taskbar, Alt+Tab and Explorer. `scripts/icons.py` draws them; the build embeds them without a resource compiler.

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

[Unreleased]: https://github.com/lekhai0123/vitrine-shell/compare/v0.1.2...HEAD
[0.1.2]: https://github.com/lekhai0123/vitrine-shell/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/lekhai0123/vitrine-shell/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/lekhai0123/vitrine-shell/releases/tag/v0.1.0
