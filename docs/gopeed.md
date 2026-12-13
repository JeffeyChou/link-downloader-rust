# 在 Gopeed 中下载视频和网盘分享

本机桌面 Gopeed 2.0 负责新建任务、选文件、目录、队列、暂停和继续。一个本地扩展连接 Rust 服务。磁力链接、种子和普通文件直链继续使用 Gopeed 自带的下载协议。视频站点和网盘分享使用同一个粘贴入口。

## 首次使用

从 [Releases](https://github.com/JeffeyChou/link-downloader-rust/releases/latest) 选择 0.5.1 安装包。安装器会检测已有 Gopeed、yt-dlp、FFmpeg，下载缺失项并核对内置 SHA-256。需要访问 GitHub Releases。浏览器和 gallery-dl 仍按需自行安装。

| 平台 | 安装方式 | 便携版入口 | 登录自启 |
| --- | --- | --- | --- |
| Windows x64 | 双击 EXE，最后保留配对选项 | `Install.cmd` | 用户启动目录下的快捷方式 |
| macOS Apple Silicon / Intel | 打开 DMG，将 Link Downloader 拖入应用程序，打开并选择安装或升级 | `Install.command` | 用户 LaunchAgent |
| Linux x64 / ARM64 | 安装 DEB 或 RPM，从应用菜单启动 Link Downloader | `./install.sh` | XDG 桌面启动项 |

Windows 通过 Gopeed 官方安装器安装到当前用户，macOS 在缺失时复制到 `~/Applications`。Linux 用 `sudo` 调用 APT 或 DNF 安装官方 Gopeed 包，可能要求输入系统密码。请用普通用户运行本程序。媒体工具保存在当前 `DL_HOME/tools`，不会改全局 PATH。已配置的 `DL_YTDLP` 和 `DL_FFMPEG` 优先，若无效请修正或取消。网络受限时可手动安装依赖，使用下方不联网补齐依赖的配对命令。

勾选自启或在终端输入 `y`，可让后台服务在每次登录桌面时启动。安装器把服务和配对目录放在 `DL_HOME/gopeed-install-端口号`，然后通过 [Gopeed 安装协议](https://gopeed.com/docs/scheme) 请求加载。系统没有安装回执，请以 Gopeed 扩展页出现 **dl bridge** 为准。若未出现，从安装器显示的配对文件夹安装。入口隐藏时连续点击安装按钮五次。请勿分享含令牌的配对文件夹。

### 更新和卸载

先等所有下载和合并完成，保存扩展设置，在 Gopeed 中移除旧扩展，避免沿用旧配对目录。macOS 应用的「管理」可以获取更新或卸载。Windows 从开始菜单获取更新，通过系统「已安装的应用」卸载。Linux 用下列命令管理个人服务，再用包管理器移除 `link-downloader-rust`。系统包管理器不会主动清理各用户的私有目录。

`update` 只在存在新版时下载对应的安装器，校验 GitHub 提供的摘要后请求打开，仍需完成系统安装。升级时同意替换旧服务，重新选择自启。若旧服务已停止但仍保留旧自启，先运行 `disable-autostart` 或使用 `install --replace`。只在确认下载结束后使用 `--replace` 或 `uninstall --stop`。程序会拒绝替换检测到活跃网盘读取的服务，无法检测全部 Gopeed 任务。卸载保留账号、断点、下载数据、媒体工具、Gopeed 和手动修改的文件。0.4.x 旧副本和配对目录保留，确认不再使用后可自行清理。

### 命令行与手动配对

Linux 系统包用 `dl-bridge`，macOS 应用内的命令在 `/Applications/Link Downloader.app/Contents/Helpers/dl`。Windows 便携版用 PowerShell 将 `./dl` 换成 `.\dl.exe`。源码用户先执行 `./scripts/build-dl.sh`。以下命令按需选择。

```sh
./dl doctor
./dl gopeed install --with-deps     # 补齐依赖并配对
./dl gopeed dependencies --media-only  # 只补齐媒体工具
./dl gopeed update --check           # 只检查
./dl gopeed update --no-open         # 下载、校验，不打开
./dl gopeed update                   # 下载、校验并请求打开安装器
./dl gopeed uninstall --stop         # 下载结束后停止并移除本端口服务和配对
./dl gopeed install                 # 跳过依赖安装，仅配对
./dl gopeed install --at-login      # 同时启用自启
./dl gopeed install --no-open --json  # 准备私有目录，不打开 Gopeed
./dl gopeed setup                   # 只启动服务并输出配对目录
./dl gopeed status
./dl gopeed stop
./dl gopeed disable-autostart
```

`setup` 保留原有行为，需在 Gopeed 手动选择 `extension_folder`。使用 `setup --at-login` 时请保留原程序路径。使用 `install --json` 时，`open_requested` 表示已发出打开请求，`startup_error` 表示可选的自启设置失败。自定义端口和数据目录时，后续命令需使用相同的 `--port` 和 `--data`。

## 手动安装公开扩展

使用自动配对目录的用户可跳过本节。Git 安装与 ZIP 安装都需要同一版本的 Rust 服务。直接使用平台包内的可执行文件，保持下面的命令运行。

```sh
./dl serve
```

在本机交互终端运行并保持服务开启。如果默认端口已被原来的后台服务占用，等下载结束后先执行 `./dl gopeed stop`。服务仅在交互终端显示配对令牌，切勿把截图、令牌或含令牌的设置发给他人。

- Git 安装跟随仓库默认分支。在 Gopeed 扩展页输入 `https://github.com/JeffeyChou/link-downloader-rust#gopeed/dl-bridge`，保留井号及其后的子目录。
- 固定版本可下载 `dl-bridge-0.5.1.zip` 和同名 `.sha256`，在下载目录执行 `shasum -a 256 -c dl-bridge-0.5.1.zip.sha256`，解压到独立目录，再从包含 `manifest.json` 的文件夹安装。

在扩展设置中填写终端打印的 `dl serve address` 和 `dl serve token`。另开终端执行 `./dl gopeed status` 检查服务。提示令牌错误时先核对是否使用了相同的 `DL_HOME`。若换回自动配对，停止前台服务，再执行 `./dl gopeed setup`，按上节步骤替换旧扩展。

## 0.4 版常用入口

更新扩展时，请在 Gopeed 中从文件夹重新安装 setup 输出的目录以加载新设置。若现有开发模式扩展仍指向旧目录，先记下自己的设置，移除旧扩展后再从新目录安装。

| 目的 | 在 Gopeed 中的操作 |
| --- | --- |
| 下载个人网盘文件 | 粘贴夸克网页版的文件夹地址，例如 `https://pan.quark.cn/list#/list/all`。目录很大时可直接进入子文件夹再复制地址。百度支持 `/disk/main` 的 path，123 云盘支持 `/home?parentFileId=目录ID`。后两者仍待实际账号验收。 |
| 自动调节下载并发 | 扩展设置 → 网盘单文件并发，默认 0。自动模式从 2 路开始，按 4、8、16 路试探，每轮至少 6 秒并收齐对应数量的分块。增益低于 12% 时退回上一档，90 秒后重新试探。遇到限流或服务端暂时故障时减半，至少保留 1 路，45 秒后再试。 |
| 固定并发 | 填 1 到 16 的整数，重启或继续任务时应用。该值是每个文件对上游的请求上限，实际并发还受 Gopeed 发起的请求和剩余分块数影响。百度保持单连接。 |
| 播放列表、多 P、收藏夹 | 粘贴 YouTube 播放列表、B 站未指定 P 的视频或 B 站收藏夹地址，勾选目标。默认展示前 200 项，选中后才取媒体直链。收藏夹里的多 P 视频默认取第一 P，打开视频主页可选其他 P。 |
| B 站弹幕 | 开启「B 站弹幕 ASS」或在 BV 视频网址末尾添加 `#dl-ass`。勾选同名 ASS 文件。弹幕来自官方 XML 轨道，按片段时间对齐。 |
| 仅下载片段 | 在视频链接末尾加 `#dl-clip=00:10-00:16` 或 `#dl-clip=10-16`。也可在设置中填「仅下载视频片段」，清空后恢复整片。使用 ffmpeg 定位并重新编码选中时间段，需要支持 libx264 和 AAC 的构建。 |
| 网页媒体发现 | 为普通网页链接追加 `#dl-media`。先读取网页中的媒体标签和播放器 URL；找不到时用临时无头浏览器检查动态媒体标签与已加载的资源。使用公开页面，结果最多 200 项。 |
| 账号和传输状态 | `./dl account check quark` 实时核对登录和会员。文件树显示网盘账号与会员类型。`./dl gopeed status` 显示活动读取的并发上限、最近窗口字节速率及最近处理结果。 |

独立视频和 HLS 优先使用 Gopeed 原生传输。列表勾选和片段使用本机 ffmpeg 流式封装成一个文件，依赖可直接读取的 HTTP 音视频轨道。该流中断后从所选片段或条目的开头重新生成。B 站同一轨道有多个官方候选 CDN 时，最多对 4 个地址并行测速 64 KiB，核对长度和前缀再选择。

私有网盘传输对暂时性网络错误有限退避。签名过期后，仅重取同一绑定文件的地址并验证资源身份。持有旧文件检查点的普通签名视频轨道需要稳定位置和强 ETag 才能在出错后自动刷新一次。校验失败保留原断点。

## 粘贴链接后会发生什么

| 链接 | Gopeed 中的体验 |
| --- | --- |
| X 帖子、Instagram 帖子／Reel | 解析帖子自身的图片和视频。多项用 Gopeed 的文件列表选择，保持帖子顺序和独立文件名。优先读取公开嵌入页数据；Instagram 也能使用单独授权的网页登录。X 公开嵌入缺少资源时，可选的 gallery-dl 可读取该站点会话补充解析。 |
| YouTube、B 站、抖音、小红书、微信视频号、公开 Telegram 帖子 | 解析出直接文件、图集或音视频轨道。分离的音视频分别下载，由 Rust 在两条轨道都完成后调用 ffmpeg 合并。 |
| HLS | 普通 m3u8 直接使用 Gopeed 原生 HLS。对从视频页面提取的有限、未加密媒体播放列表，Rust 检查清单，Gopeed 下载分片。TS 输出用 .ts，fMP4 用 .mp4。扩展名缺失的清单也会路由到 HLS 引擎。 |
| 百度、夸克、123、MEGA 分享 | 粘贴自己或他人生成的分享链接，文件树保留子目录。勾选要下载的文件后才取下载地址。粘贴时不触发转存，也不会读取账号的整个网盘。 |
| magnet、.torrent | 扩展不接管。使用 Gopeed 的 BT 文件选择、Tracker、DHT 和做种配置。 |

需要提取码时可以直接粘贴含码的分享链接；扩展也可弹出系统输入框。需要账号时先打开本机登录提示，用户可选扫码或官方独立浏览器，扫码过程中也可切换；X、Instagram、YouTube 使用独立的 Chromium 浏览器。扩展设置里的「登录方式」可以切换为直接打开浏览器。账号凭据保留在 Rust 的站点会话中。Gopeed 仍会记录用户自己粘贴的原始链接，包括其中的提取码或 MEGA 链接密钥。

下载他人的夸克分享或 123 分享者流量不足时，会询问是否允许将本次所选文件转存到自己的网盘。一次确认在当前预览内短期复用。选择「取消」会停止操作。也可以在扩展设置里预先允许转存。转存副本保留在本人网盘，123 的回退可能使用本人流量。Linux 弹窗使用 zenity；缺少图形对话框时可使用带提取码的链接和显式转存设置。

## 下载与校验

- **123 的分享直链**由 Rust 解析。适合直接交付且没有额外来源校验值的请求交给 Gopeed 连接 CDN。服务端提供 MD5 的文件走校验通道，仍从服务商直链读取。
- **百度、夸克以及需要额外校验的文件**使用本地私有 HTTP Range 地址。Gopeed 的请求驱动读取，Rust 检查上游的响应范围、大小和已有验证器，每次最多取 4 MiB。百度每文件的上游请求串行执行。Gopeed 的目录、任务并发和暂停可用；远端连接数和代理由实际连接服务商的进程决定。
- **MEGA** 在 Rust 内按实际偏移解密。所有逻辑块都已取得且明文 MAC 通过后，Rust 才交付最后一个尚未提供的块，Gopeed 的完成状态包含这一步。需要 CRC 或 MD5 的网盘文件使用相同机制。校验失败会中断传输并保留部分文件。
- 私有通道在 Rust 的状态目录中暂存分块，磁盘需额外容纳所选文件。暂停保留已取得的块；Gopeed 通知完成后释放暂存载荷，保留校验记录。以后再次读取已释放的块时必须与记录的 SHA-256 相同。
- B 站直连音视频轨道使用 `Range: bytes=0-0` 做 Gopeed 初始探测，随后由 Gopeed 请求实际分段。分轨文件名为轨道编号和扩展名预留空间，符合 Gopeed 的 100 字节文件名限制。更新前已失败且进度为零的旧任务可以重新粘贴原视频链接。
- 普通 HTTP 直链、HLS、BT 的网络请求由 Gopeed 发出。公开媒体的签名地址到期可能需要重新解析。已绑定的私有网盘任务继续时会检查源，必要时重新取得同一文件地址，禁止在恢复过程中再次转存。无法确认来源一致时任务会停止。
- Gopeed 控制请求需要访问本机回环地址。若配置了把本机地址也转发出去的自定义代理，请改用会绕过 localhost 的系统代理。Rust 服务读取其自身的网络环境。

## 边界

Gopeed 对单次扩展事件有时间限制。授权时间较长时，登录窗口仍可继续完成；随后重新解析链接或继续原任务即可。很大的分享可能提示「仍在读取」，重新粘贴相同链接可以领取正在后台生成的文件树。单次预览上限为 500 个目录、10,000 个条目。

Gopeed 原生传输的未知大小视频允许在扩展设置中关闭。粘贴入口没有默认文件大小上限，CLI 和 API 可以另外指定预算。私有网盘读取需要已知大小，多块传输要求上游支持 Range 以及可用的身份或完整性依据。当前范围之外还有 DASH 分片、通用加密／直播清单及 MEGA 个人账号浏览。

分离轨道的合并沿用原有完成回调。Gopeed 展示各轨道的传输结果，Rust 完成合并后发送系统通知，最近处理结果也可用 `dl gopeed status` 查看。MEGA 的完整性校验在传输本身完成前执行。

## 本地接口

配对控制请求只接受本机 Host 和控制令牌。主要路由为 `POST /v1/gopeed/resolve`、`start`、`login`、`file-status`、`release` 和 `done`。每个私有文件有独立的只读凭据，不能用来登录、转存或启动其他文件。`GET/HEAD /v1/gopeed/file/{id}` 支持单段 Range。`GET /v1/gopeed/playlist/{id}.m3u8` 是仅能读取单个公共清单跳转目标的不透明地址。普通源的签名 CDN 地址仅返回给本机调用者。

夸克账号通过 `dl login quark --account 别名` 添加，`dl account use quark 别名` 切换。Gopeed 任务首次取得账号后保持绑定。账户设置、旧会话兼容和会员检查见[网盘指南](cloud.md)。

登录提示页仅在本机提供。扫码与浏览器按钮只操作当前登录窗口及其账号。按「取消登录」会停止轮询并关闭该次专用登录浏览器。二维码到期后可重新获取，或直接选择浏览器。
