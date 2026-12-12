# link-downloader-rust

**简体中文** · [English](README.en.md) · [下载程序和扩展](https://github.com/JeffeyChou/link-downloader-rust/releases/latest) · [实测与限制](docs/STATUS.md)

在 Gopeed 里粘贴视频、图集或网盘链接，勾选文件后开始下载。Gopeed 管理目录、队列、暂停和继续，Rust 在本机处理登录、解析、私有网盘传输和校验。也可以直接使用 `dl` 命令行、JSON API 或 Python SDK。

## 用 Gopeed 开始下载

安装 Gopeed 桌面版 2.0，下载与电脑匹配的 **0.4.1 平台包**。每个包中的 Rust 程序都内置了对应版本的扩展，直接解压即可，无需安装 Rust 或另下扩展。

| 系统 | 下载 | 在解压后的程序目录运行 |
| --- | --- | --- |
| Windows x64 | [dl-bridge-0.4.1-windows-x64.zip](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.1/dl-bridge-0.4.1-windows-x64.zip) | `.\dl.exe gopeed setup` |
| Linux x64 | [dl-bridge-0.4.1-linux-x64.tar.gz](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.1/dl-bridge-0.4.1-linux-x64.tar.gz) | `./dl gopeed setup` |
| Linux ARM64 | [dl-bridge-0.4.1-linux-arm64.tar.gz](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.1/dl-bridge-0.4.1-linux-arm64.tar.gz) | `./dl gopeed setup` |
| macOS Apple Silicon | [dl-bridge-0.4.1-macos-arm64.tar.gz](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.1/dl-bridge-0.4.1-macos-arm64.tar.gz) | `./dl gopeed setup` |
| macOS Intel | [dl-bridge-0.4.1-macos-x64.tar.gz](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.1/dl-bridge-0.4.1-macos-x64.tar.gz) | `./dl gopeed setup` |

1. 解压后在包含 `dl` 或 `dl.exe` 的目录打开终端，运行表中命令。Windows 使用 PowerShell。Linux 和 macOS 可用 `uname -m` 确认架构，`x86_64` 对应 x64，`aarch64` 或 `arm64` 对应 ARM64。
2. 复制命令输出的 `extension_folder`。在 Gopeed「扩展 → 从文件夹安装」选择该目录。找不到入口时，连续点击安装按钮五次开启开发模式。**配对目录含本机令牌，请勿分享。**
3. 粘贴链接并选择文件。按需扫码或选择独立浏览器。若 Gopeed 等待超时，完成登录后重新粘贴或继续任务。

`setup` 会启动后台服务。Windows 和 Linux 重启电脑后可再运行同一命令。macOS 可以使用 `./dl gopeed setup --at-login`。用 `./dl gopeed status` 查看处理结果，用 `./dl gopeed stop` 停止服务。Windows 请将本文后续的 `./dl` 换成 `.\dl.exe`。

运行 `./dl doctor` 检查可选工具。部分视频站点需要 `yt-dlp`，音视频合并、播放列表封装和剪辑需要 `ffmpeg`。这些工具和 Gopeed 需自行安装。Linux 包在 Ubuntu 24.04 构建，旧版 glibc 或 musl 系统可尝试源码构建。发行包未做开发者签名或 Apple 公证。校验文件见 [SHA256SUMS](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.1/SHA256SUMS)。

<details>
<summary>源码构建、升级或单独安装扩展</summary>

源码构建需要稳定版 Rust 1.95 或更高版本和系统编译工具。Windows 源码目录内用 `.\dl.cmd`。

```sh
git clone https://github.com/JeffeyChou/link-downloader-rust.git
cd link-downloader-rust
cargo build --locked --release -p dl-cli
./dl gopeed setup
```

升级前先等任务结束，使用旧程序停止服务，再用新程序执行 `gopeed setup` 并重新安装输出的目录。手动配对可运行 `./dl serve`，保持终端开启，在 Gopeed 中粘贴以下 Git 安装地址或从解压后的 [纯扩展 ZIP](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.1/dl-bridge-0.4.1.zip) 安装，填入服务地址和令牌。详见 [安装与排错](docs/gopeed.md)。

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
