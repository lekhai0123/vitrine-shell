# Security policy

## Supported versions

Only the [latest release](https://github.com/lekhai0123/vitrine-shell/releases/latest) gets fixes. Installed copies
update themselves after asking (*Settings › General › Updates*).

## Reporting a vulnerability

Please do not open a public issue. Report it privately through
[**Report a vulnerability**](https://github.com/lekhai0123/vitrine-shell/security/advisories/new) on the repository's
*Security* tab, with the steps to reproduce, the version and your Windows build.

Things that matter most here:

- the updater (`apps/vitrine/src/update.rs`): what it downloads, the SHA-256 check, how the installer is started;
- the installer and uninstaller (`apps/setup`): what they write, start or delete;
- anything that lets another program or a file make Vitrine run code, open something, or reveal data it should not
  (file names, window titles, search terms).

You will get a reply as soon as possible. Once a fix is released, the advisory is published with credit to you, unless
you prefer otherwise.
