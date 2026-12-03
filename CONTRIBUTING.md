# Contributing to Vitrine

Thanks for helping. Reports from machines other than the one Vitrine was developed on are the most valuable thing right
now: **Windows 11, other display scaling, several monitors, laptops on battery, other GPUs.**

## Reporting a bug

Use the [bug report form](https://github.com/lekhai0123/vitrine-shell/issues/new?template=bug_report.yml). The log at
`%LOCALAPPDATA%\Vitrine\vitrine.log` helps; it records start, stop, failures and crashes only, never window titles, file
names or search terms. Please check it before attaching anyway.

If Vitrine leaves your desktop in a bad state, **Ctrl+Alt+Shift+Backspace** or `vitrine.exe --quit` stops everything and
gives the Windows taskbar back.

## Building

Requirements: Windows 10 or 11, [Rust](https://rustup.rs) (edition 2024), Visual Studio 2022 Build Tools with the Windows
SDK.

```powershell
cargo build --release --workspace
.\target\release\vitrine.exe          # menu bar, Dock, Search, Launchpad and Files
.\target\release\vitrine.exe --quit
.\scripts\package.ps1                  # installer and portable zip in dist\
```

Set `VITRINE_DATA` to a scratch folder to try changes without touching your own settings, and `VITRINE_TIMING=1` to log
how long each start-up step takes.

## Before a pull request

```powershell
cargo fmt
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Ground rules

These are what makes Vitrine safe to run next to Windows; changes that break them cannot be merged.

- **Public, documented Windows APIs only.** No DLL injection, no patched system files, no kernel drivers, no undocumented
  hooks as a requirement.
- **Coexistence.** Explorer keeps running; anything that hides or changes part of Windows must be optional, off by default
  where it matters, and undone when Vitrine stops or crashes.
- **No administrator rights**, and nothing that changes the system for other users.
- **Privacy.** Screen pixels used for the glass stay in GPU and process memory. Nothing is sent over the network, and logs
  never contain what the user does.
- **Measured, not claimed.** Performance claims come from `apps/benchmark`, on the same build for both sides; what cannot
  be measured is reported as N/A. Never paste numbers you did not measure.
- **Tests never press global keys.** Drive windows with messages (`PostMessage`, UI Automation) so a test cannot type into
  whatever else is in front.

## Code style

- `unsafe` blocks carry a `// SAFETY:` comment saying why they are sound.
- Comments say why, not what; keep them short.
- Every user-visible string goes through `ui::lang::t` and gets a Vietnamese translation (Settings has a test for its own).
- One topic per pull request; describe what you measured or tested.

## Licence

By contributing you agree that your work is dual licensed under MIT OR Apache-2.0, like the rest of the project, without
additional terms.
