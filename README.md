# link-downloader-rust

**简体中文** · [English](README.en.md) · [下载程序和扩展](https://github.com/JeffeyChou/link-downloader-rust/releases/latest) · [实测与限制](docs/STATUS.md)

在 Gopeed 里粘贴视频、图集或网盘链接，勾选文件后开始下载。Gopeed 管理目录、队列、暂停和继续，Rust 在本机处理登录、解析、私有网盘传输和校验。也可以直接使用 `dl` 命令行、JSON API 或 Python SDK。

## 用 Gopeed 开始下载

安装 Gopeed 桌面版 2.0，下载与电脑匹配的 **0.4.2 平台包**。每个包中的 Rust 程序都内置了对应版本的扩展，直接解压即可，无需安装 Rust 或另下扩展。

| 系统 | 下载 | 解压后 |
| --- | --- | --- |
| Windows x64 | [dl-bridge-0.4.2-windows-x64.zip](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.2/dl-bridge-0.4.2-windows-x64.zip) | 双击 `Install.cmd` |
| Linux x64 | [dl-bridge-0.4.2-linux-x64.tar.gz](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.2/dl-bridge-0.4.2-linux-x64.tar.gz) | 运行 `./install.sh` |
| Linux ARM64 | [dl-bridge-0.4.2-linux-arm64.tar.gz](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.2/dl-bridge-0.4.2-linux-arm64.tar.gz) | 运行 `./install.sh` |
| macOS Apple Silicon | [dl-bridge-0.4.2-macos-arm64.tar.gz](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.2/dl-bridge-0.4.2-macos-arm64.tar.gz) | 双击 `Install.command` |
| macOS Intel | [dl-bridge-0.4.2-macos-x64.tar.gz](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.2/dl-bridge-0.4.2-macos-x64.tar.gz) | 双击 `Install.command` |

1. 按表中方式启动安装。输入 `y` 并回车可让服务在每次登录桌面时启动，直接回车则跳过。安装程序会在用户目录保存服务程序并请求 Gopeed 加载已配对的扩展。
2. 在 Gopeed 扩展页看到 **dl bridge** 后，新建任务、粘贴链接并勾选文件。需要登录时按提示扫码或选择浏览器。

**Gopeed 没有打开或扩展未出现？** 在「扩展」页从安装窗口显示的文件夹安装。找不到入口时，连续点击安装按钮五次。配对目录含本机令牌，请勿分享。更多细节见[安装与排错](docs/gopeed.md)。

没有启用自启时，重启后可运行 `./dl gopeed setup`。用 `./dl gopeed status` 查看状态，用 `./dl gopeed stop` 停止服务，用 `./dl gopeed disable-autostart` 取消自启。Windows 下用 `.\dl.exe` 替换 `./dl`。

运行 `./dl doctor` 检查可选工具。部分视频站点需要 `yt-dlp`，音视频合并、播放列表封装和剪辑需要 `ffmpeg`。这些工具和 Gopeed 需自行安装。Linux 包在 Ubuntu 24.04 构建，旧版 glibc 或 musl 系统可尝试源码构建。发行包未做开发者签名或 Apple 公证。校验文件见 [SHA256SUMS](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.2/SHA256SUMS)。

<details>
<summary>源码构建、升级或单独安装扩展</summary>

源码构建需要稳定版 Rust 1.95 或更高版本和系统编译工具。Windows 源码目录内用 `.\dl.cmd`。

```sh
git clone https://github.com/JeffeyChou/link-downloader-rust.git
cd link-downloader-rust
cargo build --locked --release -p dl-cli
./dl gopeed setup
```

升级前先等任务结束，取消旧版自启并停止服务。记下扩展设置，在 Gopeed 移除旧扩展后运行新版安装脚本，避免沿用旧目录。手动配对可运行 `./dl serve`，保持终端开启，在 Gopeed 中粘贴以下 Git 安装地址或从解压后的 [纯扩展 ZIP](https://github.com/JeffeyChou/link-downloader-rust/releases/download/dl-bridge-v0.4.2/dl-bridge-0.4.2.zip) 安装，填入服务地址和令牌。详见 [安装与排错](docs/gopeed.md)。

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
