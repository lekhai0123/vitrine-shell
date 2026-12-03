# Package manifests

Ready-to-submit manifests for Windows package managers. They point at the release files on GitHub and carry their SHA-256,
so they change with every release.

| Manager | File | Installs |
|---|---|---|
| [winget](https://github.com/microsoft/winget-pkgs) | `winget/manifests/l/lekhai0123/Vitrine/<version>/` | `Vitrine-<version>-setup.exe`, per user, silently with `--quiet` |
| [Scoop](https://scoop.sh) | `scoop/vitrine.json` | `Vitrine-<version>-portable.zip` |

## For a new release

1. Run `scripts\package.ps1` and publish the release; note the SHA-256 it prints.
2. **winget:** copy the version folder to the new version, change `PackageVersion`, `ReleaseDate`, `InstallerUrl`,
   `InstallerSha256` and `ReleaseNotesUrl`.
3. **Scoop:** change `version`, the `url` and the `hash` (lower case), or let Scoop's `checkver`/`autoupdate` do it.

## Submitting

- **winget:** validate and test locally, then open a pull request to `microsoft/winget-pkgs` with the version folder
  under `manifests/l/lekhai0123/Vitrine/`:

  ```powershell
  winget validate --manifest packaging\winget\manifests\l\lekhai0123\Vitrine\0.1.1
  winget install --manifest packaging\winget\manifests\l\lekhai0123\Vitrine\0.1.1
  ```

  [`wingetcreate`](https://github.com/microsoft/winget-create) can submit it: `wingetcreate submit <folder>`.
- **Scoop:** a bucket of our own (a repository named `scoop-vitrine` holding `vitrine.json`) works at once:
  `scoop bucket add vitrine https://github.com/lekhai0123/scoop-vitrine` then `scoop install vitrine`. The shared
  `extras` bucket takes applications with a pull request once the project is better known.

The installer needs no administrator rights (`Scope: user`, `ElevationRequirement: elevationProhibited`); its uninstall
entry is `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Vitrine`, the `ProductCode` winget uses to find it.
