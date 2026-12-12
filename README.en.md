# link-downloader-rust

[简体中文](README.md) · **English** · [Downloads](https://github.com/JeffeyChou/link-downloader-rust/releases/latest) · [Tested features and limits](docs/STATUS.md)

Paste a video, gallery or cloud link into Gopeed and choose the files to download. Gopeed manages the queue, destinations, pause and resume. A local Rust service handles login, link resolution, private cloud transfers and verification. You can also use the standalone `dl` CLI, JSON API or Python SDK.

## Start with Gopeed

Install Gopeed Desktop 2.0 and download the **0.4.1 package** for your computer. Each executable embeds the matching extension. You can skip the Rust toolchain and the separate extension ZIP.

| Platform | Download | Run in the extracted binary directory |
| --- | --- | --- |
| Windows x64 | [dl-bridge-0.4.1-windows-x64.zip](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.1/dl-bridge-0.4.1-windows-x64.zip) | `.\dl.exe gopeed setup` |
| Linux x64 | [dl-bridge-0.4.1-linux-x64.tar.gz](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.1/dl-bridge-0.4.1-linux-x64.tar.gz) | `./dl gopeed setup` |
| Linux ARM64 | [dl-bridge-0.4.1-linux-arm64.tar.gz](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.1/dl-bridge-0.4.1-linux-arm64.tar.gz) | `./dl gopeed setup` |
| macOS Apple Silicon | [dl-bridge-0.4.1-macos-arm64.tar.gz](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.1/dl-bridge-0.4.1-macos-arm64.tar.gz) | `./dl gopeed setup` |
| macOS Intel | [dl-bridge-0.4.1-macos-x64.tar.gz](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.1/dl-bridge-0.4.1-macos-x64.tar.gz) | `./dl gopeed setup` |

1. Extract the archive and open a terminal in the directory containing `dl` or `dl.exe`. Run the command above. Use PowerShell on Windows. On Linux and macOS, `uname -m` reports `x86_64` for x64 and `aarch64` or `arm64` for ARM64.
2. In Gopeed, open Extensions and install from the `extension_folder` printed by setup. If the folder option is hidden, click the install button five times to enable developer mode. **Keep the paired folder private.** It contains a local token.
3. Create a task, paste a link and select files. If prompted, scan the QR code or open an isolated browser. If Gopeed times out, finish signing in and paste the link again or resume the task.

Setup starts the background service. On Windows and Linux, repeat the command after a reboot. On macOS use `./dl gopeed setup --at-login` for login startup. Check results with `./dl gopeed status` and stop the service with `./dl gopeed stop`. On Windows, substitute `.\dl.exe` for `./dl` throughout this guide.

Run `./dl doctor` to inspect optional tools. Install `yt-dlp` for sites that require it and `ffmpeg` for merging tracks, muxing playlist entries and cutting clips. Install Gopeed and these tools separately. The Linux packages are built on Ubuntu 24.04. Older glibc and musl environments may require a source build. Packages have no developer signature or Apple notarization. Check downloads against [SHA256SUMS](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.1/SHA256SUMS).

<details>
<summary>Build from source, upgrade or install only the extension</summary>

Use stable Rust 1.95+ and a native build toolchain. In a Windows source checkout use `.\dl.cmd`.

```sh
git clone https://github.com/JeffeyChou/link-downloader-rust.git
cd link-downloader-rust
cargo build --locked --release -p dl-cli
./dl gopeed setup
```

To upgrade, finish active transfers, stop the old service, run `gopeed setup` with the new binary and reinstall the resulting folder. For manual pairing, keep `./dl serve` running and enter its endpoint and token in the extension settings. Install the extracted [extension-only ZIP](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.1/dl-bridge-0.4.1.zip) or use the Git URL below. See the [Gopeed guide in Chinese](docs/gopeed.md).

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
