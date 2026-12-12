# link-downloader-rust

[简体中文](README.md) · **English** · [Downloads](https://github.com/JeffeyChou/link-downloader-rust/releases/latest) · [Tested features and limits](docs/STATUS.md)

Paste a video, gallery or cloud link into Gopeed and choose the files to download. Gopeed manages the queue, destinations, pause and resume. A local Rust service handles login, link resolution, private cloud transfers and verification. You can also use the standalone `dl` CLI, JSON API or Python SDK.

## Start with Gopeed

Install Gopeed Desktop 2.0 and download the **0.4.2 package** for your computer. Each executable embeds the matching extension. You can skip the Rust toolchain and the separate extension ZIP.

| Platform | Download | After extraction |
| --- | --- | --- |
| Windows x64 | [dl-bridge-0.4.2-windows-x64.zip](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.2/dl-bridge-0.4.2-windows-x64.zip) | Double-click `Install.cmd` |
| Linux x64 | [dl-bridge-0.4.2-linux-x64.tar.gz](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.2/dl-bridge-0.4.2-linux-x64.tar.gz) | Run `./install.sh` |
| Linux ARM64 | [dl-bridge-0.4.2-linux-arm64.tar.gz](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.2/dl-bridge-0.4.2-linux-arm64.tar.gz) | Run `./install.sh` |
| macOS Apple Silicon | [dl-bridge-0.4.2-macos-arm64.tar.gz](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.2/dl-bridge-0.4.2-macos-arm64.tar.gz) | Double-click `Install.command` |
| macOS Intel | [dl-bridge-0.4.2-macos-x64.tar.gz](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.2/dl-bridge-0.4.2-macos-x64.tar.gz) | Double-click `Install.command` |

1. Run the launcher above. Type `y` and press Enter to start the service at desktop sign-in, or press Enter to skip. The launcher saves a private copy of the service and asks Gopeed to load its paired extension.
2. Once **dl bridge** appears under Extensions, create a task, paste a link and select files. If prompted, scan the QR code or use a browser to sign in.

**Gopeed did not open or the extension is missing?** In Extensions, install from the folder shown by the launcher. Click Install five times if the folder option is hidden. Keep this folder private. It contains a local token.

Without startup enabled, run `./dl gopeed setup` after a reboot. Use `./dl gopeed status` to check the service, `./dl gopeed stop` to stop it and `./dl gopeed disable-autostart` to remove login startup. On Windows, substitute `.\dl.exe` for `./dl`.

Run `./dl doctor` to inspect optional tools. Install `yt-dlp` for sites that require it and `ffmpeg` for merging tracks, muxing playlist entries and cutting clips. Install Gopeed and these tools separately. The Linux packages are built on Ubuntu 24.04. Older glibc and musl environments may require a source build. Packages have no developer signature or Apple notarization. Check downloads against [SHA256SUMS](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.2/SHA256SUMS).

<details>
<summary>Build from source, upgrade or install only the extension</summary>

Use stable Rust 1.95+ and a native build toolchain. In a Windows source checkout use `.\dl.cmd`.

```sh
git clone https://github.com/JeffeyChou/link-downloader-rust.git
cd link-downloader-rust
cargo build --locked --release -p dl-cli
./dl gopeed setup
```

To upgrade, finish active transfers, disable the old login item and stop the old service. Save your extension settings, remove the old extension in Gopeed and run the new launcher to avoid reusing the old directory. For manual pairing, keep `./dl serve` running and enter its endpoint and token in the extension settings. Install the extracted [extension-only ZIP](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.2/dl-bridge-0.4.2.zip) or use the Git URL below. See the [Gopeed guide in Chinese](docs/gopeed.md).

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
