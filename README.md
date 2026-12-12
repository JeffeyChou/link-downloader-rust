# link-downloader-rust

**简体中文** · [English](README.en.md) · [下载扩展](https://github.com/JeffeyChou/link-downloader-rust/releases/latest) · [实测与限制](docs/STATUS.md)

在 Gopeed 里粘贴视频、图集或网盘链接，勾选文件后开始下载。Gopeed 管理目录、队列、暂停和继续，Rust 在本机处理登录、解析、私有网盘传输和校验。也可以直接使用 `dl` 命令行、JSON API 或 Python SDK。

## 用 Gopeed 开始下载

需要桌面版 Gopeed 2.0 和同一台机器上的 Rust 服务。首次构建请安装稳定版 Rust（1.95 或更高） 和系统编译工具。视频站点按需使用 `yt-dlp`，分轨合并、播放列表封装和剪辑需要 `ffmpeg`。程序不会自动安装这些工具。

```sh
git clone https://github.com/JeffeyChou/link-downloader-rust.git
cd link-downloader-rust
cargo build --locked --release -p dl-cli
./dl doctor
./dl gopeed setup
```

1. 复制 `setup` 输出的 `extension_folder`。在 Gopeed 的「扩展 → 从文件夹安装」选择该目录。找不到入口时，连续点击安装按钮五次开启开发模式。目录已在本机配对，**请勿上传或分享此目录**。
2. 新建任务，粘贴链接并勾选资源。需要登录时按提示扫码或选择独立浏览器。若等待超时，完成登录后重新粘贴或继续任务。
3. 用 `./dl gopeed status` 查看连接数、近期速度和处理结果。macOS 可用 `./dl gopeed setup --at-login` 在登录时启动服务。停止服务用 `./dl gopeed stop`。

Windows 在 PowerShell 中用 `.\dl.cmd` 替换 `./dl`。启动脚本优先使用 release 构建。更新后请重新构建，停止旧服务并重新执行 `setup`。

**通过 Git 或 ZIP 安装**时，公开扩展需要单独配对。构建后在交互终端运行 `./dl serve` 并保持运行，在 Gopeed 扩展页粘贴下方安装地址，或解压 [Release](https://github.com/JeffeyChou/link-downloader-rust/releases/latest) 中的 `dl-bridge-*.zip` 后从文件夹安装。把终端显示的地址和令牌填入扩展设置。两种配对流程任选其一。详见 [安装、升级与排错](docs/gopeed.md)。

```text
https://github.com/JeffeyChou/link-downloader-rust#gopeed/dl-bridge
```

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
