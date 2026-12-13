# Desktop installation and maintenance

Download the [latest release](https://github.com/JeffeyChou/link-downloader-rust/releases/latest) for your OS and CPU. The native installer and portable launcher both use the same Rust companion. Each contains an unpaired template. The private copy and paired extension are created locally under `DL_HOME/gopeed-install-PORT`.

- On Windows x64, run the EXE, then leave the pairing option checked. Use the Start menu to run setup again or fetch an update. PowerShell and WScript.Shell are needed for optional login startup.
- On macOS, open the DMG, drag Link Downloader to Applications, then open the app. Use **Manage** for updates and removal. The CLI is at `/Applications/Link Downloader.app/Contents/Helpers/dl`.
- On Linux, install the DEB with APT or the RPM with DNF. Open Link Downloader from the app menu as a regular user. The CLI is `dl-bridge`. Binaries are built on Ubuntu 24.04. Older glibc, musl and non-desktop systems may need a source build or manual pairing.
- For portable use extract the complete ZIP or tar.gz, then run `Install.cmd`, `Install.command` or `./install.sh`. On Windows use `.\dl.exe` in place of `./dl`.

When prompted, choose whether to start the companion at desktop login. Confirm that **dl bridge** is enabled in Gopeed Desktop 2.0. If the handoff fails, use Extensions → Install from folder. Click Install five times to reveal that option. Do not share the paired folder or its manifest.

## Dependency policy

The interactive launcher and the native setup app check for Gopeed Desktop, yt-dlp and FFmpeg. The [pinned files and SHA-256 digests](../crates/dl-cli/src/dependencies.json) refer to [Gopeed Desktop 2.0.0](https://github.com/GopeedLab/gopeed/releases/tag/v2.0.0), [yt-dlp 2026.12.06](https://github.com/yt-dlp/yt-dlp/releases/tag/2026.12.06) and third-party FFmpeg builds. Linux uses [FFmpegBin 9.0.2](https://github.com/Tyrrrz/FFmpegBin/releases/tag/9.0.2) for glibc 2.39 compatibility. Windows and macOS use [FFmpegBin 9.1](https://github.com/Tyrrrz/FFmpegBin/releases/tag/9.1). The installer verifies each download and the extracted FFmpeg executable. It installs no package manager. The download sources and local profile must be trusted.

Gopeed detection checks common install locations or protocol registration. It can miss portable or custom installations and does not verify the desktop version. Windows uses the official user installer. macOS copies the app to `~/Applications`. On Linux only the package manager needs elevation via sudo. If your distribution lacks APT or DNF, install Gopeed manually. Media executables live in `DL_HOME/tools`. Explicit `DL_YTDLP` and `DL_FFMPEG` overrides take precedence over private copies and PATH. The installer leaves working tools untouched. Browsers and gallery-dl remain optional separate installs.

For offline pairing or an existing portable Gopeed installation, use `gopeed install` without `--with-deps`. Downloads, background startup, status and doctor never provision dependencies. If a dependency check fails, run doctor and retry, or supply a trusted executable via an override. Never bypass a checksum mismatch.

```sh
./dl doctor
./dl gopeed dependencies --media-only
./dl gopeed install --with-deps --at-login
./dl gopeed status
./dl gopeed update --check
./dl gopeed update --no-open
./dl gopeed update
```

## Updates and removal

The updater compares the bridge version embedded in the invoking executable with the latest stable GitHub release. It checks the asset digest from the release API and opens the installer unless `--no-open` was specified. The installer is retained under `DL_HOME/updates`. Finish downloads and merges, save extension settings and remove the old extension in Gopeed before switching. Gopeed can retain a previous development folder. Approve replacement of the running service and select login startup again. The explicit equivalent is `./dl gopeed install --with-deps --replace --at-login`.

For removal, use the macOS app's Manage menu, Windows Installed Apps, or `./dl gopeed uninstall --stop` from a separate executable. On Linux run `dl-bridge gopeed uninstall --stop` as your desktop user before removing the system package `link-downloader-rust`. Remove dl bridge from Gopeed separately. Silent Windows package removal only removes installer files.

Without `--stop`, removal refuses a running companion. Replacement and removal check for active cloud reads. These checks cannot establish that the entire Gopeed queue is idle. A modified directory or locked binary may remain. Check `retained` and only delete leftover files you recognize. The installer leaves downloads, partial files, credentials, media tools, Gopeed itself, and pre-0.5 installation directories intact. Custom profiles and ports need their original `--data` and `--port`.

## Release integrity and publisher credentials

Compare downloads with SHA256SUMS. For tag-triggered releases GitHub Actions also creates build provenance. To check a file with GitHub CLI, use `gh attestation verify FILE --repo JeffeyChou/link-downloader-rust`. This authenticates the build workflow and artifact digest. Windows publisher trust and Apple Gatekeeper require separate credentials.

For future tag pushes, configure the following repository secrets only in GitHub Actions. Never put private keys or passwords in source, logs or issues. Use ephemeral hosted runners. Manual backfills do not load signing credentials.

| Platform | Repository secret names | Purpose |
| --- | --- | --- |
| Windows | `WIN_PFX`, `WIN_PFX_PASSWORD` | Base64 certificate bundle with exportable code-signing key and password. Sign and verify the CLI and Inno Setup package with SignTool. |
| macOS | `MAC_P12`, `MAC_P12_PASSWORD`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID` | Base64 Developer ID Application identity, import password, Apple account, app-specific password and team ID. Sign the helper, app and DMG, submit the DMG for notarization and staple the ticket. |

Absent credentials produce packages without publisher signing. A partial configuration or a signing or notarization failure blocks that release. Hardware-backed and remote signing providers need separate integration.
