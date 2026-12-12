# link-downloader-rust

[简体中文](README.md) · **English** · [Downloads](https://github.com/JeffeyChou/link-downloader-rust/releases/latest) · [Tested features and limits](docs/STATUS.md)

Paste a video, gallery or cloud link into Gopeed and choose the files to download. Gopeed manages the queue, destinations, pause and resume. A local Rust service handles login, link resolution, private cloud transfers and verification. You can also use the standalone `dl` CLI, JSON API or Python SDK.

## Start with Gopeed

Download **0.5.0** for your computer. The setup app includes the paired extension template. It detects Gopeed Desktop, yt-dlp and FFmpeg, downloads only missing components and verifies their SHA-256 digests. You need internet access for missing tools. No Rust or Python setup is required.

| Platform | Installer | First launch |
| --- | --- | --- |
| Windows x64 | [EXE](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.0/dl-bridge-0.5.0-windows-x64.exe) | Run setup and leave pairing enabled on the last page |
| macOS Apple Silicon | [DMG](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.0/dl-bridge-0.5.0-macos-arm64.dmg) | Drag Link Downloader to Applications, open it and choose Install or upgrade |
| macOS Intel | [DMG](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.0/dl-bridge-0.5.0-macos-x64.dmg) | Same as above |
| Linux x64 | [DEB](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.0/dl-bridge-0.5.0-linux-x64.deb) · [RPM](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.0/dl-bridge-0.5.0-linux-x64.rpm) | Install and launch Link Downloader from the app menu |
| Linux ARM64 | [DEB](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.0/dl-bridge-0.5.0-linux-arm64.deb) · [RPM](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.0/dl-bridge-0.5.0-linux-arm64.rpm) | Same as above |

After setup, look for **dl bridge** in Gopeed → Extensions. Paste a link into a new task and select the files. Sign in with a QR code or browser if prompted. If the extension is missing, install from the paired folder shown by the installer. Click Install five times to reveal the folder option. This folder contains a private token.

**Upgrading from 0.4.x** — Finish downloads, save extension settings and remove the previous extension from Gopeed first. Approve replacement of the old service and select startup at sign-in again. If you did not enable startup, run the launcher again after a restart.

Linux packages target Ubuntu 24.04 or compatible glibc. Missing Gopeed on Linux requires `sudo` and APT or DNF. Browsers and gallery-dl remain optional separate installs. You can also use the [portable builds](https://github.com/JeffeyChou/link-downloader-rust/releases/latest) with `Install.cmd`, `Install.command` or `./install.sh`. See [setup, updates and removal](docs/installation.md) and [checksums](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.0/SHA256SUMS). Windows publisher signing and Apple notarization require certificates and are unavailable for this build.

<details>
<summary>Build from source, upgrade or install only the extension</summary>

Use stable Rust 1.95+ and a native build toolchain. In a Windows source checkout use `.\dl.cmd`.

```sh
git clone https://github.com/JeffeyChou/link-downloader-rust.git
cd link-downloader-rust
cargo build --locked --release -p dl-cli
./dl gopeed setup
```

For manual pairing, keep `./dl serve` running and enter its endpoint and token in the extension settings. Install the extracted [extension-only ZIP](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.0/dl-bridge-0.5.0.zip) or use the Git URL below. See the [Gopeed guide in Chinese](docs/gopeed.md).

```text
https://github.com/JeffeyChou/link-downloader-rust#gopeed/dl-bridge
```

</details>

## Supported links

| Source | What you can do in Gopeed |
| --- | --- |
| Quark, Baidu, 123 Cloud, MEGA | Browse a share and select files. Quark supports personal folders and multiple accounts. Personal Baidu and 123 folders still need live account testing. MEGA shares are decrypted and verified locally. |
| Bilibili, YouTube | Select parts, favorites or playlist items. Append `#dl-ass` to a BV link for ASS comments, or `#dl-clip=10-30` to a video URL for a clip from 10 to 30 seconds. |
| Douyin, Xiaohongshu, WeChat Channels, X, Instagram, public Telegram posts | Select videos and gallery items when available. Sign-in, region and provider restrictions apply. |
| Other web pages | Append `#dl-media` to discover static or dynamically loaded media. Dynamic discovery and browser sign-in require a local Chromium-based browser. |
| Direct links, HLS, magnets and torrents | Use Gopeed's built-in transfers and queue settings. |

The per-file cloud connection setting defaults to `0` for automatic tuning. Set `1–16` for a fixed ceiling. Baidu stays at one connection. Pasted links have no default file size cap. Private transfers may need an extra file's worth of free space. Authorized cloud saves can consume Quark or 123 quota and leave a copy in your account.

## Standalone CLI

```sh
./dl 'https://example.org/archive.zip' -o ./downloads --max-bytes 4G
./dl 'VIDEO_URL' -q balanced --allow-unknown
./dl tui --url 'SHARE_URL' -o ./downloads
./dl login quark --account second
./dl account check quark --account second
./dl account use quark second
./dl tasks
./dl resume TASK_ID
./dl api describe
```

Replace example URLs and IDs with your own. The CLI defaults to a 1 GiB budget, including when `--allow-unknown` is set. Ctrl+C preserves checkpoints. Resume checks the source before appending bytes. Add `--json` to everyday commands for scripts.

## Documentation and development

- [Cloud and login (中文)](docs/cloud.md) · [Site support](docs/sites.md) · [Media](docs/media.md) · [BitTorrent](docs/torrent.md)
- [Rust core (中文)](docs/rust-core.md) · [JSON API and Python SDK](docs/api.md) · [Jobs and events](docs/jobs.md)
- [Verification scope](docs/formal-checks.md) · [Build and release checks](docs/STATUS.md#development-checks)

Download only content you are authorized to access and save. The local `DL_HOME` directory may contain credentials, signed URLs and tokens. Gopeed history can include passcodes or MEGA keys. Redact these details from issue reports and include the error code, version and reproduction steps.

## License

This project is licensed under the [GNU GPL v3.0 (GPL-3.0-only)](LICENSE).
