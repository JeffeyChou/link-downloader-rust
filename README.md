# link-downloader-rust

**简体中文** · [English](README.en.md) · [下载程序和扩展](https://github.com/JeffeyChou/link-downloader-rust/releases/latest) · [实测与限制](docs/STATUS.md)

在 Gopeed 里粘贴视频、图集或网盘链接，勾选文件后开始下载。Gopeed 管理目录、队列、暂停和继续，Rust 在本机处理登录、解析、私有网盘传输和校验。也可以直接使用 `dl` 命令行、JSON API 或 Python SDK。

## 用 Gopeed 开始下载

选择系统对应的 **0.5.1 安装包**。首次运行会检测 Gopeed 桌面版、yt-dlp 和 FFmpeg，联网下载缺失项并校验 SHA-256。程序内置扩展，无需安装 Rust、Python 或另下扩展。

| 系统 | 安装包 | 首次使用 |
| --- | --- | --- |
| Windows x64 | [EXE](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.1/dl-bridge-0.5.1-windows-x64.exe) | 双击安装，保留最后一步的自动配对选项 |
| macOS Apple Silicon | [DMG](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.1/dl-bridge-0.5.1-macos-arm64.dmg) | 把 Link Downloader 拖入应用程序，打开后选择「安装或升级」 |
| macOS Intel | [DMG](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.1/dl-bridge-0.5.1-macos-x64.dmg) | 同上 |
| Linux x64 | [DEB](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.1/dl-bridge-0.5.1-linux-x64.deb) · [RPM](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.1/dl-bridge-0.5.1-linux-x64.rpm) | 安装后从应用菜单打开 Link Downloader |
| Linux ARM64 | [DEB](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.1/dl-bridge-0.5.1-linux-arm64.deb) · [RPM](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.1/dl-bridge-0.5.1-linux-arm64.rpm) | 同上 |

在 Gopeed「扩展」页看到 **dl bridge** 后，新建任务、粘贴链接并勾选文件。需要登录时按提示扫码或选择浏览器。扩展未出现时，从安装器显示的配对文件夹安装。找不到入口可连续点击安装按钮五次。目录含本机令牌，请勿分享。

**从 0.4.x 升级**时，请先等下载结束，记下设置并在 Gopeed 移除旧扩展。安装时确认替换旧服务，并重新选择是否登录自启。没有启用自启时，重启后可再次运行启动器。

Linux 包在 Ubuntu 24.04 构建，需要兼容的 glibc。Linux 上补装 Gopeed 需要 `sudo` 和 APT 或 DNF。浏览器和 gallery-dl 仍按需另装。也可下载[便携包](https://github.com/JeffeyChou/link-downloader-rust/releases/latest)并运行 `Install.cmd`、`Install.command` 或 `./install.sh`。见[升级、卸载与排错](docs/gopeed.md)和[校验文件](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.1/SHA256SUMS)。本版尚无 Windows 发布者签名或 Apple 公证。

<details>
<summary>源码构建、升级或单独安装扩展</summary>

源码构建需要稳定版 Rust 1.95 或更高版本和系统编译工具。Windows 源码目录内用 `.\dl.cmd`。

```sh
git clone https://github.com/JeffeyChou/link-downloader-rust.git
cd link-downloader-rust
cargo build --locked --release -p dl-cli
./dl gopeed setup
```

手动配对可运行 `./dl serve`，保持终端开启，在 Gopeed 中粘贴以下 Git 安装地址或从解压后的 [纯扩展 ZIP](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.5.1/dl-bridge-0.5.1.zip) 安装，填入服务地址和令牌。详见 [安装与排错](docs/gopeed.md)。

```text
https://github.com/JeffeyChou/link-downloader-rust#gopeed/dl-bridge
```

</details>

## 可以粘贴哪些链接

| 来源 | 在 Gopeed 里的用法 |
| --- | --- |
| 夸克、百度网盘、123 云盘、MEGA | 展开分享目录并多选。夸克支持个人文件夹和多账号。百度、123 个人目录仍待实账号验证。MEGA 支持分享链接和本地解密校验。 |
| B 站、YouTube | 选择多 P、收藏夹或播放列表条目。BV 链接末尾加 `#dl-ass` 可选弹幕，视频链接加 `#dl-clip=10-30` 可截取第 10 到 30 秒。 |
| 抖音、小红书、微信视频号、X、Instagram、公开 Telegram 帖子 | 根据站点提供的视频或图集选择文件。登录、地区与源站限制会影响可用性。 |
| 普通网页 | 末尾加 `#dl-media` 查找静态或动态加载的媒体。动态发现和浏览器登录需要本机 Chromium 系浏览器。 |
| 直接下载地址、HLS、磁力、种子 | 继续使用 Gopeed 自带传输和任务设置。 |

网盘单文件并发默认 `0` 自动调节，也可设为 `1–16` 的固定上限。百度保持单连接。Gopeed 粘贴入口没有默认文件大小上限。私有传输可能需要额外一份文件大小的暂存空间。夸克和 123 云盘的转存可能占用账号配额，需授权且会保留云端副本。

## 直接使用命令行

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

把示例中的地址和 ID 替换为实际值。CLI 默认预算为 1 GiB，`--allow-unknown` 仍受预算约束。`Ctrl+C` 会保留断点，恢复时检查源文件身份。普通命令加 `--json` 可供脚本调用。

## 文档与开发

- [网盘与登录](docs/cloud.md) · [站点支持](docs/sites.md) · [媒体处理](docs/media.md) · [BitTorrent](docs/torrent.md)
- [Rust 核心](docs/rust-core.md) · [JSON API 与 Python SDK](docs/api.md) · [队列与事件](docs/jobs.md)
- [验证范围](docs/formal-checks.md) · [构建与发布检查](docs/STATUS.md#development-checks)

请仅下载有权访问和保存的内容。本地状态目录 `DL_HOME` 可能含账号、签名地址和令牌，Gopeed 历史也可能保留提取码或 MEGA 密钥。反馈问题时请提供脱敏后的错误码、版本和操作步骤。

## 许可证

本项目采用 [GNU GPL v3.0 (GPL-3.0-only)](LICENSE)。
