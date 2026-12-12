# link-downloader-rust

[简体中文](README.md) · **English** · [Download the extension](https://github.com/JeffeyChou/link-downloader-rust/releases/latest) · [Tested features and limits](docs/STATUS.md)

Paste a video, gallery or cloud link into Gopeed and choose the files to download. Gopeed manages the queue, destinations, pause and resume. A local Rust service handles login, link resolution, private cloud transfers and verification. You can also use the standalone `dl` CLI, JSON API or Python SDK.

## Start with Gopeed

Use Gopeed Desktop 2.0 and the Rust service on the same computer. Install stable Rust 1.95 or later and a native build toolchain. Some sites need `yt-dlp`. Install `ffmpeg` for merging audio and video, muxing playlist entries and cutting clips. The tool does not install dependencies automatically.

```sh
git clone https://github.com/JeffeyChou/link-downloader-rust.git
cd link-downloader-rust
cargo build --locked --release -p dl-cli
./dl doctor
./dl gopeed setup
```

1. In Gopeed, open Extensions and install from the `extension_folder` printed by setup. If the folder option is hidden, click the install button five times to enable developer mode. **Keep this folder private.** It contains a local pairing token.
2. Create a task, paste a link and select files. If prompted, scan the QR code or open an isolated browser. If Gopeed times out, finish signing in and paste the link again or resume the task.
3. Check active connections, recent throughput and results with `./dl gopeed status`. On macOS, `./dl gopeed setup --at-login` enables login startup. Use `./dl gopeed stop` to stop the service.

In PowerShell on Windows, use `.\dl.cmd` in place of `./dl`. The launchers prefer release builds. After upgrading, rebuild, stop the old service and run setup again.

**Git or ZIP installation** requires manual pairing instead. After building, keep `./dl serve` running in an interactive terminal. Paste the following URL into Gopeed's extension installer, or extract `dl-bridge-*.zip` from [Releases](https://github.com/JeffeyChou/link-downloader-rust/releases/latest) and install the extracted folder. Enter the address and token printed by the service in extension settings. Choose just one installation method. See the [Gopeed guide in Chinese](docs/gopeed.md).

```text
https://github.com/JeffeyChou/link-downloader-rust#gopeed/dl-bridge
```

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
